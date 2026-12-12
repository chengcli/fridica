//! Normalize authenticated Lark events, without granting users owner controls.
use super::{id, Settings};
use crate::attention::Message;
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) fn instruction<'a>(settings: &Settings, message: &'a Message) -> Option<&'a str> {
    let text = message.text.trim_start();
    let mention = format!("<@{}>", settings.bot_open_id);
    let text = text.strip_prefix(&mention).unwrap_or(text).trim_start();
    let rest = text.strip_prefix("!f")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// Numeric ordering key for the legacy store, with a stable message-ID suffix
/// to distinguish messages created in the same millisecond. Thread roots keep
/// their native om_ message IDs, which the delivery adapter uses for replies.
pub fn timestamp(milliseconds: &str, message_id: &str) -> Result<String> {
    let ms: u64 = milliseconds.parse().context("invalid Lark message time")?;
    ensure!(ms > 0 && ms <= 253402300799999, "invalid Lark message time");
    let hash = Sha256::digest(message_id.as_bytes());
    let suffix = u64::from_be_bytes(hash[..8].try_into().unwrap());
    Ok(format!("{}.{:03}{suffix:020}", ms / 1000, ms % 1000))
}

/// Why a message is being read. Only intake can start work; context is linked
/// conversation shown to the model, which includes this bot's own replies.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    Intake,
    Context,
}

pub fn normalize(settings: &Settings, payload: &Value) -> Result<Option<Message>> {
    parse(settings, payload, Purpose::Intake)
}

pub(crate) fn parse(
    settings: &Settings,
    payload: &Value,
    purpose: Purpose,
) -> Result<Option<Message>> {
    if payload["header"]["event_type"] != "im.message.receive_v1" {
        return Ok(None);
    }
    ensure!(
        payload["header"]["app_id"] == settings.app_id,
        "Lark event belongs to another app"
    );
    let event = &payload["event"];
    let m = &event["message"];
    let channel = m["chat_id"].as_str().context("missing Lark chat ID")?;
    // Bot echoes and messages from unconfigured chats never enter the runtime.
    if !settings.chats.iter().any(|c| c == channel)
        || !matches!(
            event["sender"]["sender_type"].as_str(),
            Some("user" | "app" | "bot")
        )
    {
        return Ok(None);
    }
    let sender = event["sender"]["sender_id"]["open_id"]
        .as_str()
        .context("missing Lark sender")?;
    ensure!(id(sender, "ou_"), "invalid Lark sender");
    let own = sender == settings.bot_open_id;
    let generated = event["sender"]["sender_type"] != "user";
    let peer = settings.peers.iter().any(|p| p.open_id == sender);
    let admitted = match purpose {
        Purpose::Intake => {
            !own && (!generated
                || (peer
                    && m["mentions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|v| v["id"]["open_id"] == settings.bot_open_id)))
        }
        // Unknown bots stay out of context too; only identities we configured.
        Purpose::Context => !generated || own || peer,
    };
    if !admitted {
        return Ok(None);
    }
    let message_id = m["message_id"]
        .as_str()
        .context("missing Lark message ID")?;
    ensure!(id(message_id, "om_"), "invalid Lark message ID");
    let root = m["root_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(message_id);
    ensure!(id(root, "om_"), "invalid Lark root ID");
    let content: Value =
        serde_json::from_str(m["content"].as_str().context("missing Lark content")?)?;
    let Some((mut text, attachments)) = super::content::decode(
        m["message_type"].as_str().unwrap_or_default(),
        &content,
        channel,
        message_id,
    ) else {
        return Ok(None);
    };
    ensure!(text.len() <= 128 * 1024, "Lark text too large");
    if let Some(mentions) = m["mentions"].as_array() {
        for mention in mentions {
            if let (Some(key), Some(open_id)) =
                (mention["key"].as_str(), mention["id"]["open_id"].as_str())
            {
                if !key.is_empty() && id(open_id, "ou_") {
                    text = text.replace(key, &format!("<@{open_id}>"));
                }
            }
        }
    }
    // Private messages address the bot implicitly. Group follow-ups should @bot
    // when the app is only granted the group-at-message subscription.
    if purpose == Purpose::Intake && m["chat_type"] == "p2p" {
        text = format!("<@{}> {text}", settings.bot_open_id);
    }
    let meta = if generated {
        Some(super::peers::decode(
            settings, sender, channel, root, &mut text,
        ))
    } else {
        None
    };
    Ok(Some(Message {
        event_id: format!("lark:{message_id}"),
        workspace: settings.app_id.clone(),
        channel: channel.into(),
        ts: timestamp(
            m["create_time"]
                .as_str()
                .context("missing Lark message time")?,
            message_id,
        )?,
        thread_ts: Some(root.into()),
        sender: sender.into(),
        text,
        files: attachments.iter().map(|a| a["name"].clone()).collect(),
        source: if generated { "lark_peer" } else { "lark" }.into(),
        meta,
        attachments,
    }))
}
