//! Bounded parent edits to thread memory. No model field grants authority.
use crate::core::parent::{Decision, ReplyStatus};
use anyhow::{bail, Context, Result};
use fridica_core::{failure, store::Unit};
use serde_json::{json, Value};

fn bounded(value: &mut String, limit: usize) -> Result<()> {
    *value = value.trim().to_owned();
    if value.chars().count() > limit {
        bail!("parent memory field exceeds {limit} characters");
    }
    Ok(())
}

pub(super) fn validate(decision: &mut Decision) -> Result<()> {
    bounded(&mut decision.summary, 2000)?;
    for value in [
        &mut decision.context.machine,
        &mut decision.context.workspace,
    ] {
        bounded(value, 64)?;
    }
    for value in [&mut decision.context.repo, &mut decision.context.branch] {
        bounded(value, 200)?;
    }
    for value in [
        &mut decision.note.repo,
        &mut decision.note.assignee,
        &mut decision.note.next_step,
        &mut decision.note.blocker,
    ] {
        bounded(value, 1000)?;
    }
    if decision.decisions.len() > 20 {
        bail!("at most 20 new decisions per turn");
    }
    for value in &mut decision.decisions {
        bounded(value, 500)?;
    }
    decision.decisions.retain(|s| !s.is_empty());
    Ok(())
}

pub(super) fn notes(u: &mut dyn Unit, session: &str) -> Result<(i64, Value)> {
    let (revision, mut data) = crate::workers::deliverables::read_notes(u, session)?;
    if let Some(object) = data.as_object_mut() {
        object.remove(crate::workers::deliverables::KEY);
    }
    Ok((revision, data))
}

pub(super) fn commit(
    u: &mut dyn Unit,
    decision: &Decision,
    session: &str,
    inbox: i64,
    now: f64,
    hold_cleared: bool,
    items: &Value,
) -> Result<()> {
    let raw = u.thread_decisions(session)?;
    let mut decisions: Vec<String> = serde_json::from_str(&raw)?;
    decisions.extend(decision.decisions.iter().cloned());
    if decisions.len() > 20 {
        decisions.drain(..decisions.len() - 20);
    }
    u.keep_decisions(session, &serde_json::to_string(&decisions)?)?;
    // The pinned ledger: kept until retired, unlike the newest-20 decisions.
    for error in super::memory::apply(u, session, decision.memory.clone(), "parent", now)? {
        u.note(
            "memory_entry_dropped",
            &json!({"session":session,"inbox_id":inbox,"error":error}).to_string(),
            now,
        )?;
    }

    let (revision, mut data) = crate::workers::deliverables::read_notes(u, session)?;
    let original = data.clone();
    if !items.is_null() {
        data[crate::workers::deliverables::KEY] = items.clone();
    }
    let fields = data
        .as_object_mut()
        .context("stored task note must be an object")?;
    let blocked = decision
        .reply
        .as_ref()
        .is_some_and(|r| matches!(r.status, ReplyStatus::Blocked));
    let posted = u.post_queued(session, &format!("{inbox}:reply"))?;
    if blocked && posted {
        for key in ["blocker", "assignee", "next_step"] {
            fields.insert(key.into(), json!(""));
        }
    }
    // The stand-in for a failed parent call wrote its own blocker and next
    // step (#141). Once the hold clears they are stale, so they go, and only
    // they: a blocker the parent wrote itself stays.
    if hold_cleared {
        for stand_in in [failure::blocked(false), failure::blocked(true)] {
            for (key, text) in [
                ("blocker", &stand_in.note.blocker),
                ("next_step", &stand_in.note.next_step),
            ] {
                if fields.get(key).and_then(Value::as_str) == Some(text) {
                    fields.insert(key.into(), json!(""));
                }
            }
        }
    }
    for (key, value) in [
        ("repo", &decision.note.repo),
        ("assignee", &decision.note.assignee),
        ("next_step", &decision.note.next_step),
        ("blocker", &decision.note.blocker),
    ] {
        if !value.is_empty() {
            fields.insert(key.into(), json!(value));
        }
    }
    if data != original {
        let revision = revision.checked_add(1).context("note revision overflow")?;
        u.write_parent_notes(session, revision, &data.to_string(), inbox, now)?;
    }
    Ok(())
}
