//! Detect a request for a suggestion or a reply. The parent verifies Jira
//! evidence before acting. Never put arbitrary comment text in an ask or log.
use super::{Issue, NewAsk, Target};
use crate::config::jira::Rulings;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Unassigned,
    Suggest,
    Waiting,
    Agree,
    Reply,
    Review,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Decision {
    pub key: String,
    pub action: Action,
    pub proposal: Option<u64>,
    pub reply: Option<u64>,
    pub proposal_hash: String,
    pub reply_hash: String,
    /// Starts at one, advances only on a confirmed Done -> open transition.
    pub open_generation: u64,
    /// Keep the assignment basis, never the person's name or account ID.
    pub assignee_hash: Option<String>,
    /// Older recommendations stay invalid across incomplete reads or a vacancy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_through: Option<u64>,
}

fn digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string()))
}

fn id(comment: &Value) -> Option<u64> {
    comment["id"].as_str()?.parse().ok()
}

fn name(person: &Value) -> Option<String> {
    let name = person["displayName"]
        .as_str()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    (!name.is_empty()).then_some(name)
}

fn account(person: &Value) -> Option<&str> {
    person["accountId"].as_str().filter(|id| !id.is_empty())
}

pub fn inspect(row: &Value, ids: Option<&Rulings>, project: &str) -> Option<Decision> {
    let key = row["key"].as_str()?;
    let number = key.strip_prefix(project)?.strip_prefix('-')?;
    number.parse::<u64>().ok()?;
    let fields = &row["fields"];
    if !fields["labels"].as_array()?.iter().any(|l| l == "ruling") {
        return None;
    }
    let page = &fields["comment"];
    let mut comments: Vec<_> = page["comments"].as_array().into_iter().flatten().collect();
    let mut result = Decision {
        key: key.into(),
        action: Action::Review,
        proposal: None,
        reply: None,
        proposal_hash: String::new(),
        reply_hash: String::new(),
        open_generation: 1,
        assignee_hash: None,
        review_through: None,
    };
    let assignee = &fields["assignee"];
    let Some(pi) = name(assignee) else {
        result.action = Action::Unassigned;
        return Some(result);
    };
    result.assignee_hash = Some(digest(&json!([pi, account(assignee)])));
    // Full search can still shorten the history or an individual comment.
    // Route an incomplete history to a paginated read, never infer consent.
    if page["total"].as_u64() != Some(comments.len() as u64)
        || page["truncated"] == true
        || comments.iter().any(|c| {
            id(c).is_none()
                || (ids.is_some() && account(&c["author"]).is_none())
                || c["body"].as_str().is_none()
                || c["bodyTruncated"] == true
        })
    {
        // The newest reply may be outside the returned page.
        result.reply_hash = digest(&json!([page, assignee, fields["updated"]]));
        return Some(result);
    }
    // Jira comment IDs disambiguate creations within one displayed minute.
    comments.sort_by_key(|c| id(c));
    let marker = format!("Suggested ruling [{key}]");
    let pos = comments.iter().rposition(|c| {
        ids.is_none_or(|pins| c["author"]["accountId"] == pins.suggestion_account_id)
            && c["body"].as_str().unwrap().lines().next().map(str::trim) == Some(marker.as_str())
    });
    if let Some(index) = pos {
        let proposal = comments[index];
        result.proposal = id(proposal);
        result.proposal_hash = digest(&proposal["body"]);
    }
    // A separate comment can be a human response even when the Jira
    // integration posts the proposal under the assignee's account.
    let mut replies = Vec::new();
    let mut ambiguous =
        ids.is_some_and(|pins| account(assignee).is_some_and(|id| id != pins.pi_account_id));
    for comment in &comments[pos.map_or(0, |i| i + 1)..] {
        let author = &comment["author"];
        let Some(responder) = name(author) else {
            ambiguous = true;
            continue;
        };
        if responder != pi {
            continue;
        }
        if account(author)
            .zip(account(assignee))
            .is_some_and(|(a, b)| a != b)
            || ids.is_some_and(|pins| author["accountId"] != pins.pi_account_id)
        {
            ambiguous = true;
        }
        replies.push(*comment);
    }
    if ambiguous || replies.len() > 1 {
        result.reply_hash = digest(&json!([assignee, comments]));
        return Some(result);
    }
    let Some(reply) = replies.first() else {
        result.action = if pos.is_some() {
            Action::Waiting
        } else {
            Action::Suggest
        };
        return Some(result);
    };
    result.reply = id(reply);
    result.reply_hash = digest(&json!([reply["body"], reply["author"]["accountId"], pi]));
    let body = reply["body"].as_str().unwrap().trim();
    if !body.eq_ignore_ascii_case("agree") {
        result.action = Action::Reply;
    } else if pos.is_some_and(|index| {
        comments[index]["body"]
            .as_str()
            .unwrap()
            .lines()
            .skip(1)
            .any(|line| !line.trim().is_empty())
    }) {
        result.action = Action::Agree;
    }
    Some(result)
}

/// Use the same decision in the read-only preview, replay event and due ask.
pub fn reconcile(state: &Value, target: &Target, decisions: &mut [Decision]) {
    if state["sprint"] != target.url {
        return;
    }
    for decision in decisions {
        if let Some(prior) = state["rulings"]
            .as_array()
            .and_then(|rows| rows.iter().find(|r| r["key"] == decision.key))
        {
            apply_checkpoint(prior, decision);
        }
    }
}

fn apply_checkpoint(prior: &Value, current: &mut Decision) {
    let reopened = prior["closed"] == true;
    current.open_generation = prior["open_generation"]
        .as_u64()
        .unwrap_or(1)
        .saturating_add(u64::from(reopened));
    let reassigned = prior["assignee_hash"]
        .as_str()
        .is_some_and(|pi| Some(pi) != current.assignee_hash.as_deref());
    let proposal = prior["proposal"].as_u64();
    let same = proposal == current.proposal;
    let edited = same
        && (prior["proposal_hash"]
            .as_str()
            .is_some_and(|h| h != current.proposal_hash)
            || !prior["reply"].is_null()
                && (prior["reply"].as_u64() != current.reply
                    || prior["reply_hash"] != current.reply_hash));
    // An old vote cannot authorize work after reopening or reassignment.
    // A replacement must be a new comment. Remember the old ID even if a
    // subsequent read omits the proposal (e.g. while the PI seat is vacant).
    let mut blocked = prior["review_through"].as_u64();
    // The first read after reopening may itself lack a readable history.
    // Treat the first visible proposal as the baseline in that case.
    let unknown_history = current.open_generation > 1
        && blocked.is_none()
        && proposal.is_none()
        && prior["reply"].is_null()
        && matches!(prior["action"].as_str(), Some("unassigned" | "review"));
    let changed_basis = reopened || reassigned || unknown_history;
    if changed_basis || edited || proposal > current.proposal {
        blocked = blocked.max(proposal).max(current.proposal);
    }
    current.review_through = blocked.filter(|&id| current.proposal <= Some(id));
    if current.action != Action::Unassigned
        && (current.review_through.is_some()
            || same && prior["action"] == "review"
            || edited
            || changed_basis && current.action != Action::Suggest)
    {
        current.action = Action::Review;
    }
}

/// A comment-only read makes no claims about closure.
pub fn enqueue(
    session: &str,
    target: &Target,
    previous: &Value,
    decisions: &[Decision],
    now: f64,
) -> (Value, Vec<NewAsk>) {
    enqueue_with_sprint(session, target, previous, decisions, &[], now)
}

/// Only positive Done evidence from the complete sprint can close a ruling.
/// Missing keys in either search leave the previous checkpoint intact.
pub fn enqueue_with_sprint(
    session: &str,
    target: &Target,
    previous: &Value,
    decisions: &[Decision],
    issues: &[Issue],
    now: f64,
) -> (Value, Vec<NewAsk>) {
    let mut seen = previous["rulings"].as_array().cloned().unwrap_or_default();
    for issue in issues.iter().filter(|issue| !issue.open()) {
        if let Some(prior) = seen.iter_mut().find(|r| r["key"] == issue.key) {
            prior["closed"] = json!(true);
        } else if issue.ruling {
            seen.push(json!({"key":issue.key, "closed":true, "open_generation":1}));
        }
    }
    let mut asks = Vec::new();
    for decision in decisions {
        let mut current = decision.clone();
        let old = seen.iter().position(|r| r["key"] == decision.key);
        if let Some(index) = old {
            let prior = &mut seen[index];
            apply_checkpoint(prior, &mut current);
            // Upgrade pre-generation snapshots without waking on a schema
            // change alone. A confirmed closure still differs from a live row.
            if prior["open_generation"].is_null() {
                prior["open_generation"] = json!(1);
                prior["assignee_hash"] = json!(current.assignee_hash);
            }
            let snapshot = json!(current);
            if *prior == snapshot {
                continue;
            }
            *prior = snapshot;
        } else {
            seen.push(json!(current));
        }
        if current.action == Action::Waiting {
            continue;
        }
        let mut source = json!(current);
        source["kind"] = json!("jira_ruling");
        source["url"] = json!(format!("{}/browse/{}", target.site, current.key));
        asks.push(NewAsk {
            id: format!(
                "ruling:{session}:{}:{}:{}",
                current.key,
                current.open_generation,
                (now * 1000.) as i64
            ),
            summary: format!(
                "Jira PI decision {}: {:?}. Verify the current proposal and approval requirements.",
                current.key, current.action
            ),
            source: source.to_string(),
            due: now,
        });
    }
    (Value::Array(seen), asks)
}

#[cfg(test)]
mod tests;
