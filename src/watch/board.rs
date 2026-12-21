//! Optional Slack thread deltas. Only the watcher that verified the root
//! author may call this, inside the accepted observation's transaction.
use super::{progress::Signal, Issue, Report, WatchCursor};
use crate::threads::{coordination::digest, posts::post};
use anyhow::Result;
use fridica_core::store::Unit;
use serde_json::{json, Value};

/// No free-form Jira or model text goes to the channel. An unchanged
/// projection never mentions anyone or emits an additional notification.
pub(super) fn update(
    u: &mut dyn Unit,
    session: &str,
    state: &Value,
    claim: WatchCursor,
    report: &Report,
    issues: &[Issue],
    now: f64,
) -> Result<Value> {
    let vacancies = report
        .progress
        .iter()
        .filter(|s| matches!(s, Signal::UnassignedWork { .. }))
        .count();
    let cleared = report
        .progress
        .iter()
        .filter(|s| matches!(s, Signal::Unblocked { .. }))
        .count();
    let blocked = issues
        .iter()
        .filter(|i| i.open() && i.status.eq_ignore_ascii_case("Blocked"))
        .count();
    let decisions = report.rulings.len();
    let message = format!(
        "Jira sprint update · {} open · {} in progress · {blocked} marked blocked · {vacancies} unassigned in progress · {cleared} with visible prerequisites done · {decisions} open rulings.",
        report.open, report.in_progress
    );
    let fingerprint = digest(&(&report.sprint, &message, report.done))?;
    if state["board"]["fingerprint"] == fingerprint {
        return Ok(state["board"].clone());
    }
    let route = u.thread_route(session)?;
    let key = format!(
        "watch-board:{session}:{}:{}",
        claim.generation, claim.sequence
    );
    let mut notice = post(
        key.clone(),
        session,
        "notice",
        &route.channel,
        Some(route.root_ts),
    );
    notice.text = if report.done {
        format!(
            "{message} All visible issues are Done. Sprint closure still requires confirmation."
        )
    } else {
        message
    };
    // Keep causality even when Slack applied the earlier post but its
    // acknowledgement was lost. Ordinary outbox reconciliation unblocks it.
    if let Some(prior) = state["board"]["key"].as_str() {
        if u.post_queued(session, prior)? {
            notice.after = prior.into();
        }
    }
    u.queue_post(&notice, now)?;
    Ok(json!({"key":key,"fingerprint":fingerprint}))
}
