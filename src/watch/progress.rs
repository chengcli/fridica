//! Board conditions worth checking even when nothing has exceeded its idle
//! allowance. These are candidates for a live read, never proof of acceptance.
use super::{ruling, Issue, NewAsk, Target};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const DUE_WINDOW: f64 = 48. * 3600.;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Signal {
    NoActiveTasks,
    UnassignedWork { key: String },
    NoActiveChild { key: String },
    ChildrenDone { key: String, children: Vec<String> },
    Unblocked { key: String, blockers: Vec<String> },
    DueSoon { key: String, due: String },
    SprintDone,
}

/// Positive evidence that inactivity is expected. Only the ruling workflow
/// handles decisions that it actually inspected on this poll.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Wait {
    Status,
    FutureStart,
    OpenBlocker,
    Ruling,
}

fn waiting_status(issue: &Issue) -> bool {
    ["In Review", "Blocked", "On Hold"]
        .iter()
        .any(|status| status.eq_ignore_ascii_case(issue.status.trim()))
}

pub fn scan(issues: &[Issue], rulings: &[ruling::Decision], now: f64) -> Vec<Signal> {
    assess(issues, rulings, now).0
}

pub(super) fn assess(
    issues: &[Issue],
    rulings: &[ruling::Decision],
    now: f64,
) -> (Vec<Signal>, BTreeMap<String, Wait>) {
    let by_key: BTreeMap<_, _> = issues.iter().map(|i| (i.key.as_str(), i)).collect();
    let mut children = BTreeMap::<&str, Vec<&Issue>>::new();
    let mut blockers = BTreeMap::<&str, BTreeSet<&str>>::new();
    for issue in by_key.values() {
        if let Some(parent) = &issue.parent {
            children.entry(parent).or_default().push(issue);
        }
        for key in &issue.blocked_by {
            blockers.entry(&issue.key).or_default().insert(key);
        }
        for key in &issue.blocks {
            blockers.entry(key).or_default().insert(&issue.key);
        }
    }
    let mut signals = vec![];
    let mut waiting = BTreeMap::new();
    let is_ruling = |issue: &Issue| issue.ruling || rulings.iter().any(|r| r.key == issue.key);
    let implementing =
        |issue: &Issue| issue.watched() && !is_ruling(issue) && !waiting_status(issue);
    let mut implementation = false;
    let mut active = false;
    for (&key, issue) in &by_key {
        if issue.watched() {
            let reason = if rulings.iter().any(|r| r.key == key) {
                Some(Wait::Ruling)
            } else if waiting_status(issue) {
                Some(Wait::Status)
            } else if issue.started.is_some_and(|start| start > now) {
                Some(Wait::FutureStart)
            } else if blockers.get(key).is_some_and(|deps| {
                deps.iter()
                    .any(|&k| k != key && by_key.get(k).is_some_and(|i| i.open()))
            }) {
                Some(Wait::OpenBlocker)
            } else {
                None
            };
            if let Some(reason) = reason {
                waiting.insert(key.to_owned(), reason);
            }
        }
        if !issue.open() || is_ruling(issue) {
            continue;
        }
        implementation = true;
        active |= implementing(issue);
        if issue.watched()
            && issue
                .assignee
                .as_deref()
                .is_none_or(|a| a.trim().is_empty())
        {
            signals.push(Signal::UnassignedWork { key: key.into() });
        }
        if issue.umbrella() {
            let tasks = children.get(key).map_or(&[][..], Vec::as_slice);
            if !tasks.is_empty() && tasks.iter().all(|t| !t.open()) {
                signals.push(Signal::ChildrenDone {
                    key: key.into(),
                    children: tasks.iter().map(|t| t.key.clone()).collect(),
                });
            } else if !tasks.iter().any(|t| implementing(t)) {
                signals.push(Signal::NoActiveChild { key: key.into() });
            }
        }
        // An absent blocker may belong to another sprint. Never count
        // missing status, a reversed link or an empty set as all done.
        if let Some(deps) = blockers.get(key) {
            if deps
                .iter()
                .all(|k| by_key.get(k).is_some_and(|i| !i.open()))
            {
                signals.push(Signal::Unblocked {
                    key: key.into(),
                    blockers: deps.iter().map(|k| k.to_string()).collect(),
                });
            }
        }
        if issue.category == "To Do" {
            if let Some((date, _)) = issue.due.as_ref().filter(|(_, t)| *t <= now + DUE_WINDOW) {
                signals.push(Signal::DueSoon {
                    key: key.into(),
                    due: date.clone(),
                });
            }
        }
    }
    if implementation && !active {
        signals.push(Signal::NoActiveTasks);
    }
    if !issues.is_empty() && issues.iter().all(|i| !i.open()) {
        signals.push(Signal::SprintDone);
    }
    (signals, waiting)
}

/// Persist the active set, so an unchanged condition survives restarts
/// quietly but can fire again once it clears and recurs.
pub fn ask(
    session: &str,
    target: &Target,
    state: &Value,
    signals: &[Signal],
    now: f64,
) -> Option<NewAsk> {
    let previous = state["progress"]
        .as_array()
        .filter(|_| state["sprint"] == target.url.as_str());
    let new: Vec<_> = signals
        .iter()
        .map(|s| json!(s))
        .filter(|s| !previous.is_some_and(|old| old.contains(s)))
        .collect();
    if new.is_empty() {
        return None;
    }
    Some(NewAsk {
        id: format!("progress:{session}:{}", (now * 1000.) as i64),
        summary: format!("Jira sprint {} has {} new conditions to verify. Check dependencies, deadlines and remaining work.", target.sprint, new.len()),
        source: json!({"kind":"jira_progress","sprint":target.url,"signals":new}).to_string(),
        due: now,
    })
}
