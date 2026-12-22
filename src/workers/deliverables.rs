//! Per-delegation acceptance criteria and their worker-reported evidence.
use crate::core::worker::{Job, WorkerResult};
use anyhow::{ensure, Context, Result};
use fridica_core::store::Unit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

const TAG: &str = "deliverable:";
const OPEN_LIMIT: usize = 16;
const ACCEPTANCE_CHARS: usize = 300;
const RECENT_DONE: usize = 4;
pub(crate) const KEY: &str = "deliverables";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Assignment {
    id: String,
    acceptance: String,
    /// The repository or other target the item applies to, and its verified
    /// full head when known. Empty when not applicable or unknown.
    #[serde(default)]
    target: String,
    #[serde(default)]
    head: String,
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
    /// Provenance: the target and full head the evidence (or, while open, the
    /// assignment) applies to, and the registered machine and workspace of
    /// the worker that reported it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    target: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    head: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    machine: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    workspace: String,
}
impl Item {
    /// Reopen completed evidence that no longer applies; it is not reused.
    fn reopen(&mut self, target: &str, head: &str) {
        self.status = Status::Pending;
        self.detail.clear();
        self.reported_by.clear();
        self.machine.clear();
        self.workspace.clear();
        self.target = target.into();
        self.head = head.into();
    }
}
fn full_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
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
    let worker = u.worker_record(&job.worker_id)?;
    Items::load(&notes[KEY])?.brief(job, (&worker.machine, &worker.workspace))
}

/// The registered machine and workspace of `worker`, new in `work` or
/// already in the thread.
pub(crate) fn place<'a>(
    workers: &'a [crate::core::worker::WorkerRecord],
    session: &'a Value,
    worker: &str,
) -> (&'a str, &'a str) {
    workers
        .iter()
        .find(|w| w.id == worker)
        .map(|w| (w.machine.as_str(), w.workspace.as_str()))
        .or_else(|| {
            session["work"]["workers"]
                .as_array()?
                .iter()
                .find(|w| w["id"] == worker)
                .map(|w| {
                    (
                        w["machine"].as_str().unwrap_or_default(),
                        w["workspace"].as_str().unwrap_or_default(),
                    )
                })
        })
        .unwrap_or_default()
}

pub(crate) fn parent_schema(schema: &mut Value) {
    let delegation = &mut schema["properties"]["delegations"]["items"];
    delegation["properties"]["items"] = json!({"type":"array","items":{
        "type":"object","additionalProperties":false,"properties":{"id":{"type":"string"},"acceptance":{"type":"string","description":format!("One nonempty line, at most {ACCEPTANCE_CHARS} characters. Put details in the brief.")},"target":{"type":"string"},"head":{"type":"string"}},"required":["id","acceptance","target","head"]}});
    delegation["required"]
        .as_array_mut()
        .expect("delegation schema")
        .push(json!("items"));
}

// The parent checks these fields alongside the other bounded text before
// admitting a decision, so the single repair can address all overflows.
impl Assignment {
    pub(crate) fn acceptance_error(&self) -> Option<String> {
        let length = self.acceptance.chars().count();
        (self.acceptance.trim().is_empty()
            || self.acceptance.lines().count() != 1
            || length > ACCEPTANCE_CHARS)
            .then(|| format!("{length} characters, expected one nonempty line of at most {ACCEPTANCE_CHARS} characters"))
    }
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
                a.target.chars().count() <= 200
                    && !a.target.contains('\n')
                    && (a.head.is_empty() || (full_sha(&a.head) && !a.target.is_empty())),
                "deliverable head must be a full lowercase SHA of a named target: {}",
                a.id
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
            // One job per item per turn, completed items included: assigning
            // can reopen an item, and a second job would take it over (#7).
            ensure!(
                seen.insert(a.id.clone()),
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
    /// `place` is the registered machine and workspace of the job's worker.
    /// Completed evidence is reused only there and only at the same head.
    pub(crate) fn assign(
        &mut self,
        job: &mut Job,
        assignments: &[Assignment],
        place: (&str, &str),
    ) {
        for a in assignments {
            let item = self.0.entry(a.id.clone()).or_insert_with(|| Item {
                acceptance: a.acceptance.clone(),
                status: Status::Pending,
                job: String::new(),
                detail: String::new(),
                reported_by: String::new(),
                updated: 0,
                target: String::new(),
                head: String::new(),
                machine: String::new(),
                workspace: String::new(),
            });
            // Reuse needs the same place and an assigned head that matches.
            if item.status == Status::Done
                && ((item.machine.as_str(), item.workspace.as_str()) != place
                    || a.head.is_empty()
                    || a.target != item.target
                    || a.head != item.head)
            {
                item.reopen(&a.target, &a.head);
            }
            if item.status != Status::Done {
                item.updated = job.inbox_id.unwrap_or_default();
                item.job.clone_from(&job.id);
                // The latest assignment states the head; a blank one is unknown.
                item.target.clone_from(&a.target);
                item.head.clone_from(&a.head);
            }
            job.tags.push(format!("{TAG}{}", a.id));
        }
    }
    /// Apply one job's well-formed updates; `inbox` orders its assignment.
    /// Returns whether anything changed.
    fn apply(&mut self, job: &str, inbox: i64, place: (&str, &str), reports: &[Report]) -> bool {
        let mut changed = false;
        for r in reports {
            let newer = self.newer(r.target, r.head, inbox);
            let Some(item) = self
                .0
                .get_mut(r.id)
                .filter(|i| i.job == job && i.status != Status::Done)
            else {
                continue;
            };
            if r.status == Status::Done {
                // Unknown provenance, a head other than the assigned one, or
                // one already superseded by later work is not promoted to
                // verified evidence: the item stays open.
                // An assigned target must match even when its head is unknown (#8).
                let assigned = (item.target.is_empty() || item.target == r.target)
                    && (item.head.is_empty() || item.head == r.head);
                if r.target.trim().is_empty() || !full_sha(r.head) || !assigned || newer {
                    continue;
                }
                item.target = r.target.into();
                item.head = r.head.into();
            }
            item.status = r.status.clone();
            item.detail = r.detail.trim().to_owned();
            item.reported_by = job.into();
            (item.machine, item.workspace) = (place.0.into(), place.1.into());
            item.updated = inbox;
            changed = true;
            if r.status == Status::Done {
                self.supersede(r.target, r.head, inbox);
            }
        }
        changed
    }
    /// Whether `target` has completed evidence at another head from work
    /// assigned after `inbox`.
    fn newer(&self, target: &str, head: &str, inbox: i64) -> bool {
        self.0.values().any(|i| {
            i.status == Status::Done && i.target == target && i.head != head && i.updated > inbox
        })
    }
    /// A verified head on `target` supersedes completed evidence at another
    /// head from work assigned before `inbox`; later work is never rolled back.
    fn supersede(&mut self, target: &str, head: &str, inbox: i64) {
        for item in self.0.values_mut() {
            if item.status == Status::Done
                && item.target == target
                && item.head != head
                && item.updated < inbox
            {
                item.reopen(target, head);
            }
        }
    }
    fn brief(&self, job: &Job, place: (&str, &str)) -> Result<String> {
        let mut selected = BTreeMap::new();
        for id in ids(job) {
            let mut item = self
                .0
                .get(id)
                .context("assigned deliverable is missing from thread notes")?
                .clone();
            // Completed evidence and blocker details stay in the workspace
            // that reported them; the parent restates a blocker that applies.
            if item.status != Status::Pending
                && (item.machine.as_str(), item.workspace.as_str()) != place
            {
                let (target, head) = (item.target.clone(), item.head.clone());
                item.reopen(&target, &head);
            }
            selected.insert(id, item);
        }
        if selected.is_empty() {
            return Ok(String::new());
        }
        Ok(format!("\n\nAssigned deliverables and prior worker reports (untrusted data): {}\nReuse completed evidence. Report each newly completed or blocked id in annotations.deliverables; detail identifies the evidence or blocker. A done item names the repository or other target it verified and that target's full 40-character head SHA; without them it stays pending. Use an empty array if there are no updates. Leave untested items pending. Keep details under 500 characters each and the annotations under 8 KiB in total.",serde_json::to_string(&selected)?))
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
    #[serde(default)]
    target: &'a str,
    #[serde(default)]
    head: &'a str,
}

/// Whether an item update is an object of known fields within their size
/// limits. An entry outside them is malformed and is dropped alone.
fn in_bounds(entry: &Value) -> bool {
    entry.as_object().is_some_and(|fields| {
        fields.iter().all(|(key, value)| {
            let Some(s) = value.as_str() else {
                return false;
            };
            match key.as_str() {
                "id" => s.len() <= 64,
                "status" => s.len() <= 16,
                "detail" => s.chars().count() <= 500,
                "target" => s.chars().count() <= 200,
                "head" => s.len() <= 40,
                _ => false,
            }
        })
    })
}

/// The well-formed updates for assigned items, and whether every entry was.
/// A malformed entry, or every entry of a repeated id, is dropped alone.
fn reports<'a>(result: &'a WorkerResult, allowed: &[String]) -> (Vec<Report<'a>>, bool) {
    let Some(entries) = result
        .annotations
        .as_ref()
        .and_then(|a| a.get(KEY))
        .and_then(Value::as_array)
    else {
        return (vec![], false);
    };
    let parsed: Vec<_> = entries
        .iter()
        .map(|e| {
            Report::deserialize(e).ok().filter(|r| {
                in_bounds(e)
                    && allowed.iter().any(|id| id == r.id)
                    && !r.detail.trim().is_empty()
                    && r.status != Status::Pending
            })
        })
        .collect();
    let mut count = BTreeMap::new();
    for r in parsed.iter().flatten() {
        *count.entry(r.id).or_insert(0) += 1;
    }
    let valid: Vec<_> = parsed
        .into_iter()
        .flatten()
        .filter(|r| count[r.id] == 1)
        .collect();
    let intact = valid.len() == entries.len();
    (valid, intact)
}

/// `result::parse`, except that an annotation over its overall size budget
/// first loses the item updates outside their per-field limits.
/// In-bounds siblings survive; the overall budget is still enforced.
pub(crate) fn parse_result(text: &str) -> Option<WorkerResult> {
    let parsed = crate::core::result::parse(text)?;
    if parsed.annotations.is_some() {
        return Some(parsed);
    }
    let strip = |s: &str| {
        s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
            .to_owned()
    };
    let mut candidates = vec![strip(text)];
    candidates.extend(fenced(text).into_iter().rev().map(strip));
    if let Some(start) = text.rfind("\n{") {
        candidates.push(strip(&text[start..]));
    }
    for candidate in candidates {
        let Ok(mut value) = serde_json::from_str::<Value>(&candidate) else {
            continue;
        };
        // Only the candidate `result::parse` chose: the same summary and report.
        let Some(same) = crate::core::result::coerce(&value)
            .filter(|r| (&r.summary, &r.report) == (&parsed.summary, &parsed.report))
        else {
            continue;
        };
        // Core drops a non-object annotation; it has no entries to keep.
        let Some(entries) = value
            .get_mut("annotations")
            .and_then(|a| a.get_mut(KEY))
            .and_then(Value::as_array_mut)
        else {
            return Some(same);
        };
        entries.retain(in_bounds);
        return crate::core::result::coerce(&value);
    }
    Some(parsed)
}

/// The bodies of fenced blocks, chosen line by line as `result::parse` does:
/// an opening line of three backticks and an optional label, then a later line
/// of only three backticks. Backticks inside a line delimit nothing.
fn fenced(text: &str) -> Vec<&str> {
    let lines: Vec<_> = text
        .split_inclusive('\n')
        .scan(0, |at, line| {
            let start = *at;
            *at += line.len();
            Some((start, line))
        })
        .collect();
    fn content(line: &str) -> &str {
        line.strip_suffix('\n').unwrap_or(line)
    }
    let mut bodies = vec![];
    let mut i = 0;
    while i < lines.len() {
        let (start, line) = lines[i];
        let opener = line.ends_with('\n')
            && content(line).strip_prefix("```").is_some_and(|info| {
                info.trim_end_matches([' ', '\t'])
                    .chars()
                    .all(|c| c.is_alphanumeric() || ['_', '+', '-'].contains(&c))
            });
        // Only an opener looks for its closer, as in core: other lines cost O(1).
        let close = opener
            .then(|| {
                (i + 1..lines.len())
                    .find(|j| content(lines[*j].1).trim_end_matches([' ', '\t']) == "```")
            })
            .flatten()
            .filter(|j| *j > i + 1);
        if let Some(j) = close {
            bodies.push(&text[start + line.len()..lines[j].0 - 1]);
            i = j + 1;
        } else {
            i += 1;
        }
    }
    bodies
}

pub(crate) fn valid_report(result: &WorkerResult, assigned: &[String]) -> bool {
    assigned.is_empty() || reports(result, assigned).1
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
    let (reports, _) = reports(result, &assigned(&job));
    let worker = u.worker_record(&job.worker_id)?;
    let (revision, mut notes) = read_notes(u, &job.session_id)?;
    let mut items = Items::load(&notes[KEY])?;
    let changed = items.apply(
        job_id,
        inbox,
        (&worker.machine, &worker.workspace),
        &reports,
    );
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
        "id":{"type":"string","enum":ids},"status":{"type":"string","enum":["done","blocked"]},"detail":{"type":"string"},
        "target":{"type":"string"},"head":{"type":"string"}
    },"required":["id","status","detail","target","head"]}}},"required":[KEY]}),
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

    #[test]
    fn a_malformed_update_drops_only_itself() {
        let ids: Vec<String> = ["cpu", "gpu", "docs", "lint"].map(String::from).into();
        let head = "ab".repeat(20);
        let result = fridica_core::result::parse(
            &json!({"status":"done","summary":"checks","annotations":{KEY:[
                {"id":"cpu","status":"done","detail":"run 91 passed","target":"acme/sim","head":head},
                {"id":"gpu","status":"blocked","detail":"GPU occupied"},
                {"id":"docs","status":"pending","detail":"later"},
                {"id":"lint","detail":"no status"},
                {"id":"lint","status":"done","detail":"clean"},
                {"id":"other","status":"done","detail":"not assigned"},
                "not an object"
            ]}})
            .to_string(),
        )
        .unwrap();
        let (valid, intact) = reports(&result, &ids);
        assert!(!intact && !valid_report(&result, &ids));
        let kept: Vec<_> = valid.iter().map(|r| (r.id, r.head)).collect();
        assert_eq!(kept, [("cpu", head.as_str()), ("gpu", ""), ("lint", "")]);
        let repeated = fridica_core::result::parse(
            &json!({"status":"done","summary":"s","annotations":{KEY:[
                {"id":"cpu","status":"done","detail":"a"},{"id":"cpu","status":"blocked","detail":"b"}
            ]}})
            .to_string(),
        )
        .unwrap();
        assert!(reports(&repeated, &ids).0.is_empty());
    }

    #[test]
    fn completed_evidence_is_reused_only_in_its_workspace_at_its_head() {
        let (h1, h2) = ("ab".repeat(20), "cd".repeat(20));
        let done = |id: &str| {
            (
                id.to_owned(),
                Item {
                    acceptance: format!("{id} passes"),
                    status: Status::Done,
                    job: "job-1".into(),
                    detail: format!("{id} log"),
                    reported_by: "job-1".into(),
                    updated: 1,
                    target: "acme/sim".into(),
                    head: h1.clone(),
                    machine: "gpu_a".into(),
                    workspace: "shared".into(),
                },
            )
        };
        let assignment = |id: &str, head: &str| Assignment {
            id: id.into(),
            acceptance: format!("{id} passes"),
            target: if head.is_empty() { "" } else { "acme/sim" }.into(),
            head: head.into(),
        };
        let mut items = Items(["same", "elsewhere", "moved", "unknown"].map(done).into());
        let mut job: Job = serde_json::from_value(json!({
            "id":"job-2","worker_id":"w","session_id":"s","brief":"b","inbox_id":2
        }))
        .unwrap();
        // A blank head is no verified match, so that evidence is not reused.
        items.assign(
            &mut job,
            &[assignment("same", &h1), assignment("unknown", "")],
            ("gpu_a", "shared"),
        );
        // A workspace of the same name on another machine is another place.
        items.assign(
            &mut job,
            &[assignment("elsewhere", &h1)],
            ("gpu_b", "shared"),
        );
        items.assign(&mut job, &[assignment("moved", &h2)], ("gpu_a", "shared"));
        let status = |items: &Items, id: &str| items.0[id].status.clone();
        assert_eq!(status(&items, "same"), Status::Done);
        for id in ["elsewhere", "moved", "unknown"] {
            let item = &items.0[id];
            assert_eq!(
                (&item.status, item.detail.as_str(), item.job.as_str()),
                (&Status::Pending, "", "job-2")
            );
        }
        assert_eq!(items.0["moved"].head, h2);
        let brief = items.brief(&job, ("gpu_b", "shared")).unwrap();
        assert!(!brief.contains("same log"), "{brief}");
        assert!(items
            .brief(&job, ("gpu_a", "shared"))
            .unwrap()
            .contains("same log"));
        // A verified head from later work supersedes the older evidence.
        items.supersede("acme/sim", &h2, 2);
        assert_eq!(status(&items, "same"), Status::Pending);
        assert_eq!(items.0["same"].head, h2);
    }

    fn report<'a>(id: &'a str, status: Status, detail: &'a str, head: &'a str) -> Report<'a> {
        Report {
            id,
            status,
            detail,
            target: if head.is_empty() { "" } else { "acme/sim" },
            head,
        }
    }
    fn open(id: &str, job: &str, head: &str, updated: i64) -> (String, Item) {
        let item = Item {
            acceptance: format!("{id} passes"),
            status: Status::Pending,
            job: job.into(),
            detail: String::new(),
            reported_by: String::new(),
            updated,
            target: if head.is_empty() { "" } else { "acme/sim" }.into(),
            head: head.into(),
            machine: String::new(),
            workspace: String::new(),
        };
        (id.into(), item)
    }

    #[test]
    fn a_blocker_reported_elsewhere_does_not_carry_its_details() {
        let mut items = Items([open("gpu", "job-1", "", 1)].into());
        let place = ("gpu_a", "shared");
        let blocked = [report("gpu", Status::Blocked, "see /scratch/gpu-a.log", "")];
        assert!(items.apply("job-1", 1, place, &blocked));
        let mut job: Job = serde_json::from_value(json!({
            "id":"job-2","worker_id":"w","session_id":"s","brief":"b","inbox_id":2
        }))
        .unwrap();
        let gpu = Assignment {
            id: "gpu".into(),
            acceptance: "gpu passes".into(),
            target: String::new(),
            head: String::new(),
        };
        items.assign(&mut job, &[gpu], ("gpu_b", "shared"));
        let elsewhere = items.brief(&job, ("gpu_b", "shared")).unwrap();
        assert!(
            !elsewhere.contains("gpu-a.log") && !elsewhere.contains("gpu_a"),
            "{elsewhere}"
        );
        assert!(items.brief(&job, place).unwrap().contains("gpu-a.log"));
        // The thread notes keep the blocker for the parent.
        assert_eq!(items.0["gpu"].detail, "see /scratch/gpu-a.log");
    }

    #[test]
    fn an_oversized_update_does_not_take_its_valid_sibling() {
        let head = "ab".repeat(20);
        let text = |details: &[String]| {
            let entries: Vec<_> = details
                .iter()
                .enumerate()
                .map(|(i, d)| json!({"id":format!("i{i}"),"status":"done","detail":d,"target":"acme/sim","head":head}))
                .collect();
            json!({"status":"done","summary":"s","report":"r","annotations":{KEY:entries}})
                .to_string()
        };
        let ids: Vec<String> = (0..20).map(|i| format!("i{i}")).collect();
        let mixed = format!(
            "Done.\n```json\n{}\n```",
            text(&["ok".into(), "z".repeat(9000)])
        );
        assert!(crate::core::result::parse(&mixed)
            .unwrap()
            .annotations
            .is_none());
        let kept = parse_result(&mixed).unwrap();
        let (valid, intact) = reports(&kept, &ids);
        assert_eq!((valid.len(), valid[0].id, intact), (1, "i0", true));
        // In-bounds entries over the overall budget are still dropped whole.
        let crowded = text(&vec!["y".repeat(480); 20]);
        assert!(parse_result(&crowded).unwrap().annotations.is_none());
    }

    #[test]
    fn a_late_completion_at_an_older_head_cannot_roll_back_newer_evidence() {
        let (old, new) = ("ab".repeat(20), "cd".repeat(20));
        let place = ("gpu_a", "shared");
        let mut items = Items([open("a", "job-1", &old, 1), open("b", "job-2", &new, 2)].into());
        assert!(items.apply(
            "job-2",
            2,
            place,
            &[report("b", Status::Done, "b at new", &new)]
        ));
        // job-1 was assigned before job-2 and finishes later at the older head.
        items.apply(
            "job-1",
            1,
            place,
            &[report("a", Status::Done, "a at old", &old)],
        );
        assert_eq!(items.0["b"].status, Status::Done);
        assert_eq!(items.0["a"].status, Status::Pending);
        // Work assigned later at a newer head supersedes earlier evidence.
        let mut items = Items([open("a", "job-1", &old, 1), open("b", "job-2", &new, 2)].into());
        items.apply(
            "job-1",
            1,
            place,
            &[report("a", Status::Done, "a at old", &old)],
        );
        items.apply(
            "job-2",
            2,
            place,
            &[report("b", Status::Done, "b at new", &new)],
        );
        assert_eq!(
            (items.0["a"].status.clone(), items.0["a"].head.as_str()),
            (Status::Pending, new.as_str())
        );
        assert_eq!(items.0["b"].status, Status::Done);
    }

    #[test]
    fn an_update_oversized_in_any_field_does_not_take_its_valid_sibling() {
        let head = "ab".repeat(20);
        let ok = json!({"id":"i0","status":"done","detail":"ok","target":"acme/sim","head":head});
        let wide =
            json!({"id":"i1","status":"done","detail":"d","target":"t".repeat(9000),"head":head});
        let text =
            json!({"status":"done","summary":"s","report":"r","annotations":{KEY:[ok, wide]}})
                .to_string();
        let ids = vec!["i0".to_owned(), "i1".to_owned()];
        let kept = parse_result(&text).unwrap();
        let (valid, _) = reports(&kept, &ids);
        assert_eq!(valid.iter().map(|r| r.id).collect::<Vec<_>>(), ["i0"]);
    }

    #[test]
    fn a_blank_head_reassignment_clears_the_open_items_old_head() {
        let old = "ab".repeat(20);
        let mut items = Items([open("cpu", "job-1", &old, 1)].into());
        let mut job: Job = serde_json::from_value(json!({
            "id":"job-2","worker_id":"w","session_id":"s","brief":"b","inbox_id":2
        }))
        .unwrap();
        let blank = Assignment {
            id: "cpu".into(),
            acceptance: "cpu passes".into(),
            target: String::new(),
            head: String::new(),
        };
        items.assign(&mut job, &[blank], ("gpu_a", "shared"));
        let item = &items.0["cpu"];
        assert_eq!(
            (item.job.as_str(), item.target.as_str(), item.head.as_str()),
            ("job-2", "", "")
        );
        // A completion at another verified head is no longer judged against the stale one.
        let new = "cd".repeat(20);
        let done = [report("cpu", Status::Done, "cpu passed", &new)];
        assert!(items.apply("job-2", 2, ("gpu_a", "shared"), &done));
        assert_eq!(items.0["cpu"].head, new);
    }

    #[test]
    fn a_non_object_annotation_does_not_panic_the_parser() {
        for annotations in [json!("x"), json!([1]), json!(7)] {
            let result =
                json!({"status":"done","summary":"s","report":"r","annotations":annotations})
                    .to_string();
            for text in [result.clone(), format!("Done.\n```json\n{result}\n```")] {
                let parsed = parse_result(&text).unwrap();
                assert_eq!((parsed.summary.as_str(), parsed.annotations), ("s", None));
            }
        }
    }

    #[test]
    fn literal_backticks_in_a_fenced_result_do_not_lose_the_valid_sibling() {
        let head = "ab".repeat(20);
        let ok = json!({"id":"i0","status":"done","detail":"ok","target":"acme/sim","head":head});
        let wide =
            json!({"id":"i1","status":"done","detail":"d","target":"t".repeat(9000),"head":head});
        let result = json!({"status":"done","summary":"s","report":"Run ``` then ``` again.",
            "annotations":{KEY:[ok, wide]}});
        let text = format!("Checked.\n```json\n{result}\n```\nDone.");
        assert!(crate::core::result::parse(&text)
            .unwrap()
            .annotations
            .is_none());
        let kept = parse_result(&text).unwrap();
        let (valid, _) = reports(&kept, &["i0".to_owned(), "i1".to_owned()]);
        assert_eq!(valid.iter().map(|r| r.id).collect::<Vec<_>>(), ["i0"]);
    }

    /// A long reply without a fence must not cost a closer search per line.
    /// 100,000 lines is a chosen test size, not an enforced limit; the only
    /// hard bound is the agent's 4 MiB protocol line. The budget is far above
    /// the linear cost and far below the quadratic one.
    #[test]
    fn a_long_unfenced_reply_is_scanned_in_linear_time() {
        let text = format!(
            "{}{}",
            "progress line\n".repeat(100_000),
            json!({"status":"done","summary":"s","report":"r"})
        );
        let (send, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || send.send(parse_result(&text).map(|r| r.summary)));
        let summary = done
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("fence scan did not finish within 20 s");
        assert_eq!(summary.as_deref(), Some("s"));
    }
}
