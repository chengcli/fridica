//! Durable Socket Mode intake. Call only from an authenticated Slack connection;
//! this does not authenticate arbitrary HTTP requests.
use super::ingress::normalize;
use crate::{
    attention,
    config::Config,
    core::time::{Clock, Identifiers},
    store::Shared,
};
use anyhow::{bail, Result};
use fridica_core::store::Store as _;
pub use fridica_slack::Acknowledgement;
use fridica_slack::{socket::Refused, BoxFuture, Intake};
use serde_json::json;
use std::sync::Arc;

#[derive(Clone)]
pub struct Receiver {
    pub(crate) observe_only: bool,
    pub(crate) store: Shared,
    pub(crate) config: Arc<Config>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) ids: Arc<dyn Identifiers>,
}
impl Receiver {
    pub fn new(
        store: Shared,
        config: Arc<Config>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn Identifiers>,
    ) -> Self {
        Self {
            observe_only: false,
            store,
            config,
            clock,
            ids,
        }
    }
    /// An acknowledgement becomes available only after the transaction commits.
    /// Transport loss after commit is safe: a repeated envelope is deduplicated
    /// by event ID and workspace/channel/timestamp, independently of envelope ID.
    pub async fn receive(&self, bytes: &[u8]) -> Result<Option<Acknowledgement>> {
        let fridica_slack::ingress::Envelope {
            kind,
            id,
            value: envelope,
        } = fridica_slack::ingress::envelope(bytes)?;
        let kind = kind.as_str();
        if matches!(kind, "hello" | "disconnect") {
            return Ok(None);
        }
        let payload = &envelope["payload"];
        let scoped = self.scoped(payload);
        let message = (kind == "events_api" && scoped)
            .then(|| normalize(payload, "socket"))
            .flatten();
        let instruction = message
            .as_ref()
            .and_then(|msg| self.owner_instruction(msg, &payload["event"]));
        let dropped_instruction = message
            .as_ref()
            .filter(|_| instruction.is_none())
            .and_then(|msg| self.dropped_instruction(msg, &payload["event"]));
        let dropped = kind == "events_api"
            && scoped
            && message.is_none()
            && payload["event"]["type"] == "message"
            && payload["event"]["text"]
                .as_str()
                .is_some_and(|s| s.contains(&format!("<@{}>", self.config.owner.slack_user)));
        let now = self.clock.now();
        if !now.is_finite() {
            bail!("invalid receive time");
        }
        let config = self.config.clone();
        let obligation = self.ids.next("obligation");
        // Only supported in-scope event callbacks retain full content. Other
        // envelope types can contain verification tokens and are never controls.
        let record = if kind == "events_api" && scoped {
            json!({"envelope":envelope,"normalized":message,"dropped_mention":dropped})
        } else {
            json!({"envelope_id":id,"type":kind,"ignored":true})
        };
        self.store.transact(move |u| {
            u.record("slack_envelope",now,&record.to_string(),true)?;
            if let Some(message) = message {
                let route = instruction.map_or(attention::Intake::Message, attention::Intake::OwnerInstruction);
                let notice = dropped_instruction.map(|reason| (reason, message.clone()));
                attention::intake_tx(u,message,&config.owner.slack_user,now,config.attention.mention_grace,&obligation,route)?;
                if let Some((reason, msg)) = notice {
                    dropped_notice(u, &msg, reason, now)?;
                }
            }
            if dropped {
                u.note("slack_dropped_mention",&json!({"event_id":record["envelope"]["payload"]["event_id"],"reason":"unsupported_message"}).to_string(),now)?;
            }
            Ok(())
        }).await?;
        Ok(Some(Acknowledgement { envelope_id: id }))
    }
    pub(crate) fn owner_instruction(
        &self,
        msg: &attention::Message,
        event: &serde_json::Value,
    ) -> Option<String> {
        if self.observe_only
            || msg.sender != self.config.owner.slack_user
            || !event["bot_id"].is_null()
            || !event["app_id"].is_null()
            || !event["edited"].is_null()
            || !event["metadata"].is_null()
        {
            return None;
        }
        let body = msg.instruction_body()?;
        (1..=4000)
            .contains(&body.chars().count())
            .then(|| body.to_owned())
    }
    /// Why an owner's `!f` post is not taken as an instruction, when the
    /// owner would not otherwise know: it came through an app (such as an
    /// assistant's Slack connector), from a bot, or as an edit. Fridica's own
    /// posts (metadata) and observe-only mode are not reported.
    pub(crate) fn dropped_instruction(
        &self,
        msg: &attention::Message,
        event: &serde_json::Value,
    ) -> Option<&'static str> {
        if self.observe_only
            || msg.sender != self.config.owner.slack_user
            || !event["metadata"].is_null()
            || msg.instruction_body().is_none()
        {
            return None;
        }
        if !event["app_id"].is_null() {
            Some("sent through an app")
        } else if !event["bot_id"].is_null() {
            Some("sent by a bot")
        } else if !event["edited"].is_null() {
            Some("edited")
        } else {
            None
        }
    }
    pub(crate) fn scoped(&self, payload: &serde_json::Value) -> bool {
        payload["team_id"] == self.config.slack.workspace
            && payload["event"]["channel"]
                .as_str()
                .is_some_and(|c| self.config.slack.channels.iter().any(|v| v == c))
    }
}
impl Intake for Receiver {
    fn receive<'a>(
        &'a self,
        envelope: &'a [u8],
    ) -> BoxFuture<'a, std::result::Result<Option<Acknowledgement>, Refused>> {
        Box::pin(async move { Receiver::receive(self, envelope).await.map_err(|_| Refused) })
    }
}

/// Tell the owner, once per post, that a `!f` was only observed.
fn dropped_notice(
    u: &mut dyn fridica_core::store::Unit,
    msg: &attention::Message,
    reason: &str,
    now: f64,
) -> anyhow::Result<()> {
    let session = msg.session_id();
    let key = format!("instruction-dropped:{}", msg.ts);
    // A redelivered envelope is reported once.
    if u.post_queued(&session, &key)? {
        return Ok(());
    }
    u.note(
        "slack_instruction_dropped",
        &json!({"event_id":msg.event_id,"session":session,"reason":reason}).to_string(),
        now,
    )?;
    if !u.thread_active(&session)? {
        return Ok(());
    }
    let thread_ts = Some(msg.thread_ts.clone().unwrap_or_else(|| msg.ts.clone()));
    u.queue_post(
        &crate::core::delivery::Post {
            text: format!(
                "That `!f` was not taken as an owner instruction because it was {reason}; it was only read as a message. Type it directly in Slack to instruct me."
            ),
            ..crate::threads::posts::post(key, &session, "notice", &msg.channel, thread_ts)
        },
        now,
    )?;
    Ok(())
}
