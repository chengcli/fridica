//! A thread's starter owns its state. Replicas receive numbered snapshots and
//! submit conditional transitions. State and outgoing requests commit together.
mod enrollment;
pub(crate) use enrollment::observe_mentions;
mod state;
pub(crate) mod wire;
use crate::{config::Config, core::parent::ParentRequest};
use anyhow::{ensure, Context, Result};
use fridica_core::store::{NewAsk, ObligationChange, QueuedHandoff, Unit};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
pub use state::{Action, Group};
use std::collections::{BTreeMap, BTreeSet};
use wire::{Body, Packet};

pub const TIMER: &str = "thread-role-clock:";
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Local {
    authority: String,
    epoch: String,
    invited: BTreeSet<String>,
    ready: BTreeSet<String>,
    #[serde(default)]
    deadlines: BTreeMap<String, f64>,
    #[serde(default)]
    unavailable: BTreeSet<String>,
    #[serde(default)]
    waiting_for_jobs: bool,
    goal: String,
    #[serde(default)]
    receipts: BTreeMap<String, bool>,
    pub group: Option<Group>,
    pending: BTreeMap<String, Packet>,
    timer: Option<String>,
}
impl Local {
    fn load(u: &mut dyn Unit, thread: &str) -> Result<Self> {
        let view = u.thread(thread)?.context("unknown coordination thread")?;
        let context: Value = serde_json::from_str(&view.context_json)?;
        if context["role_state"].is_null() {
            return Ok(Self::default());
        }
        serde_json::from_value(context["role_state"][0].clone())
            .context("invalid stored thread group")
    }
    fn save(&self, u: &mut dyn Unit, thread: &str) -> Result<()> {
        // Arrays replace atomically under SQLite json_patch, including removed keys.
        u.patch_context(thread, &json!({"role_state":[self]}).to_string())
    }
    fn send(&mut self, c: &mut ContextTx, to: &str, body: Body) -> Result<()> {
        let p = Packet {
            epoch: self.epoch.clone(),
            thread: c.thread.into(),
            id: uuid::Uuid::new_v4().to_string(),
            to: to.into(),
            body,
        };
        wire::queue(c, &p)?;
        self.pending.insert(p.id.clone(), p);
        Ok(())
    }
    fn clock(&mut self, c: &mut ContextTx) -> Result<()> {
        if self.timer.is_none()
            && (!self.pending.is_empty()
                || !self.deadlines.is_empty()
                || self.waiting_for_jobs
                || (self.authority == c.config.owner.slack_user
                    && self.group.is_none()
                    && !self.ready.is_empty())
                || self.group.as_ref().is_some_and(|g| !g.closed))
        {
            let id = format!("{TIMER}{}", uuid::Uuid::new_v4());
            c.u.open_asks(
                c.thread,
                &[NewAsk {
                    id: id.clone(),
                    source: "{}".into(),
                    summary: "Internal role clock".into(),
                    due: self.deadlines.values().copied().fold(
                        c.now + f64::from(c.config.state.project_review_interval_seconds),
                        f64::min,
                    ),
                }],
                c.now,
            )?;
            self.timer = Some(id);
        }
        self.save(c.u, c.thread)
    }
    fn refresh_roster(&mut self, c: &mut ContextTx) -> Result<()> {
        if let Some(mut g) = self.group.clone().filter(|g| !g.closed) {
            g.version += 1;
            self.update(c, g)?;
        }
        Ok(())
    }
    fn update(&mut self, c: &mut ContextTx, mut g: Group) -> Result<()> {
        let user = &c.config.owner.slack_user;
        if self.group.as_ref().is_some_and(|old| {
            old.members.contains_key(user)
                && (old.members.get(user) != g.members.get(user) || (!old.closed && g.closed))
        }) {
            // The supervisor consumes these durable stop requests before the next
            // actor sweep. A role change also fences late results from these jobs.
            c.u.queue_worker_stops(&[c.thread.to_owned()], c.now, false)?;
        }
        if self.authority == *user {
            if g.closed {
                self.deadlines.clear();
                self.pending.retain(|_, p| !matches!(p.body, Body::Hello));
            }
            g.role_unavailable.clone_from(&self.unavailable);
        } else {
            self.unavailable.clone_from(&g.role_unavailable);
        }
        let after = g.actions_for(user);
        if !self
            .pending
            .values()
            .any(|p| matches!(p.body, Body::Request { .. }))
            && !after.is_empty()
            && (g.manager == *user
                || self.group.as_ref().is_none_or(|old| {
                    old.actions_for(user) != after || old.members.get(user) != g.members.get(user)
                }))
        {
            let timeout = self
                .group
                .as_ref()
                .is_some_and(|old| !g.role_unavailable.is_subset(&old.role_unavailable));
            wake(c, &g, timeout)?;
        }
        if self.authority == *user {
            for peer in &self.ready.clone() {
                // The newer complete snapshot supersedes every earlier copy to this recipient.
                self.pending
                    .retain(|_, p| !(p.to == *peer && matches!(p.body, Body::Snapshot { .. })));
                self.send(
                    c,
                    peer,
                    Body::Snapshot {
                        group: g.clone(),
                        ready: self.ready.clone(),
                    },
                )?;
            }
        }
        self.group = Some(g);
        Ok(())
    }
}
pub(crate) struct ContextTx<'a> {
    pub u: &'a mut dyn Unit,
    pub config: &'a Config,
    pub thread: &'a str,
    pub now: f64,
}
fn wake(c: &mut ContextTx, g: &Group, from_clock: bool) -> Result<()> {
    let member = &c.config.owner.slack_user;
    let payload = json!({
        "role_version":g.version, "role_clock":from_clock,
        "appointment":g.members.get(member), "actions":g.actions_for(member),
        "reason":"Process ready thread assignments"
    });
    c.u.queue_handoffs(
        &[QueuedHandoff {
            target: c.thread.into(),
            from: c.thread.into(),
            payload: payload.to_string(),
            dedup_key: format!("role-wake:{}:{}:{}", c.thread, g.version, c.now.to_bits()),
            queued: "{}".into(),
            skipped: "{}".into(),
        }],
        c.now,
    )
}
fn activate(c: &mut ContextTx, l: &mut Local) -> Result<()> {
    if l.ready.is_empty() || l.group.is_some() {
        return Ok(());
    }
    if c.u.jobs_running(c.thread)? {
        return Ok(());
    }
    let mut g = Group::new(&l.authority, l.goal.clone());
    // Preserve old project records and dependencies for auditing and import
    // unfinished assignments before consuming their review timers.
    let view = c.u.thread(c.thread)?.context("missing thread")?;
    let ctx: Value = serde_json::from_str(&view.context_json)?;
    let Some(timers) = migrate(&ctx, &l.ready, &mut g)? else {
        return Ok(());
    };
    if serde_json::to_vec(&g)?.len() >= 18000 {
        return Ok(());
    }
    for timer in timers {
        answer(c, &timer)?;
    }
    l.update(c, g)
}
fn migrate(ctx: &Value, peers: &BTreeSet<String>, g: &mut Group) -> Result<Option<Vec<String>>> {
    let mut timers = Vec::new();
    for (id, p) in ctx["projects"].as_object().into_iter().flatten() {
        if p["status"] == "paused" {
            return Ok(None);
        }
        if p["status"] != "active" {
            continue;
        }
        let Some(assignments) = p["assignments"].as_object() else {
            return Ok(None);
        };
        let Ok(graph) = super::projects::graph::Graph::build(assignments) else {
            return Ok(None);
        };
        g.project_criteria.insert(
            id.clone(),
            format!(
                "{}\n{}",
                p["goal"].as_str().unwrap_or(""),
                p["criteria"].as_str().unwrap_or("")
            ),
        );
        // Namespace assignment IDs because multiple legacy projects can share a thread.
        for (key, a) in assignments {
            let task = format!("{id}/{key}");
            let worker = a["owner"]
                .as_str()
                .unwrap_or("")
                .trim_start_matches("<@")
                .trim_end_matches('>');
            let done = graph.verified.contains(key.as_str());
            if !done && worker != g.manager {
                if !peers.contains(worker) {
                    return Ok(None);
                }
                g.members.entry(worker.into()).or_insert(state::Member {
                    role: fridica_agent::Role::Worker,
                    generation: g.version,
                });
            }
            g.tasks.insert(
                task,
                state::Assignment {
                    worker: worker.into(),
                    reviewer: None,
                    brief: format!(
                        "{} — {}",
                        p["goal"].as_str().unwrap_or(""),
                        a["next_action"].as_str().unwrap_or("")
                    ),
                    dependencies: a["dependencies"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(|key| format!("{id}/{key}"))
                        .collect(),
                    stage: if done {
                        state::Stage::Accepted
                    } else {
                        // Legacy projects did not encode independent review as a
                        // typed appointment. The manager confirms it before work resumes.
                        state::Stage::Planning
                    },
                    revision: String::new(),
                    author: String::new(),
                    evidence: a["evidence"].as_str().unwrap_or("").into(),
                    findings: String::new(),
                    backups: a["backups"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                },
            );
        }
        if let Some(id) = p["timer"].as_str() {
            timers.push(id.to_owned());
        }
    }
    Ok(Some(timers))
}
fn answer(c: &mut ContextTx, id: &str) -> Result<()> {
    c.u.change_obligations(
        c.thread,
        &[ObligationChange {
            id: id.into(),
            state: "answered".into(),
            details: "{}".into(),
            due: None,
        }],
        c.now,
    )?;
    Ok(())
}
/// Called only on an authenticated owner instruction on the starter's daemon.
pub(crate) fn start(c: &mut ContextTx, text: &str) -> Result<()> {
    let thread = c
        .thread
        .parse::<crate::core::ids::ThreadId>()
        .map_err(anyhow::Error::msg)?;
    ensure!(
        thread.workspace.0 == c.config.slack.workspace
            && c.config.slack.channels.contains(&thread.channel.0)
            && c.config.slack.may_delegate(&thread.channel.0),
        "thread outside delegation scope"
    );
    let (roster, goal) = text
        .split_once(" -- ")
        .context("use group start @peer ... -- goal")?;
    let invited = enrollment::command_peers(c.config, roster)?;
    ensure!(
        !goal.trim().is_empty() && goal.len() <= 1500,
        "invalid group goal"
    );
    enrollment::invite(c, invited, goal.into())
}
pub(crate) fn tick(c: &mut ContextTx, id: &str) -> Result<()> {
    let mut l = Local::load(c.u, c.thread)?;
    if l.timer.as_deref() != Some(id) {
        return Ok(());
    }
    answer(c, id)?;
    l.timer = None;
    if l.authority == c.config.owner.slack_user && !l.invited.is_empty() && l.group.is_none() {
        activate(c, &mut l)?;
    }
    // Retry a lost Hello once at the deadline. A late Ready still counts.
    for p in l.pending.values() {
        if !matches!(p.body, Body::Hello) || l.deadlines.get(&p.to).is_none_or(|due| *due <= c.now)
        {
            wire::queue(c, p)?;
        }
    }
    if l.waiting_for_jobs && !c.u.jobs_running(c.thread)? {
        l.waiting_for_jobs = false;
        l.send(c, &l.authority.clone(), Body::Ready)?;
    }
    if l.authority == c.config.owner.slack_user && l.group.as_ref().is_none_or(|g| !g.closed) {
        let mut expired = false;
        for peer in &l.invited {
            if !l.ready.contains(peer)
                && !l.unavailable.contains(peer)
                && l.deadlines.get(peer).is_none_or(|due| *due <= c.now)
            {
                l.deadlines.remove(peer);
                l.unavailable.insert(peer.clone());
                expired = true;
            }
        }
        l.pending
            .retain(|_, p| !(matches!(p.body, Body::Hello) && l.unavailable.contains(&p.to)));
        if expired {
            l.refresh_roster(c)?;
        }
    }
    if let Some(g) = &l.group {
        if !g.actions_for(&c.config.owner.slack_user).is_empty()
            && !l
                .pending
                .values()
                .any(|p| matches!(p.body, Body::Request { .. }))
            && !c.u.jobs_running(c.thread)?
        {
            wake(c, g, true)?;
        }
    }
    l.clock(c)
}

pub(crate) fn attach(u: &mut dyn Unit, r: &mut ParentRequest, user: &str) -> Result<()> {
    if let Some(ctx) = r.session["context"].as_object_mut() {
        ctx.remove("retired_role_epochs");
        ctx.remove("role_mention_from");
    }
    let Some(state) = r.session["context"]
        .as_object_mut()
        .and_then(|o| o.remove("role_state"))
    else {
        return Ok(());
    };
    let jobs = r.session["context"]
        .as_object_mut()
        .and_then(|ctx| ctx.remove("role_jobs"))
        .unwrap_or_default();
    let l: Local = serde_json::from_value(state[0].clone())?;
    r.obligations
        .retain(|o| !o["id"].as_str().is_some_and(|id| id.starts_with(TIMER)));
    r.session["group_unavailable"] = json!(l.unavailable);
    if let Some(g) = l.group {
        if let Some(results) = r.trigger["results"].as_array_mut() {
            let mut retired = Vec::new();
            results.retain(|row| {
                let stored = &jobs[row["id"].as_str().unwrap_or("")];
                let current = stored.is_null()
                    || g.members.get(user).is_some_and(|m| {
                        stored["generation"] == m.generation && stored["role"] == json!(m.role)
                    });
                if !current && !matches!(row["job_status"].as_str(), Some("queued" | "running")) {
                    retired.push(row["id"].as_str().map(str::to_owned));
                }
                current
            });
            // An appointment generation never becomes current again. Retire its
            // finished rows in the same snapshot used for the later result fence.
            if !retired.is_empty() {
                u.mark_reported(
                    r.session["id"].as_str().context("missing thread")?,
                    &retired,
                )?;
            }
        }
        if let Some(trigger) = r.trigger.as_object_mut() {
            trigger.remove("project_id");
        }
        r.session["group_pending"] = json!(l
            .pending
            .values()
            .any(|p| matches!(p.body, Body::Request { .. })));
        r.session["group_authority"] = json!(l.authority);
        r.session["group_epoch"] = json!(l.epoch);
        r.session["group"] = json!(g);
        r.session["group_actions"] = json!(g.actions_for(user));
        r.session["group_ready"] = json!(l.ready);
        r.session["group_role"] = json!(g.members.get(user));
        // The legacy manage_project schema is disabled for adopted threads.
        r.session["project_manager"] = Value::Null;
    }
    Ok(())
}
pub(crate) fn verify(
    g: &Group,
    sender: &str,
    owner_override: bool,
    ready: &BTreeSet<String>,
    action: &Action,
) -> Result<Group> {
    if let Action::Appoint { member, .. } = action {
        ensure!(
            g.members.contains_key(member) || ready.contains(member),
            "peer has not advertised support"
        );
    }
    let mut next = g.clone();
    next.apply(sender, owner_override, action.clone())?;
    ensure!(
        serde_json::to_vec(&next)?.len() < 18000,
        "group snapshot exceeds transport limit"
    );
    Ok(next)
}
pub(crate) fn propose(c: &mut ContextTx, r: &ParentRequest, a: Action) -> Result<()> {
    let mut l = Local::load(c.u, c.thread)?;
    let g = l.group.as_ref().context("group unavailable")?;
    ensure!(
        json!(g.version) == r.session["group"]["version"],
        "stale appointment"
    );
    let sender = c.config.owner.slack_user.clone();
    let owner_override = sender == l.authority && r.trigger["kind"] == "owner_instruction";
    let next = verify(g, &sender, owner_override, &l.ready, &a)?;
    if sender == l.authority {
        l.update(c, next)?
    } else {
        ensure!(
            !l.pending
                .values()
                .any(|p| matches!(p.body, Body::Request { .. })),
            "a transition is pending"
        );
        let authority = l.authority.clone();
        l.send(
            c,
            &authority,
            Body::Request {
                version: g.version,
                action: a,
            },
        )?;
    }
    l.clock(c)
}

pub(crate) fn schema(schema: &mut Value) {
    let s = json!({"type":"string"});
    let nullable = json!({"type":["string","null"]});
    let mut choices = vec![json!({"type":"null"})];
    for (op, mut fields) in [
        (
            "appoint",
            json!({"member":s,"role":{"type":"string","enum":["manager","worker","reviewer"]}}),
        ),
        (
            "assign",
            json!({"id":s,"worker":s,"reviewer":nullable,"brief":s,"dependencies":{"type":"array","items":s}}),
        ),
        ("reassign", json!({"id":s,"worker":s,"reviewer":nullable})),
        ("submit", json!({"id":s,"revision":s,"evidence":s})),
        (
            "review",
            json!({"id":s,"revision":s,"accept":{"type":"boolean"},"findings":s}),
        ),
        ("close", json!({"evidence":s})),
    ] {
        fields["op"] = json!({"type":"string","enum":[op]});
        let required: Vec<_> = fields.as_object().unwrap().keys().collect();
        choices.push(json!({"type":"object","properties":fields,"required":required,"additionalProperties":false}));
    }
    schema["properties"]["group_action"] = json!({"anyOf":choices});
    schema["required"]
        .as_array_mut()
        .unwrap()
        .push(json!("group_action"));
}
pub(crate) fn validate_action(
    raw: &Value,
    r: &ParentRequest,
    owner: &str,
) -> Result<Option<Action>> {
    let Some(a) = raw.get("group_action").filter(|a| !a.is_null()) else {
        return Ok(None);
    };
    ensure!(
        r.session["driver"] != "external",
        "externally driven thread"
    );
    let g: Group = serde_json::from_value(r.session["group"].clone())?;
    let ready = serde_json::from_value(r.session["group_ready"].clone())?;
    ensure!(
        r.session["group_pending"] != true,
        "awaiting the authority receipt"
    );
    let action: Action = serde_json::from_value(a.clone())?;
    verify(
        &g,
        owner,
        r.session["group_authority"] == owner && r.trigger["kind"] == "owner_instruction",
        &ready,
        &action,
    )?;
    Ok(Some(action))
}
pub(crate) fn current(u: &mut dyn Unit, r: &ParentRequest) -> Result<bool> {
    let l = Local::load(u, r.session["id"].as_str().context("missing thread")?)?;
    Ok(l.group.as_ref().map(|g| g.version) == r.session["group"]["version"].as_u64())
}

pub(crate) fn forget(u: &mut dyn Unit, thread: &str) -> Result<()> {
    let local = Local::load(u, thread)?;
    let mut patch =
        json!({"projects":null,"role_state":null,"role_jobs":null,"role_mention_from":null});
    if !local.epoch.is_empty() {
        patch["retired_role_epochs"][local.epoch] = json!(true);
    }
    u.patch_context(thread, &patch.to_string())
}

/// Upgrade a legacy manager thread only when every open assignee can be invited
/// from this account. The original timers run throughout capability discovery.
pub(crate) fn discover(c: &mut ContextTx) -> Result<()> {
    if !Local::load(c.u, c.thread)?.epoch.is_empty() {
        return Ok(());
    }
    let row = c.u.thread(c.thread)?.context("missing thread")?;
    let context: Value = serde_json::from_str(&row.context_json)?;
    let mut peers = BTreeSet::new();
    let mut goals = Vec::new();
    for project in context["projects"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(_, p)| p)
        .filter(|p| p["status"] == "active")
    {
        let Some(assignments) = project["assignments"].as_object() else {
            return Ok(());
        };
        let Ok(graph) = super::projects::graph::Graph::build(assignments) else {
            return Ok(());
        };
        goals.push(project["goal"].as_str().unwrap_or(""));
        for (id, a) in assignments {
            if graph.verified.contains(id.as_str()) {
                continue;
            }
            let member = a["owner"]
                .as_str()
                .unwrap_or("")
                .trim_start_matches("<@")
                .trim_end_matches('>');
            if member == c.config.owner.slack_user {
                continue;
            }
            if !c
                .config
                .slack
                .configured_role_peers()
                .iter()
                .any(|p| p == member)
            {
                return Ok(());
            }
            peers.insert(member);
        }
    }
    if !peers.is_empty() && peers.len() <= 12 {
        let goal = goals.join("\n");
        if !goal.is_empty() && goal.len() <= 1500 {
            enrollment::invite(c, peers.into_iter().map(str::to_owned).collect(), goal)?;
        }
    }
    Ok(())
}
