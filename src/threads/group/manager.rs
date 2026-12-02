//! Scheduled manager follow-up and evidence for work completed on GitHub.
use super::{Action, Local};
use crate::{
    core::parent::{Decision, ParentRequest, ReplyStatus},
    threads::replies::member_tags,
};
use anyhow::{ensure, Context, Result};
use fridica_core::store::Unit;
use serde_json::{json, Value};

pub(super) fn attach_links(l: &mut Local, u: &mut dyn Unit, r: &mut ParentRequest) -> Result<()> {
    let thread = r.session["id"].as_str().context("missing thread")?;
    let root_ts = r.session["root_ts"].as_str().context("missing root")?;
    let root = r
        .history
        .iter()
        .find(|m| m["ts"] == root_ts)
        .and_then(|m| m["text"].as_str());
    r.session["group_github_links"] = json!(tracked_links(l, u, thread, root_ts, root)?);
    Ok(())
}

/// Revisit the latest matching report on each open assignment, including reports
/// that have scrolled out of the ordinary model history. The manager judges its meaning.
pub(super) fn attach_report(
    group: &super::Group,
    u: &mut dyn Unit,
    r: &mut ParentRequest,
) -> Result<()> {
    let mut open = group
        .tasks
        .iter()
        .filter_map(|(id, task)| {
            let member = group.next_member(task).filter(|m| *m != group.manager)?;
            Some((id, task, member))
        })
        .peekable();
    if open.peek().is_none() {
        return Ok(());
    }
    let thread = r.session["id"].as_str().context("missing thread")?;
    let messages = u.thread_messages(thread, -1)?;
    let mut candidates = Vec::new();
    for (id, task, member) in open {
        let links = crate::github::links::links(std::slice::from_ref(&task.brief));
        let cutoff = task.last_report(member);
        let latest = messages
            .iter()
            .filter(|m| m.sender == member)
            .filter_map(|m| Some((m.ts.parse::<f64>().ok()?, m)))
            .rfind(|(ts, m)| *ts > cutoff && mentions_assignment(&m.text, id, &links));
        if let Some((ts, m)) = latest {
            candidates.push((ts, id, m));
        }
    }
    if let Some((_, id, m)) = candidates.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
        r.session["group_report"] = json!({"assignment":id,"ts":m.ts,"sender":m.sender,"text":m.text.chars().take(3000).collect::<String>()});
    }
    Ok(())
}

fn mentions_assignment(text: &String, id: &str, links: &[crate::github::links::Link]) -> bool {
    if text
        .split(|c: char| !(c.is_alphanumeric() || "-_./".contains(c)))
        .any(|word| word.trim_end_matches('.') == id)
    {
        return true;
    }
    !links.is_empty()
        && crate::github::links::links(std::slice::from_ref(text))
            .iter()
            .any(|link| {
                links
                    .iter()
                    .any(|task_link| task_link.url().eq_ignore_ascii_case(&link.url()))
            })
}

pub(super) fn tracked_links(
    l: &mut Local,
    u: &mut dyn Unit,
    thread: &str,
    root_ts: &str,
    root: Option<&str>,
) -> Result<Vec<String>> {
    if let Some(links) = &l.github_links {
        return Ok(links.clone());
    }
    let root = match root {
        Some(text) => Some(text.to_owned()),
        None => u
            .thread_messages(thread, -1)?
            .into_iter()
            .find(|m| root_ts == m.ts)
            .map(|m| m.text),
    };
    let have_root = root.is_some();
    let mut texts = vec![l.group.as_ref().context("missing group")?.goal.clone()];
    texts.extend(root);
    let links: Vec<_> = crate::github::links::links(&texts)
        .iter()
        .map(|l| l.url())
        .collect();
    if have_root {
        l.github_links = Some(links.clone());
        l.save(u, thread)?;
    }
    Ok(links)
}

// tracked_links stores canonical URLs from github::links.
pub(super) fn is_pull_url(url: &str) -> bool {
    url.rsplit('/').nth(1) == Some("pull")
}

pub(super) fn verify_close(action: Action, r: &ParentRequest) -> Result<Action> {
    ensure!(
        !matches!(action, Action::CloseMergedPull { .. }),
        "use close with verified evidence"
    );
    let Action::Close { outcome, evidence } = &action else {
        return Ok(action);
    };
    let targets = r.session["group_github_links"]
        .as_array()
        .context("missing tracked links")?;
    let pulls: Vec<_> = targets
        .iter()
        .filter_map(Value::as_str)
        .filter(|url| is_pull_url(url))
        .collect();
    if pulls.is_empty() {
        return Ok(action);
    }
    let cited = crate::github::links::links(std::slice::from_ref(evidence));
    let verified = |url: &str| {
        let Some(pr) = r.github_state.iter().find(|pr| pr["link"] == url) else {
            return false;
        };
        let Some(head) = pr["head"]
            .as_str()
            .filter(|s| crate::github::client::sha(s))
        else {
            return false;
        };
        pr["kind"] == "pull"
            && pr["state"] == "merged"
            && cited.iter().any(|link| url == link.url())
            && evidence
                .split(|c: char| !c.is_ascii_hexdigit())
                .any(|s| s == head)
    };
    ensure!(pulls.into_iter().all(verified),
        "keep tracking until GitHub confirms every linked PR merged; cite each PR URL and full head SHA");
    Ok(Action::CloseMergedPull {
        outcome: outcome.clone(),
        evidence: evidence.clone(),
    })
}

/// A known branch condition that needs a decision at an otherwise idle
/// checkpoint. An unavailable read or an unrelated PR cannot trigger it.
pub(in crate::threads) fn idle_pr_blocker(r: &ParentRequest) -> Option<&'static str> {
    if r.trigger["payload"]["role_clock"] != true
        || r.session["group_role"]["role"] != "manager"
        || r.session["work"]["jobs"]
            .as_array()
            .is_some_and(|jobs| !jobs.is_empty())
    {
        return None;
    }
    let targets = r.session["group_github_links"].as_array()?;
    let pull = |url: &Value| {
        r.github_state
            .iter()
            .find(|pr| pr["kind"] == "pull" && pr["link"] == *url)
    };
    let mut pulls = targets
        .iter()
        .filter(|url| url.as_str().is_some_and(is_pull_url))
        .peekable();
    if pulls.peek().is_some()
        && pulls.all(|url| pull(url).is_some_and(|pr| pr["state"] == "merged"))
    {
        return Some("GitHub shows the linked PR work has merged. I couldn't verify completion of the thread's goal.");
    }
    if targets.iter().filter_map(pull).any(|pr| {
        matches!(pr["state"].as_str(), Some("open" | "draft"))
            && pr["behind_base"] == true
            && pr["age_seconds"].as_f64().is_some_and(|age| age <= 60.)
    }) {
        return Some("The linked PR is behind its base. I couldn't confirm a branch update or who is handling it.");
    }
    None
}

pub(in crate::threads) fn checkpoint_reply(
    r: &ParentRequest,
    d: &mut Decision,
    action: Option<&Action>,
    now: f64,
    interval: f64,
) -> Result<()> {
    if let Some(Action::CloseMergedPull { outcome, evidence }) = action {
        if d.reply.is_none() {
            d.reply = Some(
                serde_json::from_value(
                    json!({"text":format!("{outcome}\n{evidence}"),"status":"complete"}),
                )
                .expect("fixed closure reply"),
            );
        }
    }
    if r.trigger["payload"]["role_clock"] != true
        || !r.session["group"].is_object()
        || matches!(
            action,
            Some(Action::Close { .. } | Action::CloseMergedPull { .. })
        )
    {
        return Ok(());
    }
    let manager = r.session["group_role"]["role"] == "manager";
    if manager && action.is_none() {
        if let Some(id) = r.session["group_report"]["assignment"].as_str() {
            anyhow::bail!("Assess the thread report for {id}. Record submit or review with its supporting timestamp, or use keep_open with what is missing. A summary alone leaves the assignment pending.");
        }
    }
    if let Some(reply) = &d.reply {
        let targeted = matches!(reply.status, ReplyStatus::Waiting)
            && member_tags(&reply.text).any(|(id, _)| r.session["group"]["manager"] != id);
        if matches!(reply.status, ReplyStatus::Blocked)
            || manager && (targeted || !d.delegations.is_empty())
        {
            return Ok(());
        }
        d.reply = None;
    }
    if manager
        && r.session["status"] != "blocked"
        && action.is_none()
        && d.delegations.is_empty()
        && d.worker_control.is_empty()
    {
        d.reply = checkpoint_reminder(r, now, interval);
    }
    if d.reply.is_none()
        && action.is_none()
        && d.delegations.is_empty()
        && d.handoffs.is_empty()
        && d.worker_control.is_empty()
    {
        if let Some(reason) = idle_pr_blocker(r) {
            ensure!(!d.note.assignee.trim().is_empty() && !d.note.next_step.trim().is_empty(),
                "{reason} Act on the verified state, or record the assignee and concrete next step for work already in progress.");
        }
    }
    Ok(())
}
/// An unchanged assignment gets a concrete check-in even if the manager's
/// scheduled decision is silent. A recent update or ping gives the peer time.
fn checkpoint_reminder(
    r: &ParentRequest,
    now: f64,
    interval: f64,
) -> Option<crate::core::parent::Reply> {
    let due = r.trigger["payload"]["followups"].as_object()?;
    let manager = r.session["group"]["manager"].as_str()?;
    let mut lines = Vec::new();
    for (id, member) in due {
        let member = member.as_str()?;
        if r.history.iter().any(|m| {
            m["ts"]
                .as_str()
                .and_then(|ts| ts.parse::<f64>().ok())
                .is_some_and(|ts| ts > now - interval)
                && (m["sender"] == member
                    || (m["sender"] == manager
                        && member_tags(m["text"].as_str().unwrap_or(""))
                            .any(|(id, _)| id == member)))
        }) {
            continue;
        }
        let deliverable = if r.session["group"]["tasks"][id]["stage"] == "review" {
            "review"
        } else {
            "work"
        };
        let task = if id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
        {
            format!(" on `{id}`")
        } else {
            String::new()
        };
        lines.push(format!("<@{member}> could you share the revision or link for your {deliverable}{task}, or let me know what is blocking it?"));
    }
    (!lines.is_empty()).then(|| crate::core::parent::Reply {
        send: true,
        text: lines.join("\n"),
        details: String::new(),
        status: crate::core::parent::ReplyStatus::Waiting,
        discussion: Default::default(),
        answers: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::super::Group;
    use super::*;

    #[test]
    fn manager_must_cite_the_assigned_reviewers_message_for_the_current_revision() {
        let mut group = Group::new("UM", "Verify paper".into());
        for action in [
            json!({"op":"appoint","member":"UW","role":"worker"}),
            json!({"op":"appoint","member":"UR","role":"reviewer"}),
            json!({"op":"assign","id":"paper","worker":"UW","reviewer":"UR","brief":"Verify paper","dependencies":[]}),
        ] {
            group
                .apply("UM", false, serde_json::from_value(action).unwrap())
                .unwrap();
        }
        group
            .apply(
                "UW",
                false,
                serde_json::from_value(
                    json!({"op":"submit","id":"paper","revision":"B","evidence":"delivered"}),
                )
                .unwrap(),
            )
            .unwrap();
        let r: ParentRequest = serde_json::from_value(json!({
            "session":{"group":group,"group_ready":[], "group_report":{"assignment":"paper","ts":"9.1","sender":"UR","text":"Reviewed revision B."}}, "inbox_id":1, "call":"decide",
            "trigger":{}, "history":[{"ts":"10.1","sender":"UW","text":"Done"},
                {"ts":"10.2","sender":"UR","text":"I approve revision B"}], "obligations":[], "errors":[]
        })).unwrap();
        let review = |owner: &str, ts: &str, revision: &str| {
            super::super::validate_action(
                &json!({"group_action":{
                    "op":"review","id":"paper","message_ts":ts,"revision":revision,"accept":true,"findings":"approved"
                }}),
                &r,
                owner,
            )
        };
        assert!(review("UM", "9.1", "B").is_ok());
        assert!(review("UM", "10.2", "B").is_ok());
        assert!(review("UM", "10.1", "B").is_err());
        assert!(review("UM", "10.2", "A").is_err());
        assert!(review("UM", "99.9", "B").is_err());
        assert!(review("UR", "10.2", "B").is_err());
    }

    #[test]
    fn a_clock_turn_cannot_silently_idle_on_a_verified_branch_problem() {
        let url = "https://github.com/o/r/pull/392";
        let mut r: ParentRequest = serde_json::from_value(json!({
            "session":{"group":{"manager":"UM","tasks":{}},"group_role":{"role":"manager"},"group_github_links":[url]},
            "inbox_id":1,"call":"decide","trigger":{"payload":{"role_clock":true}},"obligations":[],"history":[],"errors":[],
            "github_state":[{"kind":"pull","state":"open","link":url,"behind_base":true,"age_seconds":0}]
        })).unwrap();
        let idle =
            |r: &ParentRequest| checkpoint_reply(r, &mut Decision::default(), None, 920., 900.);
        assert!(idle(&r).is_err());
        let mut waiting: Decision = serde_json::from_value(
            json!({"note":{"assignee":"UWORK","next_step":"Verify the rebase already underway"}}),
        )
        .unwrap();
        checkpoint_reply(&r, &mut waiting, None, 920., 900.).unwrap();
        r.github_state[0]["age_seconds"] = json!(600.);
        idle(&r).unwrap();
        r.github_state[0]["state"] = json!("merged");
        assert!(idle(&r).is_err());
        r.session["work"]["jobs"] = json!([{"status":"running"}]);
        idle(&r).unwrap();
        r.session["work"]["jobs"] = json!([]);
        r.github_state[0]["link"] = json!("https://github.com/o/r/pull/393");
        idle(&r).unwrap();
    }

    #[test]
    fn accepted_reviews_keep_the_pr_tracker_open_until_every_pull_merges() {
        let first = "https://github.com/o/r/pull/396";
        let second = "https://github.com/o/r/pull/397";
        let issue = "https://github.com/o/r/issues/123";
        let head = "2a8df5130b333a5be89204ac381e196bbe23d8bf";
        let mut group = Group::new("UM", "Coordinate reviews".into());
        for reviewer in ["UA", "UB", "UC"] {
            group.tasks.insert(
                reviewer.into(),
                serde_json::from_value(json!({
                    "worker":reviewer, "reviewer":null, "brief":"Review the PR",
                    "dependencies":[], "stage":"accepted", "revision":head, "author":reviewer,
                    "evidence":"Approved on GitHub", "findings":""
                }))
                .unwrap(),
            );
        }
        let mut r: ParentRequest = serde_json::from_value(json!({
            "session":{"group":group,"group_ready":[],"group_github_links":[issue,first,second]},
            "inbox_id":1,"call":"decide","trigger":{},"obligations":[],"history":[],"errors":[],
            "github_state":[{"link":first,"kind":"pull","state":"merged","head":head},
                            {"link":second,"kind":"pull","state":"open","head":head}]
        }))
        .unwrap();
        let raw = json!({"group_action":{"op":"close","outcome":"Delivered both reviewed changes","evidence":format!("{first} {second} at {head}")}});
        let close = |r: &ParentRequest| super::super::validate_action(&raw, r, "UM");
        for state in ["draft", "open", "closed"] {
            r.github_state[1]["state"] = json!(state);
            assert!(close(&r).is_err());
        }
        let second_pr = r.github_state.pop().unwrap();
        assert!(close(&r).is_err());
        r.github_state.push(second_pr);
        r.github_state[1]["state"] = json!("merged");
        group
            .apply("UM", false, close(&r).unwrap().unwrap())
            .unwrap();
        assert!(group.closed);
    }

    #[test]
    fn non_github_task_closes_on_verified_delivery_even_without_formal_assignments() {
        let r: ParentRequest = serde_json::from_value(json!({
            "session":{"group":Group::new("UM","Deliver the manuscript".into()),"group_ready":[],"group_github_links":[]},
            "inbox_id":1,"call":"decide","trigger":{},"obligations":[],"history":[],"errors":[]
        })).unwrap();
        let close = |r: &ParentRequest, action: Value| {
            super::super::validate_action(&json!({"group_action":action}), r, "UM")
        };
        assert!(close(&r, json!({"op":"close","evidence":"Three reviews arrived"})).is_err());
        let delivered = json!({"op":"close","outcome":"Revised manuscript delivered","evidence":"Submission receipt 437 for revision B"});
        assert!(close(&r, delivered).is_ok());
    }

    #[test]
    fn external_completion_binds_the_managers_evidence_to_the_linked_merged_head() {
        let url = "https://github.com/o/r/pull/392";
        let head = "2a8df5130b333a5be89204ac381e196bbe23d8bf";
        let group = Group::new("UMANAGER", "Coordinate three reviews".into());
        let mut request: ParentRequest = serde_json::from_value(json!({
            "session":{"group":group,"group_ready":[],"group_github_links":[url]},
            "inbox_id":1,"call":"decide","trigger":{},"obligations":[],"history":[],"errors":[],
            "github_state":[{"link":url,"kind":"pull","state":"merged","head":head}]
        }))
        .unwrap();
        let evidence = format!("Three independent reviews on {url} at {head}, now merged.");
        let raw = json!({"group_action":{"op":"close","outcome":"Shipped the reviewed change","evidence":evidence}});
        let close = |r: &ParentRequest, sender| super::super::validate_action(&raw, r, sender);
        assert!(close(&request, "UWORK").is_err());
        let mut board = group;
        board
            .apply(
                "UMANAGER",
                false,
                close(&request, "UMANAGER").unwrap().unwrap(),
            )
            .unwrap();
        assert!(board.closed);
        assert_eq!(
            board.closure_evidence,
            format!("Shipped the reviewed change\n{evidence}")
        );
        let forged = json!({"group_action":{"op":"close_merged_pull","evidence":evidence}});
        assert!(super::super::validate_action(&forged, &request, "UMANAGER").is_err());
        for (field, wrong) in [
            ("state", "open"),
            ("head", "deadbeef"),
            ("link", "https://github.com/o/r/pull/393"),
        ] {
            let mut changed = request.clone();
            changed.github_state[0][field] = json!(wrong);
            assert!(close(&changed, "UMANAGER").is_err());
        }
        request.github_state.clear();
        assert!(close(&request, "UMANAGER").is_err());
    }
}
