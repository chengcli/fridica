//! Native message references use IDs, never a URL as a credential destination.
use super::client::Client;
use crate::{
    core::delivery::AdapterFuture,
    slack::links::{Entry, Failure, Link, Reader, REPLY_LIMIT},
};
use std::sync::LazyLock;

pub fn references(text: &str) -> Vec<Link> {
    static REF: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\blark:(oc_[A-Za-z0-9_]+):(om_[A-Za-z0-9_]+)\b").unwrap()
    });
    let mut seen = std::collections::BTreeSet::new();
    REF.captures_iter(text)
        .filter(|m| seen.insert(m[0].to_owned()))
        .take(crate::slack::links::LINK_LIMIT)
        .map(|m| Link {
            link: m[0].into(),
            channel: m[1].into(),
            ts: m[2].into(),
            root: None,
        })
        .collect()
}
impl Reader for Client {
    fn fetch(&self, link: Link) -> AdapterFuture<'_, Result<Vec<Entry>, Failure>> {
        Box::pin(async move {
            if !self.settings.chats.contains(&link.channel) || !super::id(&link.ts, "om_") {
                return Err(Failure::Unavailable);
            }
            let data = self
                .get_json(&format!("/open-apis/im/v1/messages/{}", link.ts), &[])
                .await
                .map_err(|_| Failure::Unavailable)?;
            let item = &data["data"]["items"][0];
            if item["chat_id"] != link.channel || item["message_id"] != link.ts {
                return Err(Failure::Unavailable);
            }
            let mut items = vec![item.clone()];
            if let Some(thread) = item["thread_id"].as_str().filter(|s| super::id(s, "omt_")) {
                let (replies, _) = self
                    .pages("thread", thread, 0., &mut 0)
                    .await
                    .map_err(|_| Failure::Unavailable)?;
                items.extend(replies.into_iter().filter(|m| m["message_id"] != link.ts));
            }
            let mut entries = vec![];
            for item in items.into_iter().take(REPLY_LIMIT) {
                if let Some(message) = self
                    .history_message(
                        &item,
                        &link.channel,
                        super::ingress::Purpose::Context,
                        false,
                    )
                    .map_err(|_| Failure::Unavailable)?
                {
                    entries.push(Entry {
                        sender: message.sender,
                        text: message.text,
                        ts: message.ts,
                    });
                }
            }
            Ok(entries)
        })
    }
}
