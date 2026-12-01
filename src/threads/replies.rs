//! Repeat suppression uses the delivery visible at commit, not a stale model
//! snapshot. A new question is allowed; an uncertain send is never retried merely
//! because a follow-up arrived.
use crate::core::{parent::ParentRequest, policy};
use anyhow::Result;
use fridica_core::store::{LastReply, Unit};
use serde_json::{json, Value};

pub(super) fn repeat_evidence(
    u: &mut dyn Unit,
    request: &ParentRequest,
    owner: &str,
) -> Result<Value> {
    let last = u.last_reply(request.session["id"].as_str().unwrap_or(""))?;
    let message = &request.trigger["message"];
    let text = message["text"].as_str().unwrap_or("");
    let sender = message["sender"].as_str().unwrap_or("");
    let kind = request.trigger["kind"].as_str().unwrap_or("");
    let (allowed, reason) = if matches!(
        kind,
        "owner_instruction" | "worker_result" | "worker_interrupted" | "post_refused"
    ) {
        (true, "owner instruction or worker result")
    } else if kind != "message" {
        (false, "automatic turn")
    } else if request.trigger["payload"]["resumed"] == true {
        (true, "resumed by control")
    } else if policy::repost_requested(text, owner) {
        (true, "addressed or explicit repost")
    } else if last.is_none() {
        (true, "no previous reply")
    } else if last.as_ref().is_some_and(|r| r.state == "failed") {
        (true, "previous reply definitely failed")
    } else if !message["meta"].is_null() {
        (false, "peer follow-up")
    } else if !sender.is_empty() && last.as_ref().is_some_and(|r| sender != r.requester) {
        (true, "different requester")
    } else if text.contains('?') {
        (true, "new question")
    } else {
        (false, "same requester without a new ask")
    };
    Ok(
        json!({"allowed":allowed,"reason":reason,"previous":last.map(|LastReply{id,state,requester}|json!({"id":id,"state":state,"requester":requester}))}),
    )
}

/// Details at most this long are folded into the reply instead of attached.
const INLINE_DETAILS: usize = 1500;

fn manager_reply(request: &ParentRequest, owner: &str, project_action: bool) -> bool {
    request.session["group"]["manager"] == owner
        || request.session["project_manager"] == owner
            && (project_action || request.session["projects"].is_object())
}

// Preserve literal examples and other users' tags. Verbatim worker reports
// can describe the owner in third person, so retain the ID as plain text.
fn self_pings<'a>(
    text: &'a str,
    owner: &'a str,
) -> impl Iterator<Item = std::ops::Range<usize>> + 'a {
    member_tags(text).filter_map(move |(id, range)| (id == owner).then_some(range))
}

pub(super) fn member_tags(text: &str) -> impl Iterator<Item = (&str, std::ops::Range<usize>)> {
    static TOKENS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"```[\s\S]*?```|`[^`]*`|<@([UW][A-Z0-9]+)(?:\|[^>\n]*)?>").unwrap()
    });
    TOKENS
        .captures_iter(text)
        .filter_map(|tag| Some((tag.get(1)?.as_str(), tag.get(0)?.range())))
}

pub(super) fn check_manager_reply(
    request: &ParentRequest,
    owner: &str,
    project_action: bool,
    reply: Option<&crate::core::parent::Reply>,
) -> Result<()> {
    if let Some(reply) = reply.filter(|r| r.send && manager_reply(request, owner, project_action)) {
        anyhow::ensure!(
            self_pings(&reply.text, owner).next().is_none() && self_pings(&reply.details, owner).next().is_none(),
            "Write your own part in the first person (I or me). Only tag the other people you are addressing."
        );
    }
    Ok(())
}

pub(super) fn render(
    u: &mut dyn Unit,
    request: &ParentRequest,
    owner: &str,
    reply: &mut crate::core::parent::Reply,
    limit: usize,
    project_action: bool,
) -> Result<()> {
    let session = request.session["id"].as_str().unwrap_or("");
    let messages = u.latest_messages(session)?;
    let manager_reply = manager_reply(request, owner, project_action);
    let mut people = crate::core::render::participants(owner, messages);
    if manager_reply {
        people.remove(owner);
    }
    let requester = if request.trigger["kind"] == "owner_instruction"
        || request.trigger["origin"]["class"] == "owner"
    {
        owner.to_owned()
    } else if let Some(sender) = request.trigger["message"]["sender"].as_str() {
        sender.to_owned()
    } else if let Some(event) = request.trigger["origin"]["event_id"].as_str() {
        u.message_sender(event, session)?.unwrap_or_default()
    } else {
        String::new()
    };
    // A few lines of details are not worth a file: they go in the message.
    let combined = format!("{}\n\n{}", reply.text.trim_end(), reply.details.trim());
    if !reply.details.trim().is_empty()
        && reply.details.chars().count() <= INLINE_DETAILS
        && combined.chars().count() <= limit
    {
        reply.text = combined;
        reply.details.clear();
    }
    if request.session["github_reviews"] == true {
        reply.text = super::verdict::github_summary(&reply.text);
        reply.details = super::verdict::github_summary(&reply.details);
    } else {
        reply.text = super::verdict::hoist(&reply.text);
    }
    if manager_reply {
        let tags: Vec<_> = self_pings(&reply.text, owner).collect();
        for tag in tags.into_iter().rev() {
            reply.text.replace_range(tag, owner);
        }
    }
    (reply.text, reply.details) = crate::core::render::reply(
        &reply.text,
        &reply.details,
        matches!(reply.status, crate::core::parent::ReplyStatus::Waiting),
        if manager_reply && requester == owner {
            ""
        } else {
            &requester
        },
        &people,
        limit,
    );
    Ok(())
}
