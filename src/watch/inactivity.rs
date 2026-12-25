//! Decide which idle findings still need a parent turn.
use super::{cursor, owned_watches, record_from, Config, Finding, Report, Unit, Watched};
use anyhow::Result;
use fridica_core::store::ObligationChange;
use serde_json::{json, Value};
use std::collections::HashSet;

/// A skipped report must not consume an interval or inherit a peer's ask.
/// Keep our own history if this is still the same Jira revision.
pub(super) fn restore(record: &mut Value, previous: &Value, key: &str) {
    if previous[key]["updated"] == record[key]["updated"] {
        record[key] = previous[key].clone();
    } else if let Some(rows) = record.as_object_mut() {
        rows.remove(key);
    }
}

fn interval(row: &Value) -> u64 {
    row["interval"]
        .as_u64()
        .or_else(|| row["reports"].as_u64())
        .unwrap_or(0)
}

/// Run in the transaction that accepts the poll and opens the ask. A peer
/// may have committed during the Jira read, or may not be due this pass.
pub(super) fn coordinate(
    u: &mut dyn Unit,
    config: &Config,
    watched: &Watched,
    findings: &mut Vec<Finding>,
    record: &mut Value,
) -> Result<()> {
    if findings.is_empty() {
        return Ok(());
    }
    let local = record_from(&watched.state, &watched.target);
    let peers: Vec<_> = owned_watches(u, config, f64::MAX)?
        .into_iter()
        .filter(|peer| {
            peer.session != watched.session
                && peer.target.site == watched.target.site
                && peer.target.sprint == watched.target.sprint
                && cursor(&peer.state).is_ok()
        })
        .map(|peer| record_from(&peer.state, &peer.target))
        .collect();
    let mut pending = Vec::new();
    'finding: for mut finding in findings.drain(..) {
        let key = finding.key.as_str();
        for history in std::iter::once(&local).chain(&peers) {
            let old = &history[key];
            let Some(id) = old["ask"].as_str() else {
                continue;
            };
            if old["updated"] != finding.updated {
                continue;
            }
            // A stale reference cannot establish coverage for another watch.
            let Ok(state) = u.obligation_state(id) else {
                continue;
            };
            // Even an answered ask covers the interval it reported.
            // Later intervals can repeat unless a follow-up or disposition
            // already covers this revision.
            if interval(old) >= interval(&record[key])
                || matches!(
                    state.as_str(),
                    "open" | "awaiting_delivery" | "declined" | "deferred"
                )
            {
                restore(record, &local, key);
                continue 'finding;
            }
            if let Some(reports) = old["reports"].as_u64() {
                finding.report = finding.report.max(reports.saturating_add(1));
            }
        }
        record[key]["reports"] = json!(finding.report);
        pending.push(finding);
    }
    *findings = pending;
    Ok(())
}

/// Retire an untouched ask when none of its issues still need attention.
/// A parent-selected deferral keeps its own wake. A watcher withdrawal must
/// not look like a parent decline if a prerequisite reopens and clears again.
pub(super) fn withdraw(
    u: &mut dyn Unit,
    session: &str,
    asks: &mut Vec<String>,
    record: &mut Value,
    report: &Report,
    now: f64,
) -> Result<usize> {
    let rows = record.as_object_mut().expect("idle record is a map");
    let active: HashSet<_> = rows
        .iter()
        .filter(|(key, _)| !report.waiting.contains_key(*key))
        .filter_map(|(_, row)| row["ask"].as_str())
        .collect();
    let mut withdrawn = HashSet::new();
    for id in asks.iter() {
        if active.contains(id.as_str()) || u.obligation_state(id)? != "open" {
            continue;
        }
        let change = ObligationChange {
            id: id.clone(),
            state: "declined".into(),
            details: r#"{"reason":"no reported issue still needs an inactivity check"}"#.into(),
            due: None,
        };
        if u.change_obligations(session, &[change], now)? {
            withdrawn.insert(id.clone());
        }
    }
    asks.retain(|id| active.contains(id.as_str()));
    rows.retain(|_, row| !row["ask"].as_str().is_some_and(|id| withdrawn.contains(id)));
    Ok(withdrawn.len())
}
