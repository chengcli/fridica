//! Detect a request for a suggestion or a reply. The parent verifies Jira
//! evidence before acting. Never put arbitrary comment text in an ask or log.
use super::{NewAsk, Target};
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
    };
    let assignee = &fields["assignee"];
    let Some(pi) = name(assignee) else {
        result.action = Action::Unassigned;
        return Some(result);
    };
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

pub fn enqueue(
    session: &str,
    target: &Target,
    previous: &Value,
    decisions: &[Decision],
    now: f64,
) -> (Value, Vec<NewAsk>) {
    let mut seen = previous["rulings"].as_array().cloned().unwrap_or_default();
    let mut asks = Vec::new();
    for decision in decisions {
        let mut current = decision.clone();
        let old = seen.iter().position(|r| r["key"] == decision.key);
        if let Some(index) = old {
            let prior = &seen[index];
            // A new proposal must be a *new* comment. Once an edit,
            // deletion or ambiguity needs review, keep that requirement
            // across polls until a new proposal is posted.
            let same = prior["proposal"] == json!(current.proposal);
            if current.action != Action::Unassigned
                && (prior["proposal"].as_u64() > current.proposal
                    || (same
                        && (prior["action"] == "review"
                            || prior["proposal_hash"] != current.proposal_hash
                            || !prior["reply"].is_null() && prior != &json!(current))))
            {
                current.action = Action::Review;
            }
            let snapshot = json!(current);
            if prior == &snapshot {
                continue;
            }
            seen[index] = snapshot;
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
            id: format!("ruling:{session}:{}:{}", current.key, (now * 1000.) as i64),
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
