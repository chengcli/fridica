//! The board watcher: a poller with no model in it. For every thread of the
//! owner's that tracks a Jira sprint it reads the sprint, and when an issue
//! is idle, a dependency clears or a decision is needed, it wakes the parent
//! to verify the situation and decide what to do.
//!
//! A watch is derived from thread state, never created: binding a sprint
//! starts one, and closing the thread, finishing the sprint or pausing stops
//! it. All it keeps is `jira_watch` in the thread's context.
pub mod progress;
pub mod ruling;
pub mod stall;

use crate::{
    config::Config,
    core::{delivery::AdapterFuture, time::Clock},
    store::Shared,
};
use anyhow::{anyhow, Context as _, Result};
use fridica_core::store::{transact, NewAsk, ObligationChange, Unit};
use serde::Serialize;
use serde_json::{json, Value};
use stall::{Finding, Issue};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::watch;

/// Jira Cloud's "Start date" on team-managed projects.
const START_FIELD: &str = "customfield_10015";
/// How often the supervisor looks for watches that are due.
const TICK: Duration = Duration::from_secs(60);
/// A failing board is retried no later than this.
const LONGEST_WAIT: f64 = 6. * 3600.;
/// The rate is learned again this often.
const RATE_AGE: f64 = 24. * 3600.;
const SPRINT_LIMIT: usize = 500;
const DONE_LIMIT: usize = 100;
const SUMMARY_LIMIT: usize = 900;
/// Reports remembered for withdrawal, newest last.
const OPEN_REPORTS: usize = 20;

/// One search of a board.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub jql: String,
    pub fields: Vec<String>,
    pub view: Option<&'static str>,
    pub limit: usize,
}

/// Read access to Jira. Errors must not carry upstream text or credentials.
pub trait Board: Send + Sync + 'static {
    /// The issues of each query, in order, read over one connection.
    fn search<'a>(
        &'a self,
        site: &'a str,
        queries: &'a [Query],
    ) -> AdapterFuture<'a, Result<Vec<Vec<Value>>>>;
}

/// Atlassian's hosted MCP service, with the daemon's Jira credential.
pub struct Atlassian {
    pub token: String,
    pub email: String,
}

impl Board for Atlassian {
    fn search<'a>(
        &'a self,
        site: &'a str,
        queries: &'a [Query],
    ) -> AdapterFuture<'a, Result<Vec<Vec<Value>>>> {
        Box::pin(async move {
            let board = fridica_agent::jira::Board::connect(&self.token, &self.email).await?;
            let mut pages = Vec::new();
            let mut failure = None;
            for query in queries {
                let fields: Vec<&str> = query.fields.iter().map(String::as_str).collect();
                match board
                    .search(site, &query.jql, &fields, query.view, query.limit)
                    .await
                {
                    Ok(issues) => pages.push(issues),
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            board.close().await;
            failure.map_or(Ok(pages), Err)
        })
    }
}

/// The sprint a thread tracks, from its `Jira sprint:` link.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub url: String,
    /// `https://<name>.atlassian.net`
    pub site: String,
    pub sprint: u64,
}

impl Target {
    pub fn parse(url: &str) -> Option<Self> {
        let (site, sprint) = url.split_once("/issues/?jql=sprint%20%3D%20")?;
        let sprint = sprint.parse().ok().filter(|id| *id > 0)?;
        (site.starts_with("https://") && site.ends_with(".atlassian.net")).then(|| Self {
            url: url.to_owned(),
            site: site.to_owned(),
            sprint,
        })
    }
}

/// What one reading of a sprint found.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub sprint: String,
    /// Issues not yet done, and those of them the watcher judges: in
    /// progress, and not an Epic.
    pub open: usize,
    pub in_progress: usize,
    pub hours_per_point: f64,
    /// Finished issues the rate was learned from. Zero when the rate is
    /// the configured one; below the configured minimum it is too.
    pub samples: usize,
    pub stalled: Vec<Finding>,
    pub progress: Vec<progress::Signal>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rulings: Vec<ruling::Decision>,
    /// Every issue of the sprint is done.
    pub done: bool,
}

/// A learned rate and when it was learned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rate {
    pub hours_per_point: f64,
    pub samples: usize,
    pub at: f64,
}

fn record_from(state: &Value, target: &Target) -> Value {
    // The record of another sprint says nothing about this one.
    if state["sprint"] != target.url.as_str() {
        return json!({});
    }
    let mut record = serde_json::Map::new();
    for row in state["alerted"].as_array().into_iter().flatten() {
        if let Some(key) = row["key"].as_str() {
            let mut entry = json!({"updated":row["updated"],"reports":row["reports"]});
            if let Some(interval) = row["interval"].as_u64() {
                entry["interval"] = json!(interval);
            }
            record.insert(key.to_owned(), entry);
        }
    }
    Value::Object(record)
}

fn record_rows(record: &Value) -> Value {
    // An array, so a context merge replaces it whole.
    record
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, row)| {
            let mut entry = row.clone();
            entry["key"] = json!(key);
            entry
        })
        .collect()
}

/// Read the sprint once and judge it. `state` is the thread's `jira_watch`;
/// `rate` is reused while it is fresh. Changes nothing.
pub async fn check(
    board: &dyn Board,
    config: &Config,
    target: &Target,
    state: &Value,
    rate: Option<Rate>,
    now: f64,
) -> Result<(Report, Value, Rate, Vec<Issue>)> {
    let settings = &config.jira.watch;
    let points = &config.jira.story_points;
    let fields: Vec<String> = [
        "summary",
        "status",
        "priority",
        "assignee",
        "issuetype",
        "parent",
        "issuelinks",
        "duedate",
        "labels",
        "updated",
        "created",
        "resolutiondate",
        points.estimate.as_str(),
        START_FIELD,
    ]
    .map(String::from)
    .into();
    let mut queries = vec![Query {
        jql: format!("sprint = {}", target.sprint),
        fields: fields.clone(),
        view: Some("full"),
        limit: SPRINT_LIMIT,
    }];
    // The configured rate, unless the board is asked to teach one.
    let fresh = if settings.learn {
        rate.filter(|r| now - r.at < RATE_AGE)
    } else {
        Some(Rate {
            hours_per_point: settings.hours_per_point,
            samples: 0,
            at: now,
        })
    };
    if fresh.is_none() {
        queries.push(Query {
            jql: format!(
                "project = {} AND statusCategory = Done AND resolved >= -{}d ORDER BY resolved DESC",
                points.project, settings.calibration_days
            ),
            fields,
            // The compact view leaves the resolution date out.
            view: Some("evidence"),
            limit: DONE_LIMIT,
        });
    }
    let check_rulings = target.site == points.site;
    if check_rulings {
        queries.push(Query {
            jql: format!(
                "sprint = {} AND project = {} AND labels = ruling AND statusCategory != Done",
                target.sprint, points.project
            ),
            fields: vec![
                "labels".into(),
                "assignee".into(),
                "comment".into(),
                "updated".into(),
            ],
            view: Some("full"),
            limit: SPRINT_LIMIT,
        });
    }
    let mut pages = board.search(&target.site, &queries).await?.into_iter();
    let read = |rows: Vec<Value>| -> Vec<Issue> {
        rows.iter()
            .filter_map(|row| Issue::parse(row, &points.estimate, START_FIELD))
            .collect()
    };
    let issues = read(pages.next().context("the board returned no sprint page")?);
    let rate = match fresh {
        Some(rate) => rate,
        None => {
            let done = read(pages.next().context("the board returned no history page")?);
            let (hours_per_point, samples) = stall::rate(&done, settings);
            Rate {
                hours_per_point,
                samples,
                at: now,
            }
        }
    };
    let rulings = if check_rulings {
        pages
            .next()
            .context("the board returned no ruling page")?
            .iter()
            .filter_map(|row| ruling::inspect(row, settings.rulings.as_ref(), &points.project))
            .collect()
    } else {
        vec![]
    };
    let (stalled, record) = stall::stalled(
        &issues,
        rate.hours_per_point,
        settings,
        &record_from(state, target),
        now,
    );
    let open = issues.iter().filter(|i| i.open()).count();
    let report = Report {
        sprint: target.url.clone(),
        open,
        in_progress: issues.iter().filter(|i| i.watched()).count(),
        hours_per_point: rate.hours_per_point,
        samples: rate.samples,
        stalled,
        progress: progress::scan(&issues, &rulings, now),
        rulings,
        done: !issues.is_empty() && open == 0,
    };
    Ok((report, record, rate, issues))
}

fn hours(value: f64) -> String {
    if value >= 48. && value % 24. == 0. {
        format!("{:.0} d", value / 24.)
    } else if value.fract() == 0. {
        format!("{value:.0} h")
    } else if value.abs() < 0.1 {
        format!("{:.0} s", value * 3600.)
    } else {
        format!("{value:.1} h")
    }
}

/// The ask the parent reads: what is stalled and by how much.
fn ask(session: &str, target: &Target, report: &Report, now: f64) -> NewAsk {
    let rows: Vec<String> = report
        .stalled
        .iter()
        .map(|f| {
            format!(
                "{} ({}, {} ×{}, {}{} pts, {}) idle {}, allowance {}",
                f.key,
                f.status,
                f.priority,
                f.priority_weight,
                if f.estimated {
                    ""
                } else {
                    "no estimate, taken as "
                },
                f.points,
                f.assignee.as_deref().unwrap_or("unassigned"),
                hours(f.idle_hours),
                hours(f.allowance_hours),
            )
        })
        .collect();
    let count = rows.len();
    let mut summary = format!(
        "Jira watcher: {count} issue{} in progress with no Jira activity for far longer than {} story points allow: {}",
        if count == 1 { "" } else { "s" },
        if count == 1 { "its" } else { "their" },
        rows.join("; "),
    );
    if summary.chars().count() > SUMMARY_LIMIT {
        summary = summary.chars().take(SUMMARY_LIMIT - 1).collect::<String>() + "…";
    }
    let issues: Vec<Value> = report
        .stalled
        .iter()
        .map(|f| {
            let mut row = json!(f);
            row["url"] = json!(format!("{}/browse/{}", target.site, f.key));
            row
        })
        .collect();
    NewAsk {
        id: format!("watch:{session}:{}", (now * 1000.) as i64),
        source: json!({"kind":"jira_watch","sprint":target.url,
            "hours_per_point":report.hours_per_point,"samples":report.samples,"issues":issues})
        .to_string(),
        summary,
        due: now,
    }
}

/// A thread to watch: its sprint and its `jira_watch` state.
#[derive(Clone, Debug, PartialEq)]
pub struct Watched {
    pub session: String,
    pub target: Target,
    pub state: Value,
}

/// The watches that are up: active threads the owner started that track a
/// sprint on the configured Jira site, neither paused nor finished.
pub fn watches(u: &mut dyn Unit, config: &Config) -> Result<Vec<Watched>> {
    let site = &config.jira.story_points.site;
    let mut found = Vec::new();
    for thread in u.threads(&["active".to_owned()], 1000)? {
        let context: Value = serde_json::from_str(&thread.context_json).unwrap_or_default();
        let Some(target) = context["jira_sprint"].as_str().and_then(Target::parse) else {
            continue;
        };
        let state = &context["jira_watch"];
        let same = state["sprint"] == target.url.as_str();
        if &target.site != site
            || state["paused"] == true
            || (same && state["done"] == true)
            || thread.workspace != config.slack.workspace
        {
            continue;
        }
        // Only the thread starter's Fridica writes Jira for a thread, so
        // only it watches the board.
        let root: Option<Value> = u
            .opening_messages(&thread.id, 1)?
            .first()
            .and_then(|m| serde_json::from_str(m).ok());
        let owned = root.is_some_and(|m| {
            m["sender"] == config.owner.slack_user.as_str() && m["ts"] == thread.root_ts.as_str()
        });
        if owned {
            found.push(Watched {
                session: thread.id,
                target,
                state: state.clone(),
            });
        }
    }
    Ok(found)
}

/// The sprint a thread tracks, if any, and its `jira_watch` state.
pub fn state(u: &mut dyn Unit, session: &str) -> Result<(Option<Target>, Value)> {
    let context: Value = u
        .thread(session)?
        .and_then(|t| serde_json::from_str(&t.context_json).ok())
        .unwrap_or_default();
    Ok((
        context["jira_sprint"].as_str().and_then(Target::parse),
        context["jira_watch"].clone(),
    ))
}

/// Pause or resume a thread's watch. Resuming also reopens a finished one.
pub fn set_paused(u: &mut dyn Unit, session: &str, paused: bool) -> Result<()> {
    let patch = if paused {
        json!({"jira_watch":{"paused":true}})
    } else {
        json!({"jira_watch":{"paused":null,"done":null}})
    };
    u.patch_context(session, &patch.to_string())
}

struct Plan {
    next: f64,
    failures: u32,
}

/// What the supervisor remembers between passes. Losing it costs one early
/// poll of each sprint and one more read of the finished issues.
#[derive(Default)]
pub struct Schedule {
    plans: HashMap<String, Plan>,
    rates: HashMap<String, Rate>,
}

/// Polls every watch when it is due.
pub struct Watcher<B: Board> {
    pub config: Arc<Config>,
    pub store: Shared,
    pub clock: Arc<dyn Clock>,
    pub board: Arc<B>,
}

impl<B: Board> Watcher<B> {
    /// Run until `stop` is set. A failed pass is retried at the next tick.
    pub async fn run(self, mut stop: watch::Receiver<bool>) {
        let mut schedule = Schedule::default();
        while !*stop.borrow() {
            let _ = self.pass(&mut schedule).await;
            tokio::select! {
                _ = tokio::time::sleep(TICK) => {}
                changed = stop.changed() => if changed.is_err() { break },
            }
        }
    }

    /// Poll the watches that are due; returns what each poll found.
    pub async fn pass(&self, schedule: &mut Schedule) -> Result<Vec<(String, Report)>> {
        let now = self.clock.now();
        let config = self.config.clone();
        let up = transact(&*self.store, move |u| watches(u, &config)).await?;
        schedule
            .plans
            .retain(|session, _| up.iter().any(|w| &w.session == session));
        let interval = f64::from(self.config.jira.watch.interval_minutes) * 60.;
        let mut reports = Vec::new();
        for watched in up {
            let plan = schedule
                .plans
                .entry(watched.session.clone())
                .or_insert(Plan {
                    next: now,
                    failures: 0,
                });
            if plan.next > now {
                continue;
            }
            let project = format!(
                "{}|{}",
                watched.target.site, self.config.jira.story_points.project
            );
            let known = schedule.rates.get(&project).copied();
            let outcome = check(
                &*self.board,
                &self.config,
                &watched.target,
                &watched.state,
                known,
                now,
            )
            .await;
            match outcome {
                Ok((report, record, rate, _)) => {
                    schedule.rates.insert(project, rate);
                    plan.failures = 0;
                    plan.next = now + interval;
                    if let Some(report) = self.keep(&watched, report, record, now).await? {
                        reports.push((watched.session, report));
                    }
                }
                Err(error) => {
                    plan.failures += 1;
                    let wait = interval * 2f64.powi(plan.failures.min(10) as i32);
                    plan.next = now + wait.min(LONGEST_WAIT);
                    // One note for a failure streak, not one for each retry.
                    if plan.failures == 1 {
                        self.failed(&watched, &error, now).await?;
                    }
                }
            }
        }
        Ok(reports)
    }

    /// Save a poll: the ask if anything is stalled, the watch's state, and
    /// one event for the log. Nothing is saved if the thread stopped
    /// tracking this sprint or was paused meanwhile.
    async fn keep(
        &self,
        watched: &Watched,
        mut report: Report,
        mut record: Value,
        now: f64,
    ) -> Result<Option<Report>> {
        let (session, target) = (watched.session.clone(), watched.target.clone());
        transact(&*self.store, move |u| {
            let (tracked, state) = state(u, &session)?;
            if tracked.as_ref() != Some(&target) || state["paused"] == true {
                return Ok(None);
            }
            // An acknowledged wait belongs to this exact Jira revision.
            // A deferral already owns its next wake-up. Keep the original
            // report count while the parent is handling or declining it.
            if state["sprint"] == target.url.as_str() {
                for old in state["alerted"].as_array().into_iter().flatten() {
                    let (Some(key), Some(id)) = (old["key"].as_str(), old["ask"].as_str()) else {
                        continue;
                    };
                    let Some(entry) = record.get_mut(key) else {
                        continue;
                    };
                    if old["updated"] != entry["updated"] {
                        continue;
                    }
                    entry["ask"] = json!(id);
                    if report.stalled.iter().any(|f| f.key == key)
                        && matches!(u.obligation_state(id)?.as_str(), "declined" | "deferred")
                    {
                        report.stalled.retain(|f| f.key != key);
                        *entry = old.clone();
                        entry.as_object_mut().unwrap().remove("key");
                    }
                }
            }
            if let Some(ask) = progress::ask(&session, &target, &state, &report.progress, now) {
                u.open_asks(&session, &[ask], now)?;
            }
            // Ruling asks are independent of inactivity and its withdrawal.
            // Save their checkpoints and due asks in the same transaction.
            let previous = if state["sprint"] == target.url.as_str() {
                &state
            } else {
                &Value::Null
            };
            let (rulings, pending) =
                ruling::enqueue(&session, &target, previous, &report.rulings, now);
            if !pending.is_empty() {
                u.open_asks(&session, &pending, now)?;
            }
            let mut asks: Vec<String> = if state["sprint"] == target.url.as_str() {
                serde_json::from_value(state["asks"].clone()).unwrap_or_default()
            } else {
                vec![]
            };
            // Once no issue is stalled, reports nobody has acted on say
            // nothing true any more: withdraw them.
            let mut withdrawn = 0;
            if record.as_object().is_none_or(serde_json::Map::is_empty) {
                for id in asks.drain(..) {
                    let change = ObligationChange {
                        id,
                        state: "declined".into(),
                        details: r#"{"reason":"the issues have had Jira activity since"}"#.into(),
                        due: None,
                    };
                    withdrawn += usize::from(u.change_obligations(&session, &[change], now)?);
                }
            }
            let mut asked = Value::Null;
            if !report.stalled.is_empty() {
                let ask = ask(&session, &target, &report, now);
                for finding in &report.stalled {
                    record[&finding.key]["ask"] = json!(ask.id);
                }
                asked = json!(ask.id);
                asks.push(ask.id.clone());
                u.open_asks(&session, &[ask], now)?;
            }
            let extra = asks.len().saturating_sub(OPEN_REPORTS);
            asks.drain(..extra);
            let state = json!({"jira_watch":{
                "sprint":target.url, "last_poll":now, "last_error":null,
                "hours_per_point":report.hours_per_point, "samples":report.samples,
                "open":report.open, "in_progress":report.in_progress,
                "stalled":record.as_object().map_or(0, serde_json::Map::len),
                "alerted":record_rows(&record),
                "asks":asks, "rulings":rulings, "progress":report.progress,
                "done":report.done.then_some(true),
            }});
            u.patch_context(&session, &state.to_string())?;
            u.record(
                "jira_watch",
                now,
                &json!({"session":session,"report":report,"ask":asked,"withdrawn":withdrawn})
                    .to_string(),
                true,
            )?;
            Ok(Some(report))
        })
        .await
    }

    async fn failed(&self, watched: &Watched, error: &anyhow::Error, now: f64) -> Result<()> {
        let session = watched.session.clone();
        let sprint = watched.target.url.clone();
        // Board errors are written to be shown; see `Board`.
        let reason: String = error.to_string().chars().take(200).collect();
        transact(&*self.store, move |u| {
            u.note(
                "jira_watch_failed",
                &json!({"session":session,"sprint":sprint,"error":reason}).to_string(),
                now,
            )?;
            u.patch_context(
                &session,
                &json!({"jira_watch":{"last_error":reason,"last_poll":now}}).to_string(),
            )
        })
        .await
    }
}

/// The production watcher, or `None` when Jira or the watcher is off or the
/// credential cannot be read. `token` is a `JIRA_API_TOKEN` already in the
/// daemon's environment, and `email` its `JIRA_EMAIL`.
pub async fn system(
    config: Arc<Config>,
    store: Shared,
    clock: Arc<dyn Clock>,
    token: Option<std::ffi::OsString>,
    email: String,
) -> Result<Option<Watcher<Atlassian>>> {
    if !config.jira.enabled || !config.jira.watch.enabled {
        return Ok(None);
    }
    let token = tokio::task::spawn_blocking(move || {
        crate::secrets::jira_token(&crate::secrets::NativeStore, token.as_deref())
    })
    .await
    .map_err(|_| anyhow!("the Jira credential could not be read"))??;
    Ok(Some(Watcher {
        config,
        store,
        clock,
        board: Arc::new(Atlassian { token, email }),
    }))
}

/// `fridica watch <thread> --check`: read the thread's sprint from this
/// process with the owner's Jira credential and report what the watcher
/// would see. Nothing is saved, and the daemon's own schedule is untouched.
pub async fn check_now(config: Option<std::path::PathBuf>, context: &Value) -> Result<Value> {
    let target = context["jira_sprint"]
        .as_str()
        .and_then(Target::parse)
        .context("this thread tracks no Jira sprint")?;
    let load = crate::config::LoadContext::current()?;
    let config = crate::config::load(&config.unwrap_or_else(|| load.default_config()), &load)?;
    let token = std::env::var_os(crate::config::jira::TOKEN_ENV);
    let token = tokio::task::spawn_blocking(move || {
        crate::secrets::jira_token(&crate::secrets::NativeStore, token.as_deref())
    })
    .await
    .map_err(|_| anyhow!("the Jira credential could not be read"))??;
    let board = Atlassian {
        token,
        email: std::env::var(fridica_agent::jira::EMAIL_ENV).unwrap_or_default(),
    };
    let now = crate::core::time::SystemClock.now();
    let (report, _, rate, issues) =
        check(&board, &config, &target, &context["jira_watch"], None, now).await?;
    let mut value = json!(report);
    value["issues"] = json!(stall::standing(
        &issues,
        rate.hours_per_point,
        &config.jira.watch,
        now
    ));
    value["umbrellas"] = json!(stall::umbrellas(&issues));
    Ok(value)
}
