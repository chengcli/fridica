use fridica::{
    attention::{self, Message},
    config::{loader, Config, LoadContext},
    core::{delivery::AdapterFuture, store::Store as _, time::ReplayClock},
    store::Store,
    watch::{self, Board, Query, Schedule, Watcher},
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

#[path = "support/coordination_trace.rs"]
mod coordination_trace;
#[path = "support/watch_shared.rs"]
mod shared;
#[path = "support/watch_trace.rs"]
mod watch_trace;
use coordination_trace::Trace;
use watch_trace::Snapshot;

const HOUR: f64 = 3600.;
/// 2026-12-13T16:14-0500, the `updated` of every row below.
const UPDATED: f64 = 1_797_196_440.;
const SPRINT: &str = "https://fridica.atlassian.net/issues/?jql=sprint%20%3D%207";
const OWNED: &str = "TTEAM:CROOM:100.1";
const OTHERS: &str = "TTEAM:CROOM:100.2";

fn row(key: &str, category: &str, points: Option<f64>) -> Value {
    json!({"key":key,"fields":{
        "summary":format!("Work on {key}"),
        "issuetype":{"name":"Task"},
        "status":{"name":category,"statusCategory":{"name":category}},
        "assignee":{"displayName":"Sihe"},
        "created":"2026-12-01T09:00-0500",
        "updated":"2026-12-13T16:14-0500",
        "customFields":{"Story point estimate":{"id":"customfield_10016","value":points}}}})
}

#[derive(Default)]
struct Fake {
    sprint: Mutex<Vec<Value>>,
    finished: Mutex<Vec<Value>>,
    rulings: Mutex<Vec<Value>>,
    fail: AtomicBool,
    coverage: Mutex<Option<watch::PageCoverage>>,
    calls: Mutex<Vec<(String, Vec<Query>)>>,
}
impl Board for Fake {
    fn search<'a>(
        &'a self,
        site: &'a str,
        queries: &'a [Query],
    ) -> AdapterFuture<'a, anyhow::Result<Vec<watch::SearchResult>>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push((site.to_owned(), queries.to_vec()));
            anyhow::ensure!(!self.fail.load(Ordering::SeqCst), "Jira search failed");
            Ok(queries
                .iter()
                .map(|q| {
                    let issues = if q.jql.contains("labels = ruling") {
                        self.rulings.lock().unwrap().clone()
                    } else if q.jql.starts_with("sprint = ") {
                        self.sprint.lock().unwrap().clone()
                    } else {
                        self.finished.lock().unwrap().clone()
                    };
                    let coverage = if q.jql == "sprint = 7" {
                        self.coverage
                            .lock()
                            .unwrap()
                            .unwrap_or(watch::PageCoverage::Complete)
                    } else {
                        watch::PageCoverage::Complete
                    };
                    watch::SearchResult { issues, coverage }
                })
                .collect())
        })
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    store: Store,
    clock: Arc<ReplayClock>,
    board: Arc<Fake>,
    watcher: Watcher<Fake>,
    schedule: Schedule,
}
impl Harness {
    async fn new() -> Self {
        Self::with(|_| {}).await
    }
    async fn with(change: impl FnOnce(&mut Config)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let corpus: Value = serde_json::from_str(include_str!("corpus/placement.json")).unwrap();
        let mut config: Config = loader::parse(
            corpus["source"].as_str().unwrap(),
            &dir.path().join("config.toml"),
            &LoadContext {
                home: dir.path().into(),
                uid: 1,
                runtime_dir: None,
                protected: vec![],
            },
        )
        .unwrap();
        config.jira.enabled = true;
        change(&mut config);
        let store = Store::open(dir.path().join("db")).await.unwrap();
        let clock = Arc::new(ReplayClock::new(UPDATED + 21. * HOUR));
        let board = Arc::new(Fake::default());
        let watcher = Watcher {
            config: Arc::new(config),
            store: Arc::new(store.clone()),
            clock: clock.clone(),
            board: board.clone(),
        };
        let h = Self {
            _dir: dir,
            store,
            clock,
            board,
            watcher,
            schedule: Schedule::default(),
        };
        // One thread the owner started and one somebody else did; both
        // track the sprint.
        for (n, sender) in [(1, "UOWNER"), (2, "UALICE")] {
            attention::intake(
                &h.store,
                Message {
                    files: vec![],
                    event_id: format!("e{n}"),
                    workspace: "TTEAM".into(),
                    channel: "CROOM".into(),
                    ts: format!("100.{n}"),
                    thread_ts: None,
                    sender: sender.into(),
                    text: "Campaign".into(),
                    source: "socket".into(),
                    meta: None,
                    attachments: vec![],
                },
                "UOWNER".into(),
                20.,
                900.,
                format!("o{n}"),
            )
            .await
            .unwrap();
            let session = format!("TTEAM:CROOM:100.{n}");
            h.store
                .transact(move |u| {
                    u.patch_context(&session, &json!({"jira_sprint":SPRINT}).to_string())
                })
                .await
                .unwrap();
        }
        h
    }
    async fn pass(&mut self) -> Vec<(String, watch::Report)> {
        self.watcher.pass(&mut self.schedule).await.unwrap()
    }
    fn later(&self, hours: f64) {
        use fridica::core::time::Clock;
        self.clock.set(self.clock.now() + hours * HOUR);
    }
    fn polls(&self) -> usize {
        self.board.calls.lock().unwrap().len()
    }
    async fn scalar(&self, sql: &str) -> String {
        let sql = sql.to_owned();
        self.store
            .call(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?))
            .await
            .unwrap()
    }
    async fn state(&self) -> Value {
        serde_json::from_str(
            &self
                .scalar(&format!(
                    "SELECT json_extract(context_json,'$.jira_watch') FROM threads WHERE id='{OWNED}'"
                ))
                .await,
        )
        .unwrap()
    }
}

#[tokio::test]
async fn a_stalled_issue_wakes_the_parent_once_for_each_idle_stretch() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![
        row("PM-1", "In Progress", Some(5.)),
        row("PM-2", "To Do", Some(1.)),
    ];
    // Missing priority defaults to Medium, halving the 20-hour allowance.
    h.clock.set(UPDATED + 11. * HOUR);
    let reports = h.pass().await;
    assert_eq!(reports.len(), 1, "only the owner's thread is watched");
    let (session, report) = &reports[0];
    assert_eq!(session, OWNED);
    assert_eq!(
        (report.open, report.in_progress, report.done),
        (2, 1, false)
    );
    assert_eq!((report.hours_per_point, report.samples), (2., 0));
    assert_eq!(report.stalled.len(), 1);
    assert_eq!(report.stalled[0].key, "PM-1");
    {
        let calls = h.board.calls.lock().unwrap();
        let (site, queries) = &calls[0];
        assert_eq!(site, "https://fridica.atlassian.net");
        assert_eq!(queries.len(), 2, "sprint and rulings without history");
        assert_eq!(queries[0].jql, "sprint = 7");
    }
    // One ask in the owner's thread, due now, so the parent gets a turn.
    assert_eq!(
        h.scalar("SELECT session_id||'|'||kind||'|'||state FROM obligations")
            .await,
        format!("{OWNED}|ask|open")
    );
    let summary = h.scalar("SELECT summary FROM obligations").await;
    assert!(
        summary.contains("PM-1 (In Progress, Medium ×0.5, 5 pts, Sihe) idle 11 h, allowance 10 h"),
        "{summary}"
    );
    let source: Value =
        serde_json::from_str(&h.scalar("SELECT source_json FROM obligations").await).unwrap();
    assert_eq!(source["kind"], "jira_watch");
    assert_eq!(
        source["issues"][0]["url"],
        "https://fridica.atlassian.net/browse/PM-1"
    );
    use fridica::core::time::Clock;
    let now = h.clock.now();
    assert_eq!(
        h.store.transact(move |u| u.queue_due(now)).await.unwrap(),
        1
    );
    assert_eq!(
        h.scalar("SELECT kind||'|'||ref FROM thread_inbox WHERE kind='obligation_due'")
            .await,
        format!("obligation_due|watch:{OWNED}:{}", (now * 1000.) as i64)
    );
    let state = h.state().await;
    let source_id = format!("watch:{OWNED}:{}", (now * 1000.) as i64);
    assert_eq!(
        state["alerted"],
        json!([{"key":"PM-1","updated":"2026-12-13T16:14-0500","reports":1,"ask":source_id}])
    );
    assert_eq!((&state["open"], &state["stalled"]), (&json!(2), &json!(1)));
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM replay_events WHERE kind='jira_watch'")
            .await,
        "1"
    );

    // Not due again for half an hour.
    h.later(0.25);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 1);
    // The next poll does not report the same stretch.
    h.later(0.5);
    let reports = h.pass().await;
    assert!(reports[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations")
            .await,
        "1"
    );
    // The original open ask still owns this condition across intervals.
    h.later(10.);
    let reports = h.pass().await;
    assert!(reports[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT group_concat(state) FROM obligations")
            .await,
        "open"
    );
    // Activity on the issue withdraws the reports nobody acted on.
    let mut moved = row("PM-1", "In Progress", Some(5.));
    moved["fields"]["updated"] = json!("2026-12-14T14:00-0500");
    *h.board.sprint.lock().unwrap() = vec![moved];
    h.later(0.75);
    assert!(h.pass().await[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT group_concat(state) FROM obligations")
            .await,
        "declined"
    );
    let state = h.state().await;
    assert_eq!(
        (&state["asks"], &state["alerted"]),
        (&json!([]), &json!([]))
    );
}

#[tokio::test]
async fn a_watch_goes_down_when_paused_or_done_and_backs_off_a_failing_board() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", Some(5.))];

    // Paused: nothing is read. Resumed: it is.
    h.store
        .transact(|u| watch::set_paused(u, OWNED, true))
        .await
        .unwrap();
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 0);
    h.store
        .transact(|u| watch::set_paused(u, OWNED, false))
        .await
        .unwrap();

    // A failing board opens nothing, is noted once and is retried later.
    h.board.fail.store(true, Ordering::SeqCst);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 1);
    assert_eq!(h.state().await["last_error"], "Jira search failed");
    h.later(0.75);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 1, "one interval is not enough after a failure");
    h.later(0.5);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 2);
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM health_events WHERE kind='jira_watch_failed'")
            .await,
        "1"
    );
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations")
            .await,
        "0"
    );

    // Recovered, with every issue done: the watch ends.
    h.board.fail.store(false, Ordering::SeqCst);
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "Done", Some(5.))];
    h.later(3.);
    let reports = h.pass().await;
    assert!(reports[0].1.done && reports[0].1.stalled.is_empty());
    let state = h.state().await;
    assert_eq!(state["done"], true);
    assert!(state["last_error"].is_null());
    h.later(1.);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 3);
    // A thread that stops tracking the sprint is no longer watched either.
    h.store
        .transact(|u| watch::set_paused(u, OWNED, false))
        .await
        .unwrap();
    h.store
        .transact(|u| u.patch_context(OTHERS, &json!({"jira_sprint":null}).to_string()))
        .await
        .unwrap();
    h.later(1.);
    assert_eq!(h.pass().await.len(), 1);
}

#[tokio::test]
async fn a_learned_rate_comes_from_finished_issues_and_is_read_once_a_day() {
    let mut h = Harness::with(|config| config.jira.watch.learn = true).await;
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", Some(5.))];
    // Five finished issues of one point that each took ten hours.
    *h.board.finished.lock().unwrap() = (10..15)
        .map(|n| {
            let mut done = row(&format!("PM-{n}"), "Done", Some(1.));
            done["fields"]["resolutiondate"] = json!("2026-12-01T19:00:00.000-0500");
            done
        })
        .collect();
    // At 10 hours per point, 21 idle hours are well within the 50-hour Medium allowance.
    let reports = h.pass().await;
    let report = &reports[0].1;
    assert_eq!((report.hours_per_point, report.samples), (10., 5));
    assert!(report.stalled.is_empty());
    {
        let calls = h.board.calls.lock().unwrap();
        let queries = &calls[0].1;
        assert_eq!(queries.len(), 3, "sprint, history and rulings");
        assert!(queries[1]
            .jql
            .starts_with("project = CANOE AND statusCategory = Done AND resolved >= -30d"));
        assert_eq!(queries[1].view, Some("evidence"));
    }
    // The rate is kept for a day.
    h.later(0.75);
    h.pass().await;
    assert_eq!(h.board.calls.lock().unwrap()[1].1.len(), 2);
    h.later(24.);
    h.pass().await;
    assert_eq!(h.board.calls.lock().unwrap()[2].1.len(), 3);
}

#[tokio::test]
async fn priority_reaches_parent_and_missed_intervals_do_not_cause_a_burst() {
    let mut h = Harness::new().await;
    let mut issue = row("PM-1", "In Progress", Some(5.));
    issue["fields"]["priority"] = json!({"name":"Highest"});
    *h.board.sprint.lock().unwrap() = vec![issue];
    // First poll at 21 hours, ten weighted intervals into the idle stretch.
    let reports = h.pass().await;
    assert!(h.board.calls.lock().unwrap()[0].1[0]
        .fields
        .iter()
        .any(|f| f == "priority"));
    assert_eq!(reports[0].1.stalled[0].report, 1);
    let source: Value =
        serde_json::from_str(&h.scalar("SELECT source_json FROM obligations").await).unwrap();
    let finding = &source["issues"][0];
    assert_eq!(finding["priority"], "Highest");
    assert_eq!(finding["priority_weight"], 0.1);
    assert_eq!(finding["allowance_hours"], 2.);
    h.later(0.75);
    assert!(h.pass().await[0].1.stalled.is_empty());
    h.later(0.75);
    assert!(h.pass().await[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT count(*) || '' FROM obligations").await,
        "1"
    );
}

fn ruling_ids() -> fridica::config::jira::Rulings {
    fridica::config::jira::Rulings {
        pi_account_id: "pi".into(),
        suggestion_account_id: "writer".into(),
    }
}

fn comment(id: u64, author: &str, body: &str) -> Value {
    json!({"id":id.to_string(),"author":{"accountId":author,"displayName":if author == "pi" { "  Lin  Chen " } else { author }},"body":body})
}

fn decision(comments: Vec<Value>) -> Value {
    json!({"key":"CANOE-147","fields":{"labels":["ruling"],"assignee":{"displayName":"lin chen","accountId":"pi"},
        "comment":{"total":comments.len(),"comments":comments}}})
}

const SUGGESTION: &str = "Suggested ruling [CANOE-147]\nUse the reference floor.";

#[tokio::test]
async fn an_in_progress_ruling_uses_only_the_decision_workflow() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![row("CANOE-147", "In Progress", None)];
    let mut comments = vec![comment(1, "pi", SUGGESTION)];
    *h.board.rulings.lock().unwrap() = vec![decision(comments.clone())];
    let reports = h.pass().await;
    assert!(reports[0].1.stalled.is_empty());
    assert_eq!(
        reports[0].1.waiting["CANOE-147"],
        watch::progress::Wait::Ruling
    );
    assert_eq!(
        h.scalar("SELECT count(*) || '' FROM obligations").await,
        "0"
    );

    comments.push(comment(2, "pi", "Agree"));
    *h.board.rulings.lock().unwrap() = vec![decision(comments)];
    h.later(1.);
    assert!(h.pass().await[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT group_concat(json_extract(source_json,'$.action')) FROM obligations")
            .await,
        "agree"
    );
    assert_eq!(
        h.scalar("SELECT count(*) || '' FROM obligations").await,
        "1"
    );
}

#[tokio::test]
async fn pi_decision_wakes_without_a_stall_and_survives_repolls() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![row("CANOE-147", "To Do", None)];
    *h.board.rulings.lock().unwrap() = vec![decision(vec![])];
    h.pass().await;
    {
        let calls = h.board.calls.lock().unwrap();
        let query = &calls[0].1[1];
        assert_eq!(
            query.jql,
            "sprint = 7 AND project = CANOE AND labels = ruling AND statusCategory != Done"
        );
        assert_eq!(query.view, Some("full"));
        assert!(query.fields.iter().any(|field| field == "assignee"));
    }
    let action = "SELECT json_extract(source_json,'$.action') FROM obligations ORDER BY created DESC LIMIT 1";
    let count = "SELECT CAST(count(*) AS TEXT) FROM obligations";
    assert_eq!(h.scalar(action).await, "suggest");
    let mut comments = vec![
        comment(1, "pi", "Agree"),
        comment(2, "writer", SUGGESTION),
        comment(3, "other", "Agree"),
    ];
    *h.board.rulings.lock().unwrap() = vec![decision(comments.clone())];
    h.later(1.);
    h.pass().await;
    assert_eq!(h.scalar(count).await, "1");
    comments.push(comment(4, "pi", "  aGrEe "));
    *h.board.rulings.lock().unwrap() = vec![decision(comments.clone())];
    h.later(1.);
    h.pass().await;
    let source: Value = serde_json::from_str(
        &h.scalar("SELECT source_json FROM obligations ORDER BY created DESC LIMIT 1")
            .await,
    )
    .unwrap();
    assert_eq!(source["kind"], "jira_ruling");
    assert_eq!(source["proposal"], 2);
    assert_eq!(source["reply"], 4);
    assert_eq!(source["action"], "agree");
    assert!(!source.to_string().contains("reference floor"));
    h.schedule = Schedule::default();
    h.pass().await;
    assert_eq!(h.scalar(count).await, "2");
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations WHERE state='open'")
            .await,
        "2"
    );
    use fridica::core::time::Clock;
    let now = h.clock.now();
    assert_eq!(
        h.store.transact(move |u| u.queue_due(now)).await.unwrap(),
        2
    );
    comments.push(comment(5, "writer", SUGGESTION));
    *h.board.rulings.lock().unwrap() = vec![decision(comments.clone())];
    h.later(1.);
    h.pass().await;
    assert_eq!(
        h.scalar(count).await,
        "2",
        "old reply cannot accept new proposal"
    );
    comments.push(comment(6, "pi", "Use a different floor."));
    *h.board.rulings.lock().unwrap() = vec![decision(comments.clone())];
    h.later(1.);
    h.pass().await;
    assert_eq!(h.scalar(action).await, "reply");
    comments[5]["body"] = json!("Agree");
    *h.board.rulings.lock().unwrap() = vec![decision(comments)];
    h.later(1.);
    h.pass().await;
    assert_eq!(h.scalar(action).await, "review");
}

#[test]
fn only_an_unambiguous_pi_reply_can_be_an_agreement() {
    use watch::ruling::{inspect, Action};
    let ids = ruling_ids();
    let check = |row: &Value| inspect(row, Some(&ids), "CANOE").unwrap().action;
    let proposal = comment(10, "writer", SUGGESTION);
    let vote = comment(11, "pi", "Agree");
    let mut item = decision(vec![vote.clone(), proposal.clone()]);
    assert_eq!(check(&item), Action::Agree);
    assert!(inspect(&item, Some(&ids), "OTHER").is_none());
    item["fields"]["comment"]["truncated"] = json!(true);
    assert_eq!(check(&item), Action::Review);
    let mut shared = ids.clone();
    shared.pi_account_id = "writer".into();
    assert_eq!(
        inspect(
            &decision(vec![proposal.clone(), comment(12, "writer", "Agree")]),
            Some(&shared),
            "CANOE"
        )
        .unwrap()
        .action,
        Action::Review
    );
    assert_eq!(
        check(&decision(vec![
            comment(9, "other", SUGGESTION),
            vote.clone()
        ])),
        Action::Review
    );
    assert_eq!(
        check(&decision(vec![
            proposal.clone(),
            comment(12, "pi", "Agree if validated")
        ])),
        Action::Reply
    );
    assert_eq!(
        check(&decision(vec![
            proposal.clone(),
            vote.clone(),
            comment(12, "pi", "Wait")
        ])),
        Action::Review
    );
    let mut truncated = vote;
    truncated["bodyTruncated"] = json!(true);
    assert_eq!(check(&decision(vec![proposal, truncated])), Action::Review);
}

#[test]
fn edited_proposals_need_review_until_replaced_by_a_new_comment() {
    use watch::ruling::{enqueue, inspect};
    let target = watch::Target::parse(SPRINT).unwrap();
    let mut state = json!({});
    let mut observe = |items| {
        let found = inspect(&decision(items), Some(&ruling_ids()), "CANOE").unwrap();
        let (saved, asks) = enqueue(OWNED, &target, &state, &[found], UPDATED);
        state["rulings"] = saved;
        asks.first()
            .map(|ask| serde_json::from_str::<Value>(&ask.source).unwrap()["action"].clone())
    };
    let original = comment(1, "writer", SUGGESTION);
    assert_eq!(observe(vec![original]), None);
    let edit = comment(
        1,
        "writer",
        "Suggested ruling [CANOE-147]\nChange the floor.",
    );
    assert_eq!(observe(vec![edit.clone()]), Some(json!("review")));
    assert_eq!(observe(vec![edit.clone()]), None);
    let vote = comment(2, "pi", "Agree");
    assert_eq!(
        observe(vec![edit.clone(), vote.clone()]),
        Some(json!("review"))
    );
    assert_eq!(observe(vec![edit, vote]), None);
    let revised = comment(3, "writer", SUGGESTION);
    assert_eq!(observe(vec![revised.clone()]), None);
    assert_eq!(
        observe(vec![revised, comment(4, "pi", "Agree")]),
        Some(json!("agree"))
    );
}

#[test]
fn automatic_rulings_match_the_assignee_and_require_a_real_proposal_for_agree() {
    use watch::ruling::{inspect, Action};
    let check = |row: &Value| inspect(row, None, "CANOE").unwrap().action;
    let proposal = comment(10, "pi", SUGGESTION);
    let vote = comment(11, "pi", "Agree");
    assert_eq!(check(&decision(vec![proposal.clone()])), Action::Waiting);
    assert_eq!(check(&decision(vec![vote.clone()])), Action::Review);
    assert_eq!(
        check(&decision(vec![comment(1, "pi", "Use option B")])),
        Action::Reply
    );
    let mut item = decision(vec![proposal, vote]);
    assert_eq!(check(&item), Action::Agree);
    let author = &mut item["fields"]["comment"]["comments"][1]["author"];
    author["accountId"] = json!("another-account");
    assert_eq!(check(&item), Action::Review);
    item["fields"]["comment"]["comments"][1]["author"] = json!({"displayName":"Lin Chen"});
    assert_eq!(check(&item), Action::Agree);
    item["fields"]["assignee"] = json!({"displayName":"Lin"});
    assert_eq!(check(&item), Action::Waiting);
    item["fields"]["assignee"] = Value::Null;
    assert_eq!(check(&item), Action::Unassigned);
}

#[test]
fn assignment_after_an_unassigned_poll_rechecks_the_reply_once() {
    use watch::ruling::{enqueue, inspect};
    let target = watch::Target::parse(SPRINT).unwrap();
    let mut state = json!({});
    let mut check = |row: &Value| {
        let found = inspect(row, None, "CANOE").unwrap();
        let (saved, asks) = enqueue(OWNED, &target, &state, &[found], UPDATED);
        state["rulings"] = saved;
        asks.first()
            .map(|ask| serde_json::from_str::<Value>(&ask.source).unwrap()["action"].clone())
    };
    let mut item = decision(vec![
        comment(10, "writer", SUGGESTION),
        comment(11, "pi", "Agree"),
    ]);
    let assignee = item["fields"]["assignee"].take();
    assert_eq!(check(&item), Some(json!("unassigned")));
    assert_eq!(check(&item), None);
    item["fields"]["assignee"] = assignee;
    assert_eq!(check(&item), Some(json!("agree")));
    assert_eq!(check(&item), None);
}

#[tokio::test]
async fn progress_tracks_epics_blockers_deadlines_and_idle_campaigns() {
    let mut h = Harness::new().await;
    let mut epic = row("PM-1", "In Progress", None);
    epic["fields"]["issuetype"]["name"] = json!("Epic");
    let mut task = row("PM-2", "In Progress", None);
    task["fields"]["parent"] = json!({"key":"PM-1"});
    let mut next = row("PM-3", "To Do", None);
    next["fields"]["issuelinks"] = json!([{"type":{"inward":"is blocked by"},
        "inwardIssue":{"key":"PM-2"}}]);
    next["fields"]["duedate"] = json!("2026-12-17");
    h.clock.set(UPDATED + HOUR);
    *h.board.sprint.lock().unwrap() = vec![epic, task, next];
    h.pass().await;
    let count = "SELECT CAST(count(*) AS TEXT) FROM obligations WHERE json_extract(source_json,'$.kind')='jira_progress'";
    assert_eq!(h.scalar(count).await, "0");
    {
        let mut rows = h.board.sprint.lock().unwrap();
        rows[1] = row("PM-2", "Done", None);
        rows[1]["fields"]["parent"] = json!({"key":"PM-1"});
    }
    h.later(1.);
    h.pass().await;
    assert_eq!(h.scalar(count).await, "1");
    let signals = h.state().await["progress"].clone();
    let has = |reason: &str| {
        signals
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["reason"] == reason)
    };
    assert!(has("children_done") && has("unblocked") && has("no_active_tasks"));
    assert!(!has("due_soon"));
    h.schedule = Schedule::default();
    h.pass().await;
    assert_eq!(h.scalar(count).await, "1");
    h.later(28.);
    h.pass().await;
    assert_eq!(h.scalar(count).await, "2");
    assert!(h.state().await["progress"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["reason"] == "due_soon"));
}

#[tokio::test]
async fn handled_idle_reports_stay_quiet_until_jira_changes() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", None)];
    h.pass().await;
    h.store
        .call(|c| {
            c.execute(
                "UPDATE obligations SET state='declined' WHERE kind='ask'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    h.later(24.);
    h.schedule = Schedule::default();
    assert!(h.pass().await[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations")
            .await,
        "1"
    );
    h.board.sprint.lock().unwrap()[0]["fields"]["updated"] = json!("2026-12-14T09:00-0500");
    h.later(1.);
    assert_eq!(h.pass().await[0].1.stalled[0].report, 1);
}

#[test]
fn progress_respects_link_direction_missing_blockers_and_review_only_work() {
    use watch::{
        progress::{scan, Signal},
        stall::Issue,
    };
    let parse = |r: &Value| Issue::parse(r, "customfield_10016", "customfield_10015").unwrap();
    let mut done = row("PM-1", "Done", None);
    done["fields"]["issuelinks"] =
        json!([{"type":{"outward":"blocks"},"outwardIssue":{"key":"PM-2"}}]);
    let mut todo = row("PM-2", "To Do", None);
    let check = |todo: &Value| scan(&[parse(&done), parse(todo)], &[], UPDATED);
    assert!(matches!(check(&todo)[0], Signal::Unblocked { .. }));
    todo["fields"]["issuelinks"] =
        json!([{"type":{"inward":"is blocked by"},"inwardIssue":{"key":"MISSING-1"}}]);
    assert_eq!(check(&todo), vec![Signal::NoActiveTasks]);
    let mut review = row("PM-3", "In Progress", None);
    review["fields"]["status"]["name"] = json!("In Review");
    assert_eq!(
        scan(&[parse(&review)], &[], UPDATED),
        vec![Signal::NoActiveTasks]
    );
    assert_eq!(
        scan(&[parse(&done)], &[], UPDATED),
        vec![Signal::SprintDone]
    );
    assert!(scan(&[], &[], UPDATED).is_empty());
}

#[tokio::test]
async fn known_waits_keep_progress_checks_and_resume_without_spending_an_alert() {
    use watch::progress::{Signal, Wait};
    let mut h = Harness::new().await;
    let mut rows = vec![];
    for (key, status) in [
        ("PM-1", "Blocked"),
        ("PM-2", " on HOLD "),
        ("PM-3", "In Review"),
    ] {
        let mut held = row(key, "In Progress", None);
        held["fields"]["status"]["name"] = json!(status);
        rows.push(held);
    }
    rows[0]["fields"]["assignee"] = Value::Null;
    let mut future = row("PM-4", "In Progress", None);
    future["fields"]["customfield_10015"] = json!("2026-12-15");
    rows.push(future);
    *h.board.sprint.lock().unwrap() = rows;
    let reports = h.pass().await;
    let report = &reports[0].1;
    assert_eq!(report.in_progress, 4);
    assert!(report.stalled.is_empty());
    assert_eq!(report.waiting.len(), 4);
    assert_eq!(report.waiting["PM-2"], Wait::Status);
    assert_eq!(report.waiting["PM-4"], Wait::FutureStart);
    assert!(report
        .progress
        .contains(&Signal::UnassignedWork { key: "PM-1".into() }));
    assert_eq!(h.state().await["alerted"], json!([]));

    h.later(8.);
    let reports = h.pass().await;
    assert_eq!(reports[0].1.stalled.len(), 1);
    assert_eq!(reports[0].1.stalled[0].key, "PM-4");
    assert_eq!(reports[0].1.stalled[0].report, 1);
    assert_eq!(h.state().await["waiting"].as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn only_confirmed_open_blockers_quiet_idle_work_in_either_direction() {
    let mut h = Harness::new().await;
    let mut blocker = row("PM-1", "To Do", None);
    blocker["fields"]["issuelinks"] =
        json!([{"type":{"outward":"blocks"},"outwardIssue":{"key":"PM-2"}}]);
    let dependent = |key: &str, prerequisite: &str| {
        let mut issue = row(key, "In Progress", None);
        issue["fields"]["issuelinks"] =
            json!([{"type":{"inward":"is blocked by"},"inwardIssue":{"key":prerequisite}}]);
        issue
    };
    *h.board.sprint.lock().unwrap() = vec![
        blocker,
        row("PM-2", "In Progress", None),
        dependent("PM-3", "PM-1"),
        dependent("PM-4", "MISSING-1"),
    ];
    let reports = h.pass().await;
    let report = &reports[0].1;
    assert_eq!(
        json!(report.waiting),
        json!({"PM-2":"open_blocker","PM-3":"open_blocker"})
    );
    assert_eq!(report.stalled.len(), 1);
    assert_eq!(report.stalled[0].key, "PM-4");
    h.board.sprint.lock().unwrap()[0]["fields"]["status"]["statusCategory"]["name"] = json!("Done");
    h.later(1.);
    let reports = h.pass().await;
    let report = &reports[0].1;
    assert!(report.waiting.is_empty());
    assert_eq!(report.progress.len(), 2);
    assert_eq!(report.stalled.len(), 2);
    assert_eq!(h.state().await["waiting"], json!([]));
}

#[tokio::test]
async fn an_open_blocker_withdraws_only_the_affected_ask_and_allows_it_to_return() {
    let mut h = Harness::new().await;
    let mut task = row("PM-1", "In Progress", None);
    task["fields"]["issuelinks"] =
        json!([{"type":{"inward":"is blocked by"},"inwardIssue":{"key":"PM-2"}}]);
    *h.board.sprint.lock().unwrap() = vec![task, row("PM-2", "Done", None)];
    assert_eq!(h.pass().await[0].1.stalled.len(), 1);
    {
        let mut rows = h.board.sprint.lock().unwrap();
        rows[1] = row("PM-2", "To Do", None);
        rows.push(row("PM-3", "In Progress", None));
    }
    h.later(1.);
    let reports = h.pass().await;
    assert_eq!(reports[0].1.stalled[0].key, "PM-3");
    assert_eq!(h.scalar("SELECT state FROM obligations WHERE json_extract(source_json,'$.issues[0].key')='PM-1'").await, "declined");
    h.board.sprint.lock().unwrap()[1] = row("PM-2", "Done", None);
    h.later(1.);
    assert_eq!(h.pass().await[0].1.stalled[0].key, "PM-1");
}

#[tokio::test]
async fn a_deferred_report_keeps_its_checkpoint_without_another_ask() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", None)];
    h.pass().await;
    let until = UPDATED + 72. * HOUR;
    h.store
        .call(move |c| {
            c.execute(
                "UPDATE obligations SET state='deferred',due=? WHERE kind='ask'",
                [until],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    h.later(24.);
    assert!(h.pass().await[0].1.stalled.is_empty());
    // A new Jira revision records the hold. Keep the parent's scheduled wake.
    {
        let mut rows = h.board.sprint.lock().unwrap();
        rows[0]["fields"]["status"]["name"] = json!("On Hold");
        rows[0]["fields"]["updated"] = json!("2026-12-15T16:14-0500");
    }
    h.later(4.);
    assert!(h.pass().await[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT group_concat(state) FROM obligations WHERE json_extract(source_json,'$.kind')='jira_watch'")
            .await,
        "deferred"
    );
    assert_eq!(
        h.store
            .transact(move |u| {
                u.queue_due(until - 1.)?;
                u.queue_due(until)
            })
            .await
            .unwrap(),
        1
    );
}

#[test]
fn an_epic_returns_to_the_watch_after_active_work_stops() {
    use watch::{
        progress::{scan, Signal},
        stall::Issue,
    };
    let mut epic = row("PM-1", "In Progress", None);
    epic["fields"]["issuetype"]["name"] = json!("Epic");
    let mut child = row("PM-2", "In Progress", None);
    child["fields"]["parent"] = json!({"key":"PM-1"});
    let parse = |r: &Value| Issue::parse(r, "customfield_10016", "customfield_10015").unwrap();
    assert!(scan(&[parse(&epic), parse(&child)], &[], UPDATED).is_empty());
    child["fields"]["status"]["name"] = json!("On Hold");
    assert_eq!(
        scan(&[parse(&epic), parse(&child)], &[], UPDATED),
        vec![
            Signal::NoActiveChild { key: "PM-1".into() },
            Signal::NoActiveTasks
        ]
    );
}

#[test]
fn vacant_implementation_seats_wake_once_until_filled() {
    use watch::{
        progress::{ask, scan, Signal},
        stall::Issue,
    };
    let mut work = row("PM-1", "In Progress", None);
    work["fields"]["assignee"] = Value::Null;
    let parse = |r: &Value| Issue::parse(r, "customfield_10016", "customfield_10015").unwrap();
    let signals = scan(&[parse(&work)], &[], UPDATED);
    assert_eq!(signals, vec![Signal::UnassignedWork { key: "PM-1".into() }]);
    let target = watch::Target::parse(SPRINT).unwrap();
    assert!(ask(OWNED, &target, &json!({}), &signals, UPDATED).is_some());
    let state = json!({"sprint":SPRINT, "progress":signals});
    assert!(ask(OWNED, &target, &state, &signals, UPDATED + HOUR).is_none());
    work["fields"]["assignee"] = json!({"displayName":"Lin"});
    assert!(scan(&[parse(&work)], &[], UPDATED).is_empty());
    work["fields"]["assignee"] = Value::Null;
    work["fields"]["labels"] = json!(["ruling"]);
    assert!(scan(&[parse(&work)], &[], UPDATED).is_empty());
}

#[tokio::test]
async fn incomplete_reads_preserve_last_good_checkpoint_and_recover() {
    for coverage in [
        watch::PageCoverage::Complete,
        watch::PageCoverage::Truncated,
        watch::PageCoverage::Uncertain,
    ] {
        let mut h = Harness::new().await;
        *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", Some(5.))];
        h.pass().await;
        let alerts = h.state().await["alerted"].clone();
        let rows = match coverage {
            watch::PageCoverage::Complete => {
                let mut invalid = row("PM-2", "In Progress", None);
                invalid["fields"]["created"] = Value::Null;
                vec![row("PM-1", "Done", None), invalid]
            }
            watch::PageCoverage::Truncated => (1..=500)
                .map(|i| row(&format!("PM-{i}"), "Done", None))
                .collect(),
            watch::PageCoverage::Uncertain => vec![],
        };
        *h.board.sprint.lock().unwrap() = rows;
        *h.board.coverage.lock().unwrap() = Some(coverage);
        h.later(1.);
        assert!(h.pass().await.is_empty());
        let state = h.state().await;
        assert!(state["last_error"].as_str().unwrap().contains("incomplete"));
        assert_ne!(state["done"], true);
        assert_eq!(state["alerted"], alerts);
        assert_eq!(
            h.scalar("SELECT group_concat(state) FROM obligations")
                .await,
            "open"
        );
        h.schedule = Schedule::default();
        h.later(0.6);
        assert!(h.pass().await.is_empty(), "backoff must survive restart");
        *h.board.sprint.lock().unwrap() = vec![row("PM-2", "In Progress", None)];
        *h.board.coverage.lock().unwrap() = None;
        h.later(0.5);
        assert_eq!(h.pass().await[0].1.open, 1);
        assert_eq!(h.polls(), 3);
        assert!(h.state().await["last_error"].is_null());
    }
}

struct Interleave {
    store: Store,
    rebind: bool,
    fail: bool,
    trace: Option<Arc<Mutex<Trace>>>,
    competing: Option<Watcher<watch_trace::Pending>>,
}
impl Board for Interleave {
    fn search<'a>(
        &'a self,
        _: &'a str,
        queries: &'a [Query],
    ) -> AdapterFuture<'a, anyhow::Result<Vec<watch::SearchResult>>> {
        Box::pin(async move {
            // Two committed controls between starting and finishing the I/O.
            if self.rebind {
                self.store
                    .transact(|u| watch::bind_sprint(u, OWNED, &SPRINT.replace("%207", "%208")))
                    .await?;
                self.store
                    .transact(|u| watch::bind_sprint(u, OWNED, SPRINT))
                    .await?;
            } else {
                let claim = if let Some(trace) = &self.trace {
                    Some(watch_trace::request(&self.store, trace, 1).await?)
                } else {
                    None
                };
                for (paused, action, command) in [(true, "Pause", 2), (false, "Resume", 3)] {
                    self.store
                        .transact(move |u| watch::set_paused(u, OWNED, paused))
                        .await?;
                    if let Some(trace) = &self.trace {
                        Snapshot::read(&self.store).await?.record(
                            &mut trace.lock().unwrap(),
                            action,
                            command,
                            "committed",
                            claim,
                        );
                    }
                }
                if let (Some(watcher), Some(trace)) = (&self.competing, &self.trace) {
                    watch_trace::reclaim(watcher).await;
                    Snapshot::read(&self.store).await?.record(
                        &mut trace.lock().unwrap(),
                        "Reclaim",
                        4,
                        "requested",
                        claim,
                    );
                }
            }
            anyhow::ensure!(!self.fail, "stale error");
            let mut pages = vec![
                watch::SearchResult {
                    issues: vec![],
                    coverage: watch::PageCoverage::Complete
                };
                queries.len()
            ];
            pages[0].issues = vec![row("PM-1", "Done", None)];
            Ok(pages)
        })
    }
}

async fn late_completion(case: &'static str, overlap: bool) -> anyhow::Result<()> {
    let mut h = Harness::new().await;
    // Inject an aborted control and report together. Neither may leak into
    // the initial snapshot, even though both SQL writes succeeded.
    let before = Snapshot::read(&h.store).await?;
    let aborted: anyhow::Result<()> = h
        .store
        .transact(|u| {
            watch::set_paused(u, OWNED, true)?;
            u.record("jira_watch", UPDATED, "{}", true)?;
            anyhow::bail!("abort fixture")
        })
        .await;
    assert_eq!(aborted.unwrap_err().to_string(), "abort fixture");
    let mut trace = Trace::new(case, "watch");
    let initial = Snapshot::read(&h.store).await?;
    anyhow::ensure!(initial == before, "aborted watch changes escaped rollback");
    initial.record(&mut trace, "Init", 0, "observed", None);
    let trace = Arc::new(Mutex::new(trace));
    let board = Interleave {
        store: h.store.clone(),
        rebind: false,
        fail: false,
        trace: Some(trace.clone()),
        competing: overlap.then(|| watch_trace::competing_watcher(&h)),
    };
    watch_trace::poll(&mut h, &trace, 1, board).await?;
    trace.lock().unwrap().emit();
    Ok(())
}

#[tokio::test]
async fn trace_late() -> anyhow::Result<()> {
    late_completion("late", false).await
}

#[tokio::test]
async fn trace_overlap() -> anyhow::Result<()> {
    // A fresh request reuses the old sequence number at a new generation.
    late_completion("overlap", true).await
}

#[tokio::test]
async fn trace_incomplete() -> anyhow::Result<()> {
    let mut h = Harness::new().await;
    let mut trace = Trace::new("incomplete", "watch");
    Snapshot::read(&h.store)
        .await?
        .record(&mut trace, "Init", 0, "observed", None);
    let trace = Arc::new(Mutex::new(trace));
    // The first page is an apparently terminal prefix of the second.
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "Done", None)];
    *h.board.coverage.lock().unwrap() = Some(watch::PageCoverage::Truncated);
    for command in 1..=2 {
        if command == 2 {
            h.later(2.);
            h.board
                .sprint
                .lock()
                .unwrap()
                .push(row("PM-2", "In Progress", None));
            *h.board.coverage.lock().unwrap() = None;
        }
        let board = watch_trace::ReadPage {
            store: h.store.clone(),
            trace: trace.clone(),
            command,
            board: h.board.clone(),
        };
        watch_trace::poll(&mut h, &trace, command, board).await?;
    }
    trace.lock().unwrap().emit();
    Ok(())
}

#[tokio::test]
async fn trace_ruling() -> anyhow::Result<()> {
    let mut h = Harness::new().await;
    let mut trace = Trace::new("ruling", "ruling");
    Snapshot::read(&h.store)
        .await?
        .ruling(&mut trace, "Init", 0, "observed");
    let vote = decision(vec![
        comment(1, "writer", SUGGESTION),
        comment(2, "pi", "Agree"),
    ]);
    for (command, action, status) in [
        (1, "Agree", Some("To Do")),
        (2, "Missing", None),
        (3, "Close", Some("Done")),
        (4, "Reopen", Some("To Do")),
        (5, "Repeat", Some("To Do")),
    ] {
        let mut sprint = vec![row("PM-1", "In Progress", Some(100.))];
        if let Some(status) = status {
            sprint.push(row("CANOE-147", status, None));
        }
        *h.board.sprint.lock().unwrap() = sprint;
        *h.board.rulings.lock().unwrap() = if status == Some("To Do") {
            vec![vote.clone()]
        } else {
            vec![]
        };
        h.later(1.);
        let outcome = if h.pass().await.is_empty() {
            "rejected"
        } else {
            "committed"
        };
        Snapshot::read(&h.store)
            .await?
            .ruling(&mut trace, action, command, outcome);
    }
    trace.emit();
    Ok(())
}

#[tokio::test]
async fn obsolete_polls_cannot_commit_success_error_or_backoff() {
    for (rebind, fail) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut h = Harness::new().await;
        let watcher = Watcher {
            config: h.watcher.config.clone(),
            store: h.watcher.store.clone(),
            clock: h.watcher.clock.clone(),
            board: Arc::new(Interleave {
                store: h.store.clone(),
                rebind,
                fail,
                trace: None,
                competing: None,
            }),
        };
        assert!(watcher.pass(&mut h.schedule).await.unwrap().is_empty());
        let state = h.state().await;
        assert_eq!(state["cursor"]["generation"], 2);
        assert!(state["last_poll"].is_null() && state["next_due"].is_null());
        assert_ne!(state["done"], true);
        assert_eq!(
            h.scalar("SELECT count(*) || '' FROM health_events WHERE kind='jira_watch_failed'")
                .await,
            "0"
        );
        assert_eq!(
            h.scalar("SELECT count(*) || '' FROM obligations").await,
            "0"
        );
        *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", None)];
        assert_eq!(
            h.pass().await[0].1.open,
            1,
            "new binding must be due immediately"
        );
    }
}

#[tokio::test]
async fn confirmed_reopening_wakes_once_and_invalidates_old_agreement() {
    let mut h = Harness::new().await;
    let vote = decision(vec![
        comment(1, "writer", SUGGESTION),
        comment(2, "pi", "Agree"),
    ]);
    let open = row("CANOE-147", "To Do", None);
    let active = row("PM-1", "In Progress", Some(100.));
    *h.board.sprint.lock().unwrap() = vec![open.clone(), active.clone()];
    *h.board.rulings.lock().unwrap() = vec![vote.clone()];
    assert_eq!(
        h.pass().await[0].1.rulings[0].action,
        watch::ruling::Action::Agree
    );
    *h.board.rulings.lock().unwrap() = vec![];
    // A missing row alone cannot prove closure.
    *h.board.sprint.lock().unwrap() = vec![active.clone()];
    h.later(1.);
    h.pass().await;
    assert_ne!(h.state().await["rulings"][0]["closed"], true);
    *h.board.sprint.lock().unwrap() = vec![row("CANOE-147", "Done", None), active.clone()];
    h.later(1.);
    h.pass().await;
    assert_eq!(h.state().await["rulings"][0]["closed"], true);
    *h.board.sprint.lock().unwrap() = vec![open, active];
    *h.board.rulings.lock().unwrap() = vec![vote];
    for _ in 0..2 {
        h.later(1.);
        let current = h.pass().await;
        assert_eq!(
            current[0].1.rulings[0].action,
            watch::ruling::Action::Review
        );
        assert_eq!(h.state().await["rulings"][0]["open_generation"], 2);
    }
    assert_eq!(h.scalar("SELECT count(*) || '' FROM obligations WHERE json_extract(source_json,'$.kind')='jira_ruling'").await,"2");
}

#[tokio::test]
async fn watch_discovery_does_not_drop_a_quiet_thread_after_a_thousand_others() {
    let mut h = Harness::new().await;
    h.store
        .transact(|u| {
            for n in 1..=1001 {
                u.open_thread(
                    &format!("TTEAM:COTHER:{n}"),
                    "TTEAM",
                    "COTHER",
                    &n.to_string(),
                    500.,
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(h.pass().await.len(), 1);
    h.schedule = Schedule::default();
    assert!(h.pass().await.is_empty());
}

#[tokio::test]
async fn shadow_compares_conditions_without_creating_another_ask_or_copying_text() {
    let mut h = Harness::with(|config| config.jira.watch.shadow = true).await;
    let mut task = row("PM-1", "In Progress", Some(5.));
    task["fields"]["summary"] = json!("Private example");
    *h.board.sprint.lock().unwrap() = vec![task];
    for _ in 0..2 {
        h.pass().await;
        h.later(13.);
    }
    let rows: Value = serde_json::from_str(&h.scalar(
        "SELECT json_group_array(json(projection_json)) FROM (SELECT projection_json FROM coordination_decisions ORDER BY revision)"
    ).await).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert!(!rows.to_string().contains("Private example"));
    assert!(!rows.to_string().contains("PM-1"));
    assert_eq!(rows[0]["proposed"], 1);
    assert_eq!(rows[0]["observed"], 1);
    assert_eq!(rows[1]["proposed"], 0);
    assert_eq!(rows[1]["observed"], 0);
    assert_eq!(
        h.scalar("SELECT count(*) || '' FROM obligations").await,
        "1"
    );
    assert_eq!(h.scalar("SELECT count(*) || '' FROM outbox").await, "0");
}

#[tokio::test]
async fn optional_board_deltas_are_owned_unchanged_safe_and_ordered() {
    let mut h =
        Harness::with(|c| c.jira.watch.board_threads = vec![OWNED.into(), OTHERS.into()]).await;
    let mut task = row("PM-1", "In Progress", Some(100.));
    task["fields"]["summary"] = json!("<!channel> arbitrary Jira text");
    *h.board.sprint.lock().unwrap() = vec![task];
    h.pass().await;
    let first = h.scalar("SELECT idem_key FROM outbox").await;
    let text = h.scalar("SELECT text FROM outbox").await;
    assert!(text.contains("1 open") && !text.contains("<!channel>"));
    assert_eq!(h.scalar("SELECT session_id FROM outbox").await, OWNED);
    h.later(1.);
    h.pass().await;
    assert_eq!(h.scalar("SELECT count(*) || '' FROM outbox").await, "1");
    h.store
        .call(|c| {
            c.execute("UPDATE outbox SET state='ambiguous'", [])?;
            Ok(())
        })
        .await
        .unwrap();
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "Done", None)];
    h.later(1.);
    h.pass().await;
    assert_eq!(
        h.scalar("SELECT after FROM outbox WHERE state='blocked'")
            .await,
        first
    );
}

#[tokio::test]
async fn a_bad_cursor_does_not_starve_another_watch() {
    let mut h = Harness::new().await;
    h.store.call(|c| {
        c.execute("UPDATE messages SET sender='UOWNER' WHERE ts='100.2'",[])?;
        c.execute("UPDATE threads SET context_json=json_set(context_json,'$.jira_watch.cursor','broken') WHERE id=?",[OWNED])?;
        Ok(())
    }).await.unwrap();
    let reports = h.pass().await;
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].0, OTHERS);
    h.pass().await;
    assert_eq!(
        h.scalar("SELECT count(*) || '' FROM health_events WHERE kind='jira_watch_state_failed'")
            .await,
        "1"
    );
}

#[tokio::test]
async fn removing_channel_scope_disables_even_an_explicit_board() {
    let mut h = Harness::with(|c| {
        c.slack.channels = vec!["COTHER".into()];
        c.jira.watch.board_threads = vec![OWNED.into()];
    })
    .await;
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 0);
    assert_eq!(h.scalar("SELECT count(*) || '' FROM outbox").await, "0");
}
