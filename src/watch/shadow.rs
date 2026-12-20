//! Compare the legacy per-thread watch with a condition-set projection.
//! The projection never enqueues work. Retain only opaque condition identities,
//! version numbers and counts, never the issue summaries or comment bodies.
use super::{ruling::Action, Report, WatchCursor};
use crate::threads::coordination::digest;
use anyhow::{ensure, Context, Result};
use fridica_core::store::{CoordinationRecord, Unit};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Default, Serialize, Deserialize)]
struct Comparison {
    active: BTreeSet<String>,
    observed: usize,
    proposed: usize,
    first_sample: bool,
    claim: WatchCursor,
}

/// Every changed condition has its own identity. Repeated complete polls of
/// an unchanged condition should not wake another planner. An observed value
/// counts conditions, not grouped messages or external actions.
pub(super) fn compare(
    u: &mut dyn Unit,
    session: &str,
    claim: WatchCursor,
    report: &Report,
    idle: &Value,
    observed: usize,
    now: f64,
) -> Result<()> {
    let stream = format!("watch/v1/{}", digest(&(session, &report.sprint))?);
    let latest = u.latest_decision(&stream)?;
    let previous = latest
        .as_ref()
        .map(|r| serde_json::from_str::<Comparison>(&r.projection))
        .transpose()?
        .unwrap_or_default();
    let mut active = BTreeSet::new();
    for (key, finding) in idle.as_object().into_iter().flatten() {
        active.insert(digest(&("idle", key, &finding["updated"]))?);
    }
    for signal in &report.progress {
        active.insert(digest(&("progress", signal))?);
    }
    for decision in &report.rulings {
        if decision.action != Action::Waiting {
            active.insert(digest(&("ruling", decision))?);
        }
    }
    let comparison = Comparison {
        proposed: active.difference(&previous.active).count(),
        observed,
        active,
        first_sample: latest.is_none(),
        claim,
    };
    let row = CoordinationRecord {
        stream,
        revision: latest
            .map_or(0, |r| r.revision)
            .checked_add(1)
            .context("revision exhausted")?,
        origin: "local-watch".into(),
        command_id: format!("{}-{}", claim.generation, claim.sequence),
        digest: digest(&comparison)?,
        projection: serde_json::to_string(&comparison)?,
        created: now,
    };
    ensure!(u.append_decision(&row)?, "watch projection conflict");
    Ok(())
}
