//! Authenticated private Slack transport. Control contents never enter ordinary message intake.
use super::*;
use crate::{config::loader::slack_id, core::ids::ThreadId};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

const PREFIX: &str = "fridica.group.v1 ";
const BLOCK_MESSAGE: &str = "Fridica role update (fridica.group.blocks.v1)";
const SECTION_LEN: usize = 3000;
const MAX_PACKET_BYTES: usize = 24000;

// The durable outbox stores JSON. Choose the Slack representation at send time
// so a retry of a packet queued before an upgrade also uses the bounded format.
pub(crate) fn slack_message(channel: &str, packet: &str, summary: &str) -> Value {
    let heading = format!("Fridica role update — {summary}");
    let mut blocks = vec![json!({"type":"header","text":{"type":"plain_text","text":heading}})];
    let mut remaining = packet;
    while !remaining.is_empty() {
        let (chunk, rest) = remaining.split_at(remaining.floor_char_boundary(SECTION_LEN));
        blocks.push(
            json!({"type":"section","text":{"type":"plain_text","text":chunk,"emoji":false}}),
        );
        remaining = rest;
    }
    json!({"channel":channel, "text":heading, "blocks":blocks, "mrkdwn":false,
           "unfurl_links":false,"unfurl_media":false})
}

fn packet_bytes(event: &Value) -> Option<Vec<u8>> {
    let text = event["text"].as_str()?;
    if let Some(raw) = text.strip_prefix(PREFIX) {
        // Accept intact legacy messages, including larger ones already in flight.
        return (raw.len() <= 36000)
            .then(|| URL_SAFE_NO_PAD.decode(raw).ok())
            .flatten();
    }
    let blocks = event["blocks"].as_array()?.as_slice();
    let legacy = text == BLOCK_MESSAGE;
    let (blocks, limit, max_blocks) = if legacy {
        let limit = (MAX_PACKET_BYTES * 4).div_ceil(3);
        (blocks, limit, limit.div_ceil(SECTION_LEN))
    } else {
        let (header, sections) = blocks.split_first()?;
        if !text.starts_with("Fridica role update — ")
            || header["type"] != "header"
            || header["text"]["type"] != "plain_text"
            || header["text"]["text"] != text
        {
            return None;
        }
        // A UTF-8 section can end up to three bytes early at a character boundary.
        (
            sections,
            MAX_PACKET_BYTES,
            MAX_PACKET_BYTES.div_ceil(SECTION_LEN - 3),
        )
    };
    if blocks.is_empty() || blocks.len() > max_blocks {
        return None;
    }
    let mut payload = String::new();
    for block in blocks {
        let chunk = block["text"]["text"].as_str()?;
        if block["type"] != "section"
            || block["text"]["type"] != "plain_text"
            || chunk.is_empty()
            || chunk.len() > SECTION_LEN
            || payload.len() + chunk.len() > limit
        {
            return None;
        }
        payload.push_str(chunk);
    }
    if legacy {
        URL_SAFE_NO_PAD.decode(payload).ok()
    } else {
        Some(payload.into_bytes())
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub(super) enum Body {
    Hello,
    Ready,
    Snapshot {
        group: Group,
        ready: BTreeSet<String>,
    },
    Result {
        request: String,
        accepted: bool,
        group: Group,
    },
    Request {
        version: u64,
        action: Action,
    },
    Ack(String),
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Packet {
    pub(super) epoch: String,
    pub thread: String,
    pub(super) id: String,
    pub to: String,
    pub(super) body: Body,
}
impl Packet {
    pub(crate) fn summary(&self) -> &'static str {
        match &self.body {
            Body::Hello => "Invitation to coordinate",
            Body::Ready => "Participant ready",
            Body::Snapshot { .. } => "Updated assignments and group status",
            Body::Request { .. } => "Requested group action",
            Body::Result { accepted: true, .. } => "Group action accepted",
            Body::Result {
                accepted: false, ..
            } => "Group action declined",
            Body::Ack(_) => "Delivery acknowledged",
        }
    }
}
pub(super) fn queue(c: &mut ContextTx, p: &Packet) -> Result<()> {
    ensure!(
        slack_id(&p.to, "UW") && p.to != c.config.owner.slack_user,
        "invalid coordination recipient"
    );
    let mut post = crate::threads::posts::post(
        format!("role-dm:{}", uuid::Uuid::new_v4()),
        c.thread,
        "notice",
        &p.to,
        None,
    );
    post.meta = Some(json!({"kind":"role_dm"}));
    post.text = serde_json::to_string(p)?;
    ensure!(
        post.text.len() <= MAX_PACKET_BYTES,
        "private control exceeds Slack limit"
    );
    c.u.queue_post(&post, c.now)?;
    Ok(())
}
/// Slack user-token posts can carry both an app ID and a bot ID. The sender is
/// always the event's Slack member, checked against the thread in receive().
pub(crate) fn decode(config: &Config, payload: &Value) -> Option<(String, Packet)> {
    let e = &payload["event"];
    if payload["team_id"] != config.slack.workspace
        || e["type"] != "message"
        || e["channel_type"] != "im"
        || !e["channel"].as_str()?.starts_with('D')
        || !e["subtype"].is_null()
        || (!e["bot_id"].is_null() && !e["app_id"].as_str().is_some_and(|id| slack_id(id, "A")))
        || !e["edited"].is_null()
    {
        return None;
    }
    let sender = e["user"].as_str()?;
    if !slack_id(sender, "UW") || sender == config.owner.slack_user {
        return None;
    }
    let bytes = packet_bytes(e)?;
    let p: Packet = serde_json::from_slice(&bytes).ok()?;
    if p.to != config.owner.slack_user
        || uuid::Uuid::parse_str(&p.id).is_err()
        || uuid::Uuid::parse_str(&p.epoch).is_err()
    {
        return None;
    }
    let thread = p.thread.parse::<ThreadId>().ok()?;
    if !crate::slack::ingress::timestamp(&thread.root_ts.0)
        || thread.workspace.0 != config.slack.workspace
        || !config.slack.channels.contains(&thread.channel.0)
        || !config.slack.may_delegate(&thread.channel.0)
    {
        return None;
    }
    Some((sender.to_owned(), p))
}
pub(crate) fn receive(c: &mut ContextTx, sender: &str, p: Packet) -> Result<()> {
    let Some(view) = c.u.thread(c.thread)? else {
        return Ok(());
    };
    if view.control != "active" || view.driver == "external" {
        return Ok(());
    }
    let mut l = Local::load(c.u, c.thread)?;
    if matches!(p.body, Body::Hello) {
        let ctx: Value = serde_json::from_str(&view.context_json)?;
        if ctx["retired_role_epochs"][&p.epoch] == true {
            return Ok(());
        }
        let starter =
            c.u.thread_messages(c.thread, -1)?
                .into_iter()
                .find(|m| m.ts == view.root_ts);
        if ctx["role_mention_from"] != sender
            || !starter.is_some_and(|m| m.sender == sender)
            || (!l.epoch.is_empty() && l.epoch != p.epoch)
        {
            return Ok(());
        }
        l.authority = sender.into();
        l.epoch = p.epoch.clone();
    }
    if l.epoch != p.epoch || (sender != l.authority && !l.invited.contains(sender)) {
        return Ok(());
    }
    let owner = c.config.owner.slack_user.as_str();
    match p.body {
        Body::Hello if sender == l.authority => {
            if l.group.is_none() && c.u.jobs_running(c.thread)? {
                // This daemon can finish the handshake even after the starter stops retrying.
                l.waiting_for_jobs = true;
                return l.clock(c);
            }
            l.waiting_for_jobs = false;
            if l.group.is_none() {
                if !l.pending.values().any(|p| matches!(p.body, Body::Ready)) {
                    l.send(c, sender, Body::Ready)?;
                }
                // Ready already confirms Hello and has its own retry.
                return l.clock(c);
            }
        }
        Body::Ready if owner == l.authority && l.invited.contains(sender) => {
            if l.group.as_ref().is_none_or(|g| !g.closed) && l.ready.insert(sender.into()) {
                l.deadlines.remove(sender);
                l.unavailable.remove(sender);
                l.pending
                    .retain(|_, p| !(p.to == sender && matches!(p.body, Body::Hello)));
                if l.group.is_some() {
                    l.refresh_roster(c)?;
                } else {
                    activate(c, &mut l)?;
                }
            }
        }
        Body::Snapshot { group: g, ready } if sender == l.authority && owner != l.authority => {
            if l.group.as_ref().is_none_or(|old| old.version <= g.version) {
                l.ready = ready;
            }
            if l.group.as_ref().is_none_or(|old| old.version < g.version) {
                l.update(c, g)?;
            }
        }
        Body::Request { version, action } if owner == l.authority && l.ready.contains(sender) => {
            // An older manager can send an ordinary close after reviews arrive.
            // PR trackers require the verified merge action from the manager host.
            let ordinary_pr_close = matches!(action, Action::Close { .. })
                && l.group.is_some()
                && manager::tracked_links(&mut l, c.u, c.thread, &view.root_ts, None)?
                    .iter()
                    .any(|url| manager::is_pull_url(url));
            let Some(g) = &l.group else { return Ok(()) };
            let receipt = format!("{sender}:{}", p.id);
            let accepted = if let Some(previous) = l.receipts.get(&receipt) {
                *previous
            } else if g.version == version && !ordinary_pr_close {
                if let Ok(next) = verify(g, sender, false, &l.ready, &action) {
                    l.update_with_result(c, next, Some(sender))?;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            l.receipts.insert(receipt, accepted);
            queue(
                c,
                &Packet {
                    id: uuid::Uuid::new_v4().to_string(),
                    to: sender.into(),
                    thread: c.thread.into(),
                    epoch: l.epoch.clone(),
                    body: Body::Result {
                        request: p.id,
                        accepted,
                        group: l.group.clone().unwrap(),
                    },
                },
            )?;
            return l.clock(c);
        }
        Body::Result {
            request,
            accepted,
            group,
        } if sender == l.authority => {
            if l.pending
                .get(&request)
                .is_some_and(|p| p.to == sender && matches!(p.body, Body::Request { .. }))
            {
                l.pending.remove(&request);
                if l.group
                    .as_ref()
                    .is_none_or(|old| old.version < group.version)
                {
                    l.update(c, group)?;
                }
                if let Some(g) = l
                    .group
                    .as_ref()
                    .filter(|g| !g.actions_for(owner).is_empty())
                {
                    wake(c, g, false, BTreeMap::new())?;
                }
                if !accepted {
                    c.u.note(
                        "role_transition_superseded",
                        &json!({"thread":c.thread,"request":request}).to_string(),
                        c.now,
                    )?;
                }
            }
            return l.clock(c);
        }
        Body::Ack(id) => {
            if l.pending
                .get(&id)
                .is_some_and(|req| req.to == sender && !matches!(req.body, Body::Request { .. }))
            {
                l.pending.remove(&id);
            }
            return l.clock(c);
        }
        _ => return Ok(()),
    }
    queue(
        c,
        &Packet {
            id: uuid::Uuid::new_v4().to_string(),
            to: sender.into(),
            thread: c.thread.into(),
            epoch: l.epoch.clone(),
            body: Body::Ack(p.id),
        },
    )?;
    l.clock(c)
}

pub(crate) fn private_notice(p: &fridica_core::delivery::Post) -> bool {
    p.kind == "notice" && p.meta.as_ref().is_some_and(|v| v["kind"] == "role_dm")
}

pub(crate) fn deliverable(u: &mut dyn Unit, post: &fridica_core::delivery::Post) -> Result<bool> {
    let packet: Packet = serde_json::from_str(&post.text)?;
    let Some(thread) = u.thread(&post.session_id)? else {
        return Ok(false);
    };
    let l = Local::load(u, &post.session_id)?;
    Ok(thread.control == "active"
        && thread.driver != "external"
        && packet.thread == post.session_id
        && packet.to == post.channel
        && l.epoch == packet.epoch
        && match packet.body {
            Body::Hello => {
                l.invited.contains(&packet.to)
                    && !l.ready.contains(&packet.to)
                    && l.group.as_ref().is_none_or(|g| !g.closed)
            }
            Body::Result { .. } => l.ready.contains(&packet.to),
            Body::Snapshot { .. } => {
                l.ready.contains(&packet.to) && l.pending.contains_key(&packet.id)
            }
            Body::Request { .. } | Body::Ready => {
                packet.to == l.authority && l.pending.contains_key(&packet.id)
            }
            Body::Ack(_) => packet.to == l.authority || l.invited.contains(&packet.to),
        })
}

/// Seal the delivery ledger without inserting a private control into channel message history.
pub(crate) fn confirm_delivery(
    u: &mut dyn Unit,
    claim: &fridica_core::delivery::ClaimedPost,
    call: i64,
    reference: &str,
    now: f64,
) -> Result<fridica_core::store::PostOutcome> {
    use fridica_core::{delivery::DeliveryOutcome, store::PostOutcome};
    let raw = DeliveryOutcome::Sent {
        reference: reference.into(),
    };
    let current = u.thread_posts(&claim.post.session_id)?.iter().any(|row| {
        row.id == claim.id && row.state == "sending" && row.attempts == i64::from(claim.attempt)
    });
    if !current {
        u.record(
            "delivery_late",
            now,
            &json!({"claim":claim,"result":raw}).to_string(),
            true,
        )?;
        return Ok(PostOutcome::Stale);
    }
    u.confirm_post(claim.id, reference, now)?;
    u.complete(call, true)?;
    let event = json!({
        "outbox_id":claim.id, "attempt":claim.attempt,
        "result":{"outcome":"sent","reference":reference}, "raw_result":raw
    });
    u.record("delivery", now, &event.to_string(), true)?;
    Ok(PostOutcome::Sent)
}

#[cfg(test)]
mod transport_tests {
    use super::*;

    #[test]
    fn one_slack_event_round_trips_small_and_maximum_role_packets() {
        for size in [100, SECTION_LEN, 4000, MAX_PACKET_BYTES] {
            let packet = format!(r#"{{"evidence":"{}"}}"#, "x".repeat(size - 15));
            let event = slack_message("DPAIR", &packet, "Group action accepted");
            assert!(event["blocks"][1]["text"]["text"]
                .as_str()
                .unwrap()
                .starts_with(r#"{"evidence":"#));
            assert_eq!(packet_bytes(&event).unwrap(), packet.as_bytes());
        }
        let packet = format!("{}🪐<@U123> & <tag>", "a".repeat(SECTION_LEN - 1));
        let event = slack_message("DPAIR", &packet, "Requested group action");
        assert_eq!(packet_bytes(&event).unwrap(), packet.as_bytes());
    }

    #[test]
    fn accepts_pending_legacy_blocks() {
        let event = json!({"text": BLOCK_MESSAGE, "blocks": [
            {"type":"section","text":{"type":"plain_text","text":"aGVs"}},
            {"type":"section","text":{"type":"plain_text","text":"bG8"}}
        ]});
        assert_eq!(packet_bytes(&event).unwrap(), b"hello");
    }

    #[test]
    fn reject_malformed_and_oversized_block_packets() {
        let mut event = slack_message("DPAIR", &"a".repeat(MAX_PACKET_BYTES), "Update");
        event["blocks"][0]["text"]["type"] = json!("mrkdwn");
        assert!(packet_bytes(&event).is_none());
        assert!(packet_bytes(&slack_message(
            "DPAIR",
            &"a".repeat(MAX_PACKET_BYTES + 1),
            "Update"
        ))
        .is_none());
    }
}
