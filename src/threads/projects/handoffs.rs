//! Address ready assignments in the project thread. The outbox insert and the
//! recipient marker commit together, including when a prerequisite clears.
use super::{Graph, ParentRequest, Project, Unit};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn plain(s: &str, limit: usize) -> String {
    s.chars()
        .take(limit)
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(super) fn queue(
    u: &mut dyn Unit,
    r: &ParentRequest,
    p: &mut Project,
    manager: &str,
    now: f64,
    interval: u32,
) -> Result<()> {
    // Legacy invalid graphs are shown for repair. They cannot dispatch work.
    let Ok(graph) = Graph::build(&p.assignments) else {
        return Ok(());
    };
    let ready: BTreeSet<String> = graph.ready.into_iter().map(str::to_owned).collect();
    let blocked_by: BTreeSet<String> = graph.blocked_by.keys().map(|id| id.to_string()).collect();
    let session = r.session["id"]
        .as_str()
        .context("missing project session")?;
    for (id, a) in &mut p.assignments {
        // Old free-text states can look ready by default. Require an explicit
        // ready report before delivering an assignment on the owner's behalf.
        let dispatch = ready.contains(id) && a["status"] == "ready";
        if !dispatch {
            a["handoff_to"] = Value::Null;
        }
        let owner = a["owner"].as_str().unwrap_or("").trim();
        let member = owner
            .strip_prefix("<@")
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(owner);
        if member == manager || !crate::config::loader::slack_id(member, "UW") {
            a["handoff_to"] = Value::Null;
            continue;
        }
        let handoff = dispatch && a["handoff_to"] != member;
        let since = a["state_since"]
            .as_f64()
            .or_else(|| a["reported_at"].as_f64())
            .unwrap_or(now);
        let due = r.trigger["kind"] == "project_review"
            && !blocked_by.contains(id)
            && a["finished"] != true
            && matches!(
                a["status"].as_str(),
                Some(
                    "ready"
                        | "waiting"
                        | "working"
                        | "blocked"
                        | "accepted"
                        | "awaiting_availability"
                )
            )
            && now >= since + f64::from(interval);
        let last_check = a["checkpoint_at"].as_f64();
        let checkpoint = due && last_check.is_none();
        let escalate = due
            && a["escalated"] != true
            && last_check.is_some_and(|at| now >= at + f64::from(interval));
        if !handoff && !checkpoint && !escalate {
            continue;
        }
        let mut post = crate::threads::posts::post(
            format!("{}:project-assignment:{id}", r.inbox_id),
            session,
            "notice",
            r.session["channel"]
                .as_str()
                .context("missing project channel")?,
            Some(
                r.session["root_ts"]
                    .as_str()
                    .context("missing project root")?
                    .into(),
            ),
        );
        post.text = if handoff {
            format!("<@{member}> please take assignment {}.\n{}\n{}\nPlease report the outcome in this thread.",
            plain(id,100), plain(&p.goal,250),plain(a["next_action"].as_str().unwrap_or(""),750))
        } else if escalate {
            format!("Manager follow-up needed for {}. Its assignment state is unchanged since the availability check. Verify the work or contact the owner and record the next action.", plain(id,100))
        } else {
            format!("<@{member}> please report verifiable progress on {} in this thread, or confirm if you are unavailable so the manager can assign a backup.", plain(id,100))
        };
        post.meta = Some(
            json!({"kind":if escalate {"project_notice"} else {"project_assignment"},"owner":manager,"session":session,"project":p.id,"v":2}),
        );
        u.queue_post(&post, now)?;
        if handoff {
            a["handoff_to"] = json!(member);
            a["state_since"] = json!(now);
            a["checkpoint_at"] = Value::Null;
            a["escalated"] = Value::Null;
        } else if escalate {
            a["escalated"] = json!(true);
        } else {
            a["checkpoint_at"] = json!(now);
        }
    }
    Ok(())
}
