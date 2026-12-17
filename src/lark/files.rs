use super::client::Client;
use crate::{
    core::delivery::AdapterFuture,
    slack::files::{Download, Downloader, Failure, FILE_LIMIT},
};
use std::{io::Write, path::PathBuf, sync::atomic::Ordering};

impl Client {
    async fn resource(&self, reference: &str) -> Result<reqwest::Response, Failure> {
        if !self.validated.load(Ordering::Acquire) {
            return Err(Failure::NotValidated);
        }
        let parts: Vec<_> = reference.split(':').collect();
        let ["lark-resource", chat, message, kind, key] = parts.as_slice() else {
            return Err(Failure::Url);
        };
        if !self.settings.chats.iter().any(|c| c == chat)
            || !super::id(message, "om_")
            || !matches!(*kind, "file" | "image")
            || !super::content::key(key)
        {
            return Err(Failure::Url);
        }
        let data = self
            .get_json(&format!("/open-apis/im/v1/messages/{message}"), &[])
            .await
            .map_err(|_| Failure::Unavailable)?;
        if data["data"]["items"][0]["chat_id"] != *chat
            || data["data"]["items"][0]["message_id"] != *message
        {
            return Err(Failure::Url);
        }
        let token = self.token().await.map_err(|_| Failure::Unavailable)?;
        let response = self
            .http
            .get(format!(
                "{}/open-apis/im/v1/messages/{message}/resources/{key}",
                self.origin
            ))
            .query(&[("type", *kind)])
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| Failure::Connection)?;
        if !response.status().is_success() {
            return Err(Failure::Unavailable);
        }
        Ok(response)
    }
}
impl Downloader for Client {
    fn resolve(&self, reference: String) -> AdapterFuture<'_, Result<String, Failure>> {
        Box::pin(async move {
            if reference.starts_with("lark-resource:") {
                Ok(reference)
            } else {
                Err(Failure::Url)
            }
        })
    }
    fn download(
        &self,
        reference: String,
        html: bool,
    ) -> AdapterFuture<'_, Result<Download, Failure>> {
        Box::pin(async move {
            let mut response = self.resource(&reference).await?;
            if !html
                && response
                    .headers()
                    .get("content-type")
                    .and_then(|s| s.to_str().ok())
                    .is_some_and(|s| s.starts_with("text/html"))
            {
                return Err(Failure::UnknownHtml);
            }
            let size = response.content_length().unwrap_or(0);
            let mut data = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Connection)? {
                let remaining = (FILE_LIMIT + 1).saturating_sub(data.len());
                data.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                if data.len() > FILE_LIMIT {
                    break;
                }
            }
            Ok(Download { data, size })
        })
    }
    fn save(
        &self,
        reference: String,
        path: PathBuf,
        limit: u64,
    ) -> AdapterFuture<'_, Result<u64, Failure>> {
        Box::pin(async move {
            let mut response = self.resource(&reference).await?;
            let limit = limit.min(fridica_slack::files::SAVE_LIMIT);
            if response.content_length().is_some_and(|n| n > limit) {
                return Err(Failure::TooLarge);
            }
            if response
                .headers()
                .get("content-type")
                .and_then(|s| s.to_str().ok())
                .is_some_and(|s| s.starts_with("text/html"))
            {
                return Err(Failure::UnknownHtml);
            }
            let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or(Failure::Url)?)
                .map_err(|_| Failure::Unavailable)?;
            let mut size = 0u64;
            while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Connection)? {
                size += chunk.len() as u64;
                if size > limit {
                    return Err(Failure::TooLarge);
                }
                file.write_all(&chunk).map_err(|_| Failure::Unavailable)?;
            }
            file.persist_noclobber(path)
                .map_err(|_| Failure::Unavailable)?;
            Ok(size)
        })
    }
}
