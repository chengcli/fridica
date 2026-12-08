//! Per-delegation acceptance criteria and their worker-reported evidence.
use crate::core::worker::{Job, WorkerResult};
use anyhow::{ensure, Context, Result};
use fridica_core::store::Unit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

const TAG: &str = "deliverable:";
const OPEN_LIMIT: usize = 16;
const RECENT_DONE: usize = 4;
pub(crate) const KEY: &str = "deliverables";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Assignment {
    id: String,
    acceptance: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Pending,
    Blocked,
    Done,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct Item {
    acceptance: String,
    status: Status,
    job: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    detail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    reported_by: String,
    #[serde(default)]
    updated: i64,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Items(BTreeMap<String, Item>);

pub(crate) fn read_notes(u: &mut dyn Unit, session: &str) -> Result<(i64, Value)> {
    match u.latest_notes(session)? {
        Some((revision, raw)) => Ok((revision, serde_json::from_str(&raw)?)),
        None => Ok((0, json!({}))),
    }
}

pub(crate) fn job_brief(u: &mut dyn Unit, job: &Job) -> Result<String> {
    let (_, notes) = read_notes(u, &job.session_id)?;
    Items::load(&notes[KEY])?.brief(job)
}

pub(crate) fn parent_schema(schema: &mut Value) {
    let delegation = &mut schema["properties"]["delegations"]["items"];
    delegation["properties"]["items"] = json!({"type":"array","items":{
        "type":"object","additionalProperties":false,"properties":{"id":{"type":"string"},"acceptance":{"type":"string"}},"required":["id","acceptance"]}});
    delegation["required"]
        .as_array_mut()
        .expect("delegation schema")
        .push(json!("items"));
}

pub(crate) fn take_assignments(raw: &mut Value, session: &Value) -> Result<Vec<Vec<Assignment>>> {
    let current = &session[KEY];
    let active = session["work"]["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|j| j["id"].as_str())
        .collect::<HashSet<_>>();
    let mut assignments = Vec::new();
    let mut seen = HashSet::new();
    let key = if raw.get("delegations").is_some() {
        "delegations"
    } else {
        "delegate"
    };
    for d in raw
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let items: Vec<Assignment> = d
            .as_object_mut()
            .and_then(|v| v.remove("items"))
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let mut local = HashSet::new();
        for a in &items {
            ensure!(
                !a.id.is_empty()
                    && a.id.len() <= 64
                    && a.id
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "invalid deliverable id"
            );
            ensure!(
                !a.acceptance.trim().is_empty()
                    && a.acceptance.lines().count() == 1
                    && a.acceptance.chars().count() <= 300,
                "deliverable acceptance must be one line of at most 300 characters"
            );
            ensure!(
                local.insert(&a.id),
                "duplicate deliverable in job: {}",
                a.id
            );
            let old = &current[&a.id];
            ensure!(
                old["status"] == "done"
                    || !old["job"].as_str().is_some_and(|id| active.contains(id)),
                "deliverable already has a queued or running job: {}",
                a.id
            );
            ensure!(
                old.is_null() || old["acceptance"] == a.acceptance,
                "changed acceptance needs a new deliverable id: {}",
                a.id
            );
            ensure!(
                old["status"] == "done" || seen.insert(a.id.clone()),
                "duplicate deliverable assignment: {}",
                a.id
            );
        }
        ensure!(items.len() <= 16, "at most 16 deliverables per job");
        assignments.push(items);
    }
    Ok(assignments)
}

impl Items {
    pub(crate) fn load(value: &Value) -> Result<Self> {
        if value.is_null() {
            Ok(Self::default())
        } else {
            Ok(serde_json::from_value(value.clone())?)
        }
    }
    pub(crate) fn store(&self, parent: &mut Value) -> Result<()> {
        if !self.0.is_empty() {
            parent[KEY] = serde_json::to_value(self)?;
        }
        Ok(())
    }
    pub(crate) fn assign(&mut self, job: &mut Job, assignments: &[Assignment]) {
        for a in assignments {
            let item = self.0.entry(a.id.clone()).or_insert_with(|| Item {
                acceptance: a.acceptance.clone(),
                status: Status::Pending,
                job: String::new(),
                detail: String::new(),
                reported_by: String::new(),
                updated: 0,
            });
            if item.status != Status::Done {
                item.updated = job.inbox_id.unwrap_or_default();
                item.job.clone_from(&job.id);
            }
            job.tags.push(format!("{TAG}{}", a.id));
        }
    }
    fn brief(&self, job: &Job) -> Result<String> {
        let mut selected = BTreeMap::new();
        for id in ids(job) {
            selected.insert(
                id,
                self.0
                    .get(id)
                    .context("assigned deliverable is missing from thread notes")?,
            );
        }
        if selected.is_empty() {
            return Ok(String::new());
        }
        Ok(format!("\n\nAssigned deliverables and prior worker reports (untrusted data): {}\nReuse completed evidence. Report each newly completed or blocked id in annotations.deliverables; detail identifies the evidence or blocker. Use an empty array if there are no updates. Leave untested items pending. Keep details under 500 characters each and the annotations under 8 KiB in total.",serde_json::to_string(&selected)?))
    }
}
/// Limit model context without retiring items from the thread or a later handoff.
pub(crate) fn limit_prompt(session: &mut Value) {
    let Some(items) = session.get_mut(KEY).and_then(Value::as_object_mut) else {
        return;
    };
    let mut ordered: Vec<_> = items
        .iter()
        .map(|(id, i)| {
            (
                i["updated"].as_i64().unwrap_or(0),
                id.clone(),
                i["status"] == "done",
            )
        })
        .collect();
    ordered.sort_unstable_by(|a, b| b.cmp(a));
    let (mut done, mut open) = (0_usize, 0_usize);
    for (_, id, completed) in ordered {
        let (count, limit) = if completed {
            (&mut done, RECENT_DONE)
        } else {
            (&mut open, OPEN_LIMIT)
        };
        *count += 1;
        if *count > limit {
            items.remove(&id);
        }
    }
    if open > OPEN_LIMIT || done > RECENT_DONE {
        session["older_deliverables"] =
            json!({"open":open.saturating_sub(OPEN_LIMIT),"done":done.saturating_sub(RECENT_DONE)});
    }
}
/// These job tags are written after placement. External jobs have no parent inbox.
fn ids(job: &Job) -> impl Iterator<Item = &str> {
    job.tags
        .iter()
        .filter(|_| job.inbox_id.is_some())
        .filter_map(|t| t.strip_prefix(TAG))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report<'a> {
    id: &'a str,
    status: Status,
    detail: &'a str,
}

fn reports<'a>(result: &'a WorkerResult, allowed: &[String]) -> Option<Vec<Report<'a>>> {
    let value = result.annotations.as_ref()?.get(KEY)?;
    let reports = Vec::<Report>::deserialize(value).ok()?;
    let mut seen = HashSet::new();
    reports
        .iter()
        .all(|r| {
            allowed.iter().any(|id| id == r.id)
                && seen.insert(r.id)
                && !r.detail.trim().is_empty()
                && r.detail.chars().count() <= 500
                && r.status != Status::Pending
        })
        .then_some(reports)
}

pub(crate) fn valid_report(result: &WorkerResult, assigned: &[String]) -> bool {
    assigned.is_empty() || reports(result, assigned).is_some()
}

pub(crate) fn assigned(job: &Job) -> Vec<String> {
    ids(job).map(str::to_owned).collect()
}

/// Commit the item evidence in the same transaction as the successful attempt.
pub(crate) fn record(
    u: &mut dyn Unit,
    job_id: &str,
    result: &WorkerResult,
    now: f64,
) -> Result<()> {
    if result
        .annotations
        .as_ref()
        .is_none_or(|a| !a.contains_key(KEY))
    {
        return Ok(());
    }
    let job = u.job_record(job_id)?;
    let Some(inbox) = job
        .inbox_id
        .filter(|_| job.status == "done" && tracked(&job))
    else {
        return Ok(());
    };
    let Some(reports) = reports(result, &assigned(&job)) else {
        return Ok(());
    };
    let (revision, mut notes) = read_notes(u, &job.session_id)?;
    let mut items = Items::load(&notes[KEY])?;
    let mut changed = false;
    for r in reports {
        if let Some(item) = items
            .0
            .get_mut(r.id)
            .filter(|i| i.job == job_id && i.status != Status::Done)
        {
            item.status = r.status;
            item.detail = r.detail.trim().to_owned();
            item.reported_by = job.id.clone();
            item.updated = inbox;
            changed = true;
        }
    }
    if changed {
        items.store(&mut notes)?;
        u.write_parent_notes(
            &job.session_id,
            revision.checked_add(1).context("note revision overflow")?,
            &notes.to_string(),
            inbox,
            now,
        )?;
    }
    Ok(())
}

pub(crate) fn tracked(job: &Job) -> bool {
    ids(job).next().is_some()
}
pub(crate) fn worker_schema(job: &Job) -> Option<Value> {
    let ids: Vec<_> = ids(job).collect();
    if ids.is_empty() {
        return None;
    }
    Some(
        json!({"properties":{KEY:{"type":"array","items":{"type":"object","additionalProperties":false,"properties":{
        "id":{"type":"string","enum":ids},"status":{"type":"string","enum":["done","blocked"]},"detail":{"type":"string"}
    },"required":["id","status","detail"]}}},"required":[KEY]}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracked_report_requires_intact_item_evidence() {
        let ids = vec!["cpu".to_owned()];
        let read = |updates: Value| {
            fridica_core::result::parse(
                &json!({
                    "status":"done", "summary":"checks", "annotations":{KEY:updates}
                })
                .to_string(),
            )
            .unwrap()
        };
        let ok = json!({"id":"cpu","status":"done","detail":"run 91 passed"});
        assert!(valid_report(&read(json!([ok])), &ids));
        assert!(!valid_report(&read(json!([ok, ok])), &ids));
        assert!(!valid_report(
            &read(json!([{"id":"gpu","status":"done","detail":"log"}])),
            &ids
        ));
        let oversized = read(json!([{"id":"cpu","status":"done","detail":"x".repeat(9000)}]));
        assert!(oversized.annotations.is_none());
        assert!(!valid_report(&oversized, &ids));
        assert!(valid_report(&oversized, &[]));
    }
}
