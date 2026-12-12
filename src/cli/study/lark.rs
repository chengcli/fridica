//! Opt-in study replies reuse the private grant and durable receipt protocol.
//! Lark uses the application bot, and only an explicitly configured private chat.
use super::*;
use crate::core::delivery::{ClaimedPost, Delivery, DeliveryOutcome, Post};

pub(super) struct Lark(crate::lark::client::Client);
impl Lark {
    pub(super) fn new(config: &Config) -> Result<Self> {
        let settings = config.lark.clone().context("missing Lark configuration")?;
        let secret = crate::lark::secret(&settings, |key| std::env::var(key).ok())?;
        Ok(Self(crate::lark::client::Client::new(settings, secret)?))
    }
    fn route(&self, g: &Grant) -> Result<()> {
        let s = &self.0.settings;
        ensure!(
            s.app_id == g.team
                && s.admin_open_id.as_deref() == Some(g.owner.as_str())
                && s.chats.contains(&g.channel)
                && g.sender != s.bot_open_id,
            "study grant outside configured Lark route"
        );
        g.validate(&s.app_id, g.owner.as_str())
    }
}
fn question(item: &Value, g: &Grant) -> Option<Value> {
    // The chat itself was verified private in `page`; message items have no chat type.
    if item["chat_id"] != g.channel
        || item["sender"]["sender_type"] != "user"
        || item["sender"]["id_type"] != "open_id"
        || item["sender"]["id"] != g.sender
        || item["deleted"] == true
        || item["updated"] == true
        || item["msg_type"] != "text"
    {
        return None;
    }
    let body: Value = serde_json::from_str(item["body"]["content"].as_str()?).ok()?;
    let root = item["root_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(item["message_id"].as_str()?);
    Some(
        json!({"type":"message","user":g.sender,"ts":item["message_id"],"thread_ts":root,"text":body["text"]}),
    )
}
impl StudyApi for Lark {
    async fn identity(&self, g: &Grant) -> Result<()> {
        self.route(g)?;
        self.0.validate().await
    }
    async fn page(&self, g: &Grant, cursor: &str) -> Result<Value> {
        self.route(g)?;
        ensure!(cursor.is_empty(), "unexpected study cursor");
        ensure!(
            self.0.private_chat(&g.channel).await?,
            "study requires the granted private Lark chat"
        );
        let data = self
            .0
            .get_json(&format!("/open-apis/im/v1/messages/{}", g.root_ts), &[])
            .await?;
        let root = &data["data"]["items"][0];
        ensure!(
            root["message_id"] == g.root_ts
                && root["chat_id"] == g.channel
                && root["deleted"] != true,
            "study requires the granted private Lark thread"
        );
        let mut items = vec![root.clone()];
        if let Some(thread) = root["thread_id"]
            .as_str()
            .filter(|s| crate::lark::id(s, "omt_"))
        {
            let (replies, complete) = self.0.pages("thread", thread, 0., &mut 0).await?;
            ensure!(complete, "study thread exceeds read limit");
            items.extend(replies.into_iter().filter(|m| m["message_id"] != g.root_ts));
        }
        Ok(
            json!({"messages":items.iter().filter_map(|m|question(m,g)).collect::<Vec<_>>(),"has_more":false}),
        )
    }
    async fn post(&self, g: &Grant, text: &str) -> Result<String> {
        self.route(g)?;
        let outcome = self
            .0
            .send(ClaimedPost {
                id: 0,
                attempt: 1,
                post: Post {
                    idem_key: uuid::Uuid::new_v4().to_string(),
                    session_id: format!("{}:{}:{}", g.team, g.channel, g.root_ts),
                    kind: "reply".into(),
                    channel: g.channel.clone(),
                    thread_ts: Some(g.root_ts.clone()),
                    text: format!("Written by Fridica (AI assistant):\n{text}"),
                    meta: None,
                    filename: String::new(),
                    blob: None,
                    after: String::new(),
                },
            })
            .await;
        match outcome {
            DeliveryOutcome::Sent { reference } => Ok(reference),
            DeliveryOutcome::RateLimited { retry_after } => {
                Err(Temporary(retry_after.max(60.).min(86400.) as u64, true).into())
            }
            _ => bail!("Lark study delivery was not confirmed; receipt retained"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn study_only_reads_unedited_human_text_in_the_granted_private_chat() {
        let g:Grant = serde_json::from_value(json!({"team":"cli_app","owner":"ou_admin","sender":"ou_sender","channel":"oc_private","root_ts":"om_root","expires_at":"2099-01-01T00:00:00Z","questions":["Ready?"]})).unwrap();
        // Shape of a GET /im/v1/messages item: it carries no chat_type field.
        let m = json!({"chat_id":"oc_private","message_id":"om_root","msg_type":"text","sender":{"sender_type":"user","id_type":"open_id","id":"ou_sender"},"body":{"content":"{\"text\":\"Ready?\"}"}});
        assert!(g.question(&question(&m, &g).unwrap()).is_some());
        for (field, value) in [
            ("chat_id", json!("oc_other")),
            ("updated", json!(true)),
            ("deleted", json!(true)),
        ] {
            let mut wrong = m.clone();
            wrong[field] = value;
            assert!(question(&wrong, &g).is_none());
        }
    }
}
