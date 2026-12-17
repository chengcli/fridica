//! Bounded chat/thread history, normalized through the same event interface.
use super::{
    client::Client,
    ingress::{self, Purpose},
};
use crate::attention::Message;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

impl Client {
    pub async fn joined_chats(&self) -> Result<Vec<crate::slack::discovery::Channel>> {
        let mut groups = BTreeMap::new();
        let mut cursor = String::new();
        for _ in 0..10 {
            let mut query = vec![("page_size", "100")];
            if !cursor.is_empty() {
                query.push(("page_token", &cursor));
            }
            let data = self.get_json("/open-apis/im/v1/chats", &query).await?;
            for chat in data["data"]["items"]
                .as_array()
                .context("missing Lark chats")?
            {
                if let (Some(id), Some(name)) = (
                    chat["chat_id"].as_str().filter(|s| super::id(s, "oc_")),
                    chat["name"].as_str(),
                ) {
                    groups.insert(id.to_owned(), name.to_owned());
                }
            }
            if data["data"]["has_more"] != true {
                return Ok(groups
                    .into_iter()
                    .map(|(id, name)| crate::slack::discovery::Channel { id, name })
                    .collect());
            }
            cursor = data["data"]["page_token"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4096)
                .context("missing Lark chat cursor")?
                .into();
        }
        anyhow::bail!("Lark chat discovery exceeded page limit; use explicit chat IDs")
    }
    pub async fn names(&self) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>)> {
        let mut chats = BTreeMap::new();
        let mut users = BTreeMap::new();
        for chat in &self.settings.chats {
            let data = self
                .get_json(&format!("/open-apis/im/v1/chats/{chat}"), &[])
                .await?;
            if let Some(name) = data["data"]["name"].as_str() {
                chats.insert(chat.clone(), name.chars().take(200).collect());
            }
            let mut cursor = String::new();
            for _ in 0..10 {
                let mut query = vec![("member_id_type", "open_id"), ("page_size", "100")];
                if !cursor.is_empty() {
                    query.push(("page_token", &cursor));
                }
                let data = self
                    .get_json(&format!("/open-apis/im/v1/chats/{chat}/members"), &query)
                    .await?;
                for member in data["data"]["items"].as_array().into_iter().flatten() {
                    if let (Some(id), Some(name)) = (
                        member["member_id"].as_str().filter(|s| super::id(s, "ou_")),
                        member["name"].as_str(),
                    ) {
                        if users.len() < 5000 {
                            users.insert(id.into(), name.chars().take(200).collect());
                        }
                    }
                }
                if data["data"]["has_more"] != true {
                    break;
                }
                cursor = data["data"]["page_token"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 4096)
                    .context("missing Lark member cursor")?
                    .into();
            }
        }
        Ok((chats, users))
    }
    /// Message reads carry no chat type; only chat info marks a private chat.
    pub(crate) async fn private_chat(&self, chat: &str) -> Result<bool> {
        ensure!(super::id(chat, "oc_"), "invalid Lark chat");
        let data = self
            .get_json(&format!("/open-apis/im/v1/chats/{chat}"), &[])
            .await?;
        Ok(data["data"]["chat_mode"] == "p2p")
    }
    /// Doctor's `im:chat:read` probe: read every configured chat's mode, as
    /// catch-up does. Returns how many configured chats are private.
    pub(crate) async fn private_chats(&self) -> Result<usize> {
        let mut private = 0;
        for chat in &self.settings.chats {
            let mode = self.private_chat(chat).await;
            private += usize::from(mode.with_context(|| format!("chat info for {chat}"))?);
        }
        Ok(private)
    }
    /// Normalize one history item. `Intake` replays missed events and keeps the
    /// live event gates; `Context` reads a linked conversation, including this
    /// bot's own replies, which can never be a peer. History items carry no chat
    /// type, so `private` (the chat's verified `chat_mode`) gives replayed private
    /// messages the implicit @bot that live ones get; `Context` ignores it.
    pub(crate) fn history_message(
        &self,
        item: &Value,
        chat: &str,
        purpose: Purpose,
        private: bool,
    ) -> Result<Option<Message>> {
        if item["deleted"] == true || item["chat_id"] != chat {
            return Ok(None);
        }
        let sender = &item["sender"];
        let generated = matches!(sender["sender_type"].as_str(), Some("app" | "bot"));
        let is = |app_id: &str, open_id: &str| {
            (sender["id_type"] == "app_id" && sender["id"] == app_id)
                || (sender["id_type"] == "open_id" && sender["id"] == open_id)
        };
        let open_id = if generated {
            if is(&self.settings.app_id, &self.settings.bot_open_id) {
                self.settings.bot_open_id.as_str()
            } else if let Some(peer) = self
                .settings
                .peers
                .iter()
                .find(|p| is(&p.app_id, &p.open_id))
            {
                peer.open_id.as_str()
            } else {
                return Ok(None);
            }
        } else {
            if sender["sender_type"] != "user" {
                return Ok(None);
            }
            ensure!(
                sender["id_type"] == "open_id",
                "Lark history sender must use open_id"
            );
            sender["id"].as_str().context("missing Lark sender")?
        };
        let payload = json!({"header":{"app_id":self.settings.app_id,"event_type":"im.message.receive_v1"},"event":{
            "sender":{"sender_type":if generated {"app"} else {"user"},"sender_id":{"open_id":open_id}},
            "message":{"message_id":item["message_id"],"root_id":item["root_id"],"chat_id":chat,
                "chat_type":if private {"p2p"} else {"group"},"message_type":item["msg_type"],"content":item["body"]["content"],
                "create_time":item["create_time"],"mentions":item["mentions"].as_array().into_iter().flatten().map(|m| json!({"key":m["key"],"id":{"open_id":m["id"]}})).collect::<Vec<_>>()}}});
        let mut message = ingress::parse(&self.settings, &payload, purpose)?;
        if let Some(message) = &mut message {
            message.source = "lark_history".into();
        }
        Ok(message)
    }
    pub(crate) async fn pages(
        &self,
        kind: &str,
        container: &str,
        since: f64,
        budget: &mut usize,
    ) -> Result<(Vec<Value>, bool)> {
        let mut items = vec![];
        let mut cursor = String::new();
        let start = format!("{}", since.floor().max(0.) as u64);
        let mut seen = BTreeSet::new();
        for _ in 0..10 {
            let mut query = vec![
                ("container_id_type", kind),
                ("container_id", container),
                ("page_size", "50"),
                ("sort_type", "ByCreateTimeAsc"),
            ];
            if kind == "chat" {
                query.push(("start_time", &start));
            }
            if !cursor.is_empty() {
                query.push(("page_token", &cursor));
            }
            let data = self.get_json("/open-apis/im/v1/messages", &query).await?;
            *budget += serde_json::to_vec(&data)?.len();
            ensure!(*budget <= 32 * 1024 * 1024, "Lark history budget exceeded");
            items.extend(
                data["data"]["items"]
                    .as_array()
                    .context("missing Lark history items")?
                    .iter()
                    .cloned(),
            );
            if data["data"]["has_more"] != true {
                return Ok((items, true));
            }
            cursor = data["data"]["page_token"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4096)
                .context("missing Lark history cursor")?
                .to_owned();
            ensure!(seen.insert(cursor.clone()), "repeated Lark history cursor");
        }
        Ok((items, false))
    }
    pub async fn history(
        &self,
        chat: &str,
        since: f64,
        roots: &[String],
    ) -> Result<(Vec<Message>, bool)> {
        ensure!(
            self.settings.chats.iter().any(|c| c == chat) && since.is_finite() && since >= 0.,
            "Lark history outside scope"
        );
        // Fails the pass rather than guessing: catch-up then retries without
        // advancing the watermark, so a missed private task is not lost.
        let private = self.private_chat(chat).await?;
        let mut budget = 0;
        let (mut items, mut complete) = self.pages("chat", chat, since, &mut budget).await?;
        let mut threads: BTreeSet<String> = items
            .iter()
            .filter_map(|m| m["thread_id"].as_str())
            .filter(|s| super::id(s, "omt_"))
            .map(str::to_owned)
            .collect();
        // A quiet root may be older than this history page but have new replies.
        for root in roots.iter().take(50) {
            ensure!(super::id(root, "om_"), "invalid Lark root");
            let data = self
                .get_json(&format!("/open-apis/im/v1/messages/{root}"), &[])
                .await?;
            let item = &data["data"]["items"][0];
            if item["chat_id"] == chat {
                if let Some(thread) = item["thread_id"].as_str().filter(|s| super::id(s, "omt_")) {
                    threads.insert(thread.into());
                }
            }
        }
        if roots.len() > 50 || threads.len() > 50 {
            complete = false;
        }
        for thread in threads.into_iter().take(50) {
            let (replies, whole) = self.pages("thread", &thread, since, &mut budget).await?;
            complete &= whole;
            items.extend(replies);
        }
        let mut messages = BTreeMap::new();
        for item in items {
            if let Some(message) = self.history_message(&item, chat, Purpose::Intake, private)? {
                if message.ts.parse::<f64>()? >= since {
                    messages.insert((message.ts.clone(), message.event_id.clone()), message);
                }
            }
        }
        Ok((messages.into_values().collect(), complete))
    }
}
