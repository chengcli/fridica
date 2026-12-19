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

pub fn inspect(row: &Value, ids: &Rulings, project: &str) -> Option<Decision> {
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
    // Full search can still shorten the history or an individual comment.
    // Route an incomplete history to a paginated read, never infer consent.
    if page["total"].as_u64() != Some(comments.len() as u64)
        || page["truncated"] == true
        || comments.iter().any(|c| {
            id(c).is_none()
                || c["author"]["accountId"].as_str().is_none()
                || c["body"].as_str().is_none()
                || c["bodyTruncated"] == true
        })
    {
        // The newest reply may be outside the returned page.
        result.reply_hash = digest(&json!([page, fields["updated"]]));
        return Some(result);
    }
    // Jira comment IDs disambiguate creations within one displayed minute.
    comments.sort_by_key(|c| id(c));
    let marker = format!("Suggested ruling [{key}]");
    let Some(pos) = comments.iter().rposition(|c| {
        c["author"]["accountId"] == ids.suggestion_account_id
            && c["body"].as_str().unwrap().lines().next().map(str::trim) == Some(marker.as_str())
    }) else {
        result.action = Action::Suggest;
        return Some(result);
    };
    let proposal = comments[pos];
    result.proposal = id(proposal);
    result.proposal_hash = digest(&proposal["body"]);
    let replies: Vec<_> = comments[pos + 1..]
        .iter()
        .filter(|c| c["author"]["accountId"] == ids.pi_account_id)
        .collect();
    let Some(reply) = replies.last() else {
        result.action = Action::Waiting;
        return Some(result);
    };
    result.reply = id(reply);
    result.reply_hash = digest(&reply["body"]);
    if replies.len() == 1
        && ids.pi_account_id != ids.suggestion_account_id
        && proposal["body"]
            .as_str()
            .unwrap()
            .lines()
            .skip(1)
            .any(|line| !line.trim().is_empty())
    {
        result.action = if reply["body"]
            .as_str()
            .unwrap()
            .trim()
            .eq_ignore_ascii_case("agree")
        {
            Action::Agree
        } else {
            Action::Reply
        };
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
            if prior["proposal"].as_u64() > current.proposal
                || (same
                    && (prior["action"] == "review"
                        || prior["proposal_hash"] != current.proposal_hash
                        || !prior["reply"].is_null() && prior != &json!(current)))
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
