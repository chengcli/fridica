//! Send coordination controls to thread-authorized one-to-one conversations.
use super::web::Failure;
use crate::{
    config::{loader::slack_id, Config},
    core::{delivery::ClaimedPost, ids::ThreadId},
    threads::group::wire::{Packet, PREFIX},
};
use base64::Engine;
use serde_json::{json, Value};
pub(super) struct Private {
    token: String,
    http: reqwest::Client,
    slack: crate::config::schema::Slack,
}
impl Private {
    pub(super) fn new(token: String, config: &Config) -> Result<Self, Failure> {
        Ok(Self {
            token,
            slack: config.slack.clone(),
            http: reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .map_err(|_| Failure::Configuration)?,
        })
    }
    async fn call(&self, method: &str, body: Value) -> Result<Value, Failure> {
        let mut response = self
            .http
            .post(format!("https://slack.com/api/{method}"))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .map_err(|_| Failure::Connection)?;
        if response.status().as_u16() == 429 {
            return Err(Failure::RateLimited {
                retry_after: response
                    .headers()
                    .get("retry-after")
                    .and_then(|s| s.to_str().ok()?.parse::<u32>().ok())
                    .unwrap_or(60)
                    .into(),
            });
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Connection)? {
            if bytes.len() + chunk.len() > 65536 {
                return Err(Failure::ResponseLimit);
            }
            bytes.extend_from_slice(&chunk);
        }
        let data: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidResponse)?;
        if data["ok"] != true {
            return Err(Failure::Rejected {
                code: "coordination_dm_refused".into(),
            });
        }
        Ok(data)
    }
    pub(super) async fn send(
        &self,
        scope: &fridica_slack::Scope,
        claim: ClaimedPost,
    ) -> Result<String, Failure> {
        let p = claim.post;
        let packet: Packet = serde_json::from_str(&p.text).map_err(|_| Failure::Configuration)?;
        let thread = p
            .session_id
            .parse::<ThreadId>()
            .map_err(|_| Failure::Scope)?;
        if packet.thread != p.session_id
            || thread.workspace.0 != scope.workspace
            || packet.to != p.channel
            || packet.to == scope.owner
            || !scope.channel(&thread.channel.0)
            || !self.slack.may_delegate(&thread.channel.0)
            || !slack_id(&packet.to, "UW")
        {
            return Err(Failure::Scope);
        }
        let data = self
            .call("conversations.open", json!({"users":packet.to}))
            .await?;
        let channel = data["channel"]["id"]
            .as_str()
            .filter(|s| slack_id(s, "D"))
            .ok_or(Failure::InvalidResponse)?;
        let text = format!(
            "{PREFIX}{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(p.text)
        );
        let message = json!({
            "channel": channel,
            "text": text,
            "mrkdwn": false,
            "unfurl_links": false,
            "unfurl_media": false
        });
        let sent = self.call("chat.postMessage", message).await?;
        if sent["channel"] != channel || !sent["ts"].as_str().is_some_and(super::ingress::timestamp)
        {
            return Err(Failure::InvalidResponse);
        }
        // A DM timestamp is not a message in the originating public thread.
        Ok(sent["ts"].as_str().unwrap().into())
    }
}
