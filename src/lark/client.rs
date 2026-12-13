//! Fixed-origin Lark HTTP adapter. Secrets and response bodies never enter logs.
use super::{id, ingress::timestamp, Settings};
use crate::core::{
    delivery::{AdapterFuture, ClaimedPost, Delivery, DeliveryOutcome},
    ids::ThreadId,
};
use anyhow::{ensure, Context, Result};
use reqwest::{Client as Http, StatusCode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

pub struct Client {
    pub(crate) settings: Settings,
    secret: String,
    pub(super) http: Http,
    pub(super) origin: String,
    token: Mutex<Option<(String, Instant)>>,
    pub(super) validated: AtomicBool,
}
impl Client {
    pub fn new(settings: Settings, secret: String) -> Result<Self> {
        settings.validate()?;
        crate::exec::tls::initialize();
        Ok(Self {
            settings,
            secret,
            http: Http::builder()
                .timeout(Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            origin: "https://open.larksuite.com".into(),
            token: Mutex::new(None),
            validated: AtomicBool::new(false),
        })
    }
    pub(super) async fn token(&self) -> Result<String> {
        let mut cached = self.token.lock().await;
        if let Some((value, expires)) = &*cached {
            if *expires > Instant::now() {
                return Ok(value.clone());
            }
        }
        let response = self
            .http
            .post(format!(
                "{}/open-apis/auth/v3/tenant_access_token/internal",
                self.origin
            ))
            .json(&json!({"app_id":self.settings.app_id,"app_secret":self.secret}))
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Lark token request failed"))?;
        ensure!(
            response.status().is_success(),
            "Lark token request rejected"
        );
        let data: Value = response
            .json()
            .await
            .map_err(|_| anyhow::anyhow!("invalid Lark token response"))?;
        ensure!(data["code"] == 0, "Lark rejected application credentials");
        let value = data["tenant_access_token"]
            .as_str()
            .filter(|v| !v.is_empty())
            .context("missing Lark access token")?
            .to_owned();
        let expiry = data["expire"]
            .as_u64()
            .filter(|v| *v > 0 && *v <= 86400)
            .context("invalid Lark token expiry")?;
        *cached = Some((
            value.clone(),
            Instant::now() + Duration::from_secs(expiry.saturating_sub(60)),
        ));
        Ok(value)
    }
    pub(crate) async fn get_json(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        ensure!(
            self.validated.load(Ordering::Acquire),
            "Lark identity not validated"
        );
        let token = self.token().await?;
        let mut response = self
            .http
            .get(format!("{}{path}", self.origin))
            .query(query)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Lark read failed"))?;
        ensure!(
            response.status().is_success(),
            "Lark read rejected ({})",
            response.status().as_u16()
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow::anyhow!("Lark read interrupted"))?
        {
            ensure!(
                bytes.len() + chunk.len() <= 4 * 1024 * 1024,
                "Lark response too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        let data: Value =
            serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid Lark response"))?;
        ensure!(
            data["code"] == 0,
            "Lark read rejected (code {})",
            data["code"].as_i64().unwrap_or(-1)
        );
        Ok(data)
    }
    /// Before running models or receiving events, prove this app is the bot
    /// configured as the runtime's represented identity.
    pub async fn validate(&self) -> Result<()> {
        let token = self.token().await?;
        let response = self
            .http
            .get(format!("{}/open-apis/bot/v3/info", self.origin))
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Lark bot lookup failed"))?;
        ensure!(response.status().is_success(), "Lark bot lookup rejected");
        let data: Value = response
            .json()
            .await
            .map_err(|_| anyhow::anyhow!("invalid Lark bot response"))?;
        ensure!(
            data["code"] == 0 && data["bot"]["open_id"] == self.settings.bot_open_id,
            "Lark bot identity does not match lark.bot_open_id"
        );
        self.validated.store(true, Ordering::Release);
        Ok(())
    }
    pub(crate) async fn endpoint(&self) -> Result<Value> {
        let response = self
            .http
            .post(format!("{}/callback/ws/endpoint", self.origin))
            .json(&json!({"AppID":self.settings.app_id,"AppSecret":self.secret}))
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Lark connection discovery failed"))?;
        ensure!(
            response.status().is_success(),
            "Lark connection discovery rejected"
        );
        let data: Value = response
            .json()
            .await
            .map_err(|_| anyhow::anyhow!("invalid Lark connection response"))?;
        ensure!(data["code"] == 0, "Lark connection discovery rejected");
        Ok(data["data"].clone())
    }
    async fn deliver(&self, claim: ClaimedPost) -> DeliveryOutcome {
        let rejected = |code: &str| DeliveryOutcome::Rejected { code: code.into() };
        if !self.validated.load(Ordering::Acquire) {
            return rejected("lark_not_validated");
        }
        let post = claim.post;
        let Ok(thread) = post.session_id.parse::<ThreadId>() else {
            return rejected("lark_scope");
        };
        if thread.workspace.0 != self.settings.app_id
            || thread.channel.0 != post.channel
            || !self.settings.chats.contains(&post.channel)
            || post.thread_ts.as_deref() != Some(thread.root_ts.0.as_str())
            || !id(&thread.root_ts.0, "om_")
        {
            return rejected("lark_scope");
        }
        let token = match self.token().await {
            Ok(token) => token,
            Err(_) => return DeliveryOutcome::RateLimited { retry_after: 30. },
        };
        let (kind, content) = if post.kind == "upload" {
            let Some(bytes) = post.blob else {
                return rejected("lark_missing_file");
            };
            if bytes.len() > 30 * 1024 * 1024
                || post.filename.is_empty()
                || post.filename.contains(['\r', '\n', '\0'])
            {
                return rejected("lark_invalid_file");
            }
            let form = reqwest::multipart::Form::new()
                .text("file_type", "stream")
                .text("file_name", post.filename.clone())
                .part(
                    "file",
                    reqwest::multipart::Part::bytes(bytes).file_name(post.filename),
                );
            let uploaded = self
                .http
                .post(format!("{}/open-apis/im/v1/files", self.origin))
                .bearer_auth(&token)
                .multipart(form)
                .send()
                .await;
            let Ok(response) = uploaded else {
                return DeliveryOutcome::RateLimited { retry_after: 30. };
            };
            if response.status() == StatusCode::TOO_MANY_REQUESTS
                || response.status().is_server_error()
            {
                return DeliveryOutcome::RateLimited { retry_after: 60. };
            }
            if !response.status().is_success() {
                return rejected("lark_upload_rejected");
            }
            let Ok(data) = response.json::<Value>().await else {
                return rejected("lark_invalid_upload_response");
            };
            if data["code"] == 99991400 {
                return DeliveryOutcome::RateLimited { retry_after: 60. };
            }
            if data["code"] != 0 {
                return rejected(&format!(
                    "lark_upload_{}",
                    data["code"].as_i64().unwrap_or(-1)
                ));
            }
            let Some(key) = data["data"]["file_key"]
                .as_str()
                .filter(|k| super::content::key(k))
            else {
                return rejected("lark_missing_file_key");
            };
            ("file", json!({"file_key":key}).to_string())
        } else {
            (
                "text",
                json!({"text":super::peers::encode(&self.settings,&post.text,post.meta.as_ref())})
                    .to_string(),
            )
        };
        // Stable across queue retries. Lark deduplicates reply UUIDs for an hour;
        // unknown write outcomes still go to the existing ambiguous outbox state.
        let uuid = format!(
            "{:x}",
            Sha256::digest(format!("{}:{}", self.settings.app_id, post.idem_key))
        );
        let response = self
            .http
            .post(format!(
                "{}/open-apis/im/v1/messages/{}/reply",
                self.origin, thread.root_ts.0
            ))
            .bearer_auth(token)
            .json(&json!({"msg_type":kind,"content":content,
                "reply_in_thread":true,"uuid":&uuid[..32]}))
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(_) => {
                return DeliveryOutcome::Ambiguous {
                    code: "lark_connection".into(),
                }
            }
        };
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v > 0.)
                .unwrap_or(60.);
            return DeliveryOutcome::RateLimited { retry_after };
        }
        if status.is_server_error() {
            return DeliveryOutcome::Ambiguous {
                code: "lark_server".into(),
            };
        }
        if !status.is_success() {
            return rejected(&format!("lark_http_{}", status.as_u16()));
        }
        let Ok(data) = response.json::<Value>().await else {
            return DeliveryOutcome::Ambiguous {
                code: "lark_invalid_response".into(),
            };
        };
        match data["code"].as_i64() {
            Some(0) => {}
            Some(99991400) => return DeliveryOutcome::RateLimited { retry_after: 60. },
            Some(code) => return rejected(&format!("lark_api_{code}")),
            None => {
                return DeliveryOutcome::Ambiguous {
                    code: "lark_invalid_response".into(),
                }
            }
        }
        let result = &data["data"];
        match (
            result["message_id"].as_str(),
            result["create_time"].as_str(),
        ) {
            (Some(message), Some(time)) if id(message, "om_") => match timestamp(time, message) {
                Ok(reference) => DeliveryOutcome::Sent { reference },
                Err(_) => DeliveryOutcome::Ambiguous {
                    code: "lark_invalid_message_time".into(),
                },
            },
            _ => DeliveryOutcome::Ambiguous {
                code: "lark_missing_message_receipt".into(),
            },
        }
    }
}
impl Delivery for Client {
    fn send(&self, post: ClaimedPost) -> AdapterFuture<'_, DeliveryOutcome> {
        Box::pin(self.deliver(post))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
    type Calls = Arc<std::sync::Mutex<Vec<(String, Value)>>>;
    async fn server(replies: Vec<(u16, Value)>) -> (String, Calls, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let calls: Calls = Default::default();
        let seen = calls.clone();
        let task = tokio::spawn(async move {
            for (status, body) in replies {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut reader = tokio::io::BufReader::new(&mut stream);
                let mut request = String::new();
                reader.read_line(&mut request).await.unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).await.unwrap();
                seen.lock().unwrap().push((
                    request,
                    serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                ));
                let body = body.to_string();
                stream.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
        });
        (origin, calls, task)
    }
    fn settings() -> Settings {
        serde_json::from_value(
            json!({"app_id":"cli_app","bot_open_id":"ou_bot","chats":["oc_room"]}),
        )
        .unwrap()
    }
    fn post() -> ClaimedPost {
        ClaimedPost {
            id: 1,
            attempt: 1,
            post: crate::core::delivery::Post {
                idem_key: "durable-key".into(),
                session_id: "cli_app:oc_room:om_root".into(),
                kind: "reply".into(),
                channel: "oc_room".into(),
                thread_ts: Some("om_root".into()),
                text: "Tests passed.".into(),
                meta: None,
                filename: String::new(),
                blob: None,
                after: String::new(),
            },
        }
    }
    fn auth() -> Vec<(u16, Value)> {
        vec![
            (
                200,
                json!({"code":0,"tenant_access_token":"test-token","expire":7200}),
            ),
            (200, json!({"code":0,"bot":{"open_id":"ou_bot"}})),
        ]
    }
    #[tokio::test]
    async fn peer_reply_preserves_metadata_and_notifies_only_configured_bot() {
        let mut replies = auth();
        replies.push((
            200,
            json!({"code":0,"data":{"message_id":"om_sent","create_time":"1700000000001"}}),
        ));
        let (origin, calls, task) = server(replies).await;
        let mut config = settings();
        config.peers = vec![crate::config::lark::Peer {
            app_id: "cli_peer".into(),
            open_id: "ou_peer".into(),
        }];
        let mut client = Client::new(config, "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        let mut outgoing = post();
        outgoing.post.text = "<@ou_peer> Review this. <at user_id=\"all\">all</at>".into();
        outgoing.post.meta = Some(
            json!({"owner":"ou_bot","session":"cli_app:oc_room:om_root","turn":3,"status":"waiting","kind":"reply","worker":"","v":2}),
        );
        assert!(matches!(
            client.send(outgoing).await,
            DeliveryOutcome::Sent { .. }
        ));
        task.await.unwrap();
        let content: Value =
            serde_json::from_str(calls.lock().unwrap()[2].1["content"].as_str().unwrap()).unwrap();
        let wire = content["text"].as_str().unwrap();
        assert!(wire.contains("<at user_id=\"ou_peer\">bot</at>"));
        assert!(!wire.contains("<at user_id=\"all\">"));
        let receiver:Settings=serde_json::from_value(json!({"app_id":"cli_peer","bot_open_id":"ou_peer","chats":["oc_room"],"peers":[{"app_id":"cli_app","open_id":"ou_bot"}]})).unwrap();
        let mut event = json!({"header":{"app_id":"cli_peer","event_type":"im.message.receive_v1"},"event":{"sender":{"sender_type":"app","sender_id":{"open_id":"ou_bot"}},"message":{"message_id":"om_sent","root_id":"om_root","chat_id":"oc_room","chat_type":"group","message_type":"text","create_time":"1700000000001","content":json!({"text":wire.replace("<at user_id=\"ou_peer\">bot</at>","@_user_1")}).to_string(),"mentions":[{"key":"@_user_1","id":{"open_id":"ou_peer"}}]}}});
        let received = super::super::ingress::normalize(&receiver, &event)
            .unwrap()
            .unwrap();
        assert_eq!(received.meta.as_ref().unwrap()["turn"], 3);
        assert_eq!(received.meta.as_ref().unwrap()["status"], "waiting");
        assert!(!received.text.contains("Fridica status:"));
        event["event"]["sender"]["sender_type"] = json!("user");
        let human = super::super::ingress::normalize(&receiver, &event)
            .unwrap()
            .unwrap();
        assert!(human.meta.is_none());
    }
    #[tokio::test]
    async fn reads_only_resources_from_configured_message_chats() {
        use crate::slack::files::Downloader;
        let mut replies = auth();
        replies.extend([
            (
                200,
                json!({"code":0,"data":{"items":[{"message_id":"om_file","chat_id":"oc_room"}]}}),
            ),
            (200, json!({"result":"fixture attachment"})),
            (
                200,
                json!({"code":0,"data":{"items":[{"message_id":"om_file","chat_id":"oc_other"}]}}),
            ),
        ]);
        let (origin, calls, task) = server(replies).await;
        let mut client = Client::new(settings(), "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        assert!(client
            .download("https://attacker.example/file".into(), false)
            .await
            .is_err());
        let reference = "lark-resource:oc_room:om_file:file:file_v3_a-b";
        let data = client.download(reference.into(), false).await.unwrap();
        assert_eq!(data.data, br#"{"result":"fixture attachment"}"#);
        assert!(client.download(reference.into(), false).await.is_err());
        task.await.unwrap();
        assert!(calls.lock().unwrap()[3]
            .0
            .starts_with("GET /open-apis/im/v1/messages/om_file/resources/file_v3_a-b?type=file "));
    }
    #[tokio::test]
    async fn delivers_file_artifact_as_a_reply_in_its_original_thread() {
        let mut replies = auth();
        replies.extend([
            (
                200,
                json!({"code":0,"data":{"file_key":"file_v3_uploaded"}}),
            ),
            (
                200,
                json!({"code":0,"data":{"message_id":"om_sent","create_time":"1700000000123"}}),
            ),
        ]);
        let (origin, calls, task) = server(replies).await;
        let mut client = Client::new(settings(), "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        let mut file = post();
        file.post.kind = "upload".into();
        file.post.filename = "report.txt".into();
        file.post.blob = Some(b"verified results".to_vec());
        assert!(matches!(
            client.send(file).await,
            DeliveryOutcome::Sent { .. }
        ));
        task.await.unwrap();
        let calls = calls.lock().unwrap();
        assert!(calls[2].0.starts_with("POST /open-apis/im/v1/files "));
        assert_eq!(calls[3].1["msg_type"], "file");
        assert_eq!(
            calls[3].1["content"],
            json!({"file_key":"file_v3_uploaded"}).to_string()
        );
        assert_eq!(calls[3].1["reply_in_thread"], true);
    }
    #[tokio::test]
    async fn history_pages_expand_threads_and_preserve_native_message_identity() {
        let mut replies = auth();
        replies.extend([
            (200, json!({"code":0,"data":{"chat_mode":"group"}})),
            (200, json!({"code":0,"data":{"has_more":true,"page_token":"page2","items":[{"message_id":"om_root","chat_id":"oc_room","msg_type":"text","create_time":"1700000000000","sender":{"id":"ou_human","id_type":"open_id","sender_type":"user"},"body":{"content":"{\"text\":\"hello\"}"},"thread_id":"omt_topic"}]}})),
            (200, json!({"code":0,"data":{"has_more":false,"items":[]}})),
            (200, json!({"code":0,"data":{"has_more":false,"items":[{"message_id":"om_reply","root_id":"om_root","chat_id":"oc_room","msg_type":"text","create_time":"1700000000123","sender":{"id":"cli_peer","id_type":"app_id","sender_type":"app"},"mentions":[{"key":"@_user_1","id":"ou_bot"}],"body":{"content":"{\"text\":\"@_user_1 follow up\"}"}},{"message_id":"om_self","root_id":"om_root","chat_id":"oc_room","msg_type":"text","create_time":"1700000000200","sender":{"id":"cli_app","id_type":"app_id","sender_type":"app"},"body":{"content":"{\"text\":\"own reply\"}"}}]}})),
        ]);
        let (origin, calls, task) = server(replies).await;
        let mut config = settings();
        config.peers = vec![crate::config::lark::Peer {
            app_id: "cli_peer".into(),
            open_id: "ou_peer".into(),
        }];
        let mut client = Client::new(config, "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        let (messages, complete) = client.history("oc_room", 1700000000., &[]).await.unwrap();
        assert!(complete);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].session_id(), "cli_app:oc_room:om_root");
        assert_eq!(messages[1].event_id, "lark:om_reply");
        assert_eq!(messages[1].sender, "ou_peer");
        assert_eq!(messages[1].meta.as_ref().unwrap()["owner"], "ou_peer");
        // A group message without @bot is replayed as-is, not addressed.
        assert_eq!(messages[0].text, "hello");
        assert!(client.history("oc_other", 0., &[]).await.is_err());
        task.await.unwrap();
        let calls = calls.lock().unwrap();
        assert!(calls[2].0.contains("/open-apis/im/v1/chats/oc_room "));
        assert!(calls[4].0.contains("page_token=page2"));
        assert!(calls[5].0.contains("container_id_type=thread"));
    }
    #[tokio::test]
    async fn private_history_keeps_implicit_bot_addressing() {
        let mut replies = auth();
        replies.extend([
            (200, json!({"code":0,"data":{"chat_mode":"p2p"}})),
            (200, json!({"code":0,"data":{"has_more":false,"items":[{"message_id":"om_dm","chat_id":"oc_room","msg_type":"text","create_time":"1700000000000","sender":{"id":"ou_human","id_type":"open_id","sender_type":"user"},"body":{"content":"{\"text\":\"run the report\"}"}}]}})),
            // An unreadable chat mode fails the pass instead of replaying it as a group.
            (200, json!({"code":99991672,"msg":"no permission"})),
        ]);
        let (origin, _, task) = server(replies).await;
        let mut client = Client::new(settings(), "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        let (messages, complete) = client.history("oc_room", 1700000000., &[]).await.unwrap();
        assert!(complete);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text, "<@ou_bot> run the report");
        assert_eq!(messages[0].source, "lark_history");
        assert!(client.history("oc_room", 1700000000., &[]).await.is_err());
        task.await.unwrap();
    }
    #[tokio::test]
    async fn catchup_continues_after_chat_failure_and_retries_its_watermark() {
        use crate::{
            config::{loader, LoadContext},
            core::{
                store::{Store as _, Watermark},
                time::{ReplayClock, SequenceIds},
            },
            daemon::composition::{self, Mode},
            store::Store,
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("project")).unwrap();
        let source = format!(
            "[owner]\n[lark]\napp_id='cli_app'\nbot_open_id='ou_bot'\nchats=['oc_failed','oc_room']\n[github]\nenabled=false\n[machines.local.workspaces]\nproject='{}'\n[state]\npath='{}'\n",
            dir.path().join("project").display(), dir.path().join("db").display()
        );
        let config = loader::parse(
            &source,
            &dir.path().join("config.toml"),
            &LoadContext {
                home: dir.path().into(),
                runtime_dir: None,
                uid: 1,
                protected: vec![],
            },
        )
        .unwrap();
        let denied = (200, json!({"code":99991672,"msg":"no permission"}));
        let mode = (200, json!({"code":0,"data":{"chat_mode":"group"}}));
        let empty = (200, json!({"code":0,"data":{"has_more":false,"items":[]}}));
        let mut replies = auth();
        replies.extend([
            denied.clone(), // Optional name refresh.
            denied.clone(), // First chat's history mode probe fails.
            mode.clone(),
            (
                200,
                json!({"code":0,"data":{"has_more":false,"items":[{
                    "message_id":"om_missed","chat_id":"oc_room","msg_type":"text",
                    "create_time":"1700000000000",
                    "sender":{"id":"ou_human","id_type":"open_id","sender_type":"user"},
                    "body":{"content":"{\"text\":\"<@ou_bot> run the report\"}"}
                }]}}),
            ),
            // A later pass can recover the failed chat from its old watermark.
            denied,
            mode.clone(),
            empty.clone(),
            mode,
            empty.clone(),
            empty,
        ]);
        let (origin, calls, task) = server(replies).await;
        let mut client = Client::new(config.lark.clone().unwrap(), "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        let client = Arc::new(client);
        let store = Store::open(config.state.path.clone()).await.unwrap();
        store
            .transact(|u| {
                for channel in ["oc_failed", "oc_room"] {
                    u.keep_watermark(&Watermark {
                        workspace: "cli_app".into(),
                        channel: channel.into(),
                        mark: 1699740800.,
                        pinned: false,
                        truncated_passes: 0,
                    })?;
                }
                Ok(())
            })
            .await
            .unwrap();
        let runtime = composition::start(
            Arc::new(config),
            store.clone(),
            client.clone(),
            Arc::new(ReplayClock::new(1700000010.)),
            Arc::new(SequenceIds::default()),
            Mode::ObserveOnly,
        )
        .await
        .unwrap();
        let first = super::super::catchup::run(&client, &runtime, 1700000010.).await;
        assert!(first.is_err(), "partial failure must still be reported");
        let marks = store
            .transact(|u| {
                Ok((
                    u.catchup_mark("cli_app", "oc_failed")?,
                    u.catchup_mark("cli_app", "oc_room")?,
                ))
            })
            .await
            .unwrap();
        assert_eq!(marks, (Some(1699740800.), Some(1700000010.)));
        let messages = store
            .transact(|u| u.thread_messages("cli_app:oc_room:om_missed", 10))
            .await
            .unwrap();
        assert_eq!(
            messages.len(),
            1,
            "healthy chat must recover its missed message"
        );
        super::super::catchup::run(&client, &runtime, 1700000010.)
            .await
            .unwrap();
        let mark = store
            .transact(|u| u.catchup_mark("cli_app", "oc_failed"))
            .await
            .unwrap();
        assert_eq!(mark, Some(1700000010.));
        tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap();
        assert!(calls
            .lock()
            .unwrap()
            .iter()
            .any(|(request, _)| request.contains("container_id=oc_failed")
                && request.contains("start_time=1699740740")));
        runtime.close().await.unwrap();
    }
    #[tokio::test]
    async fn private_chat_probe_reads_every_configured_chat() {
        let mut replies = auth();
        replies.extend([
            (200, json!({"code":0,"data":{"chat_mode":"group"}})),
            (200, json!({"code":0,"data":{"chat_mode":"p2p"}})),
            (200, json!({"code":0,"data":{"chat_mode":"group"}})),
            (200, json!({"code":99991672,"msg":"Access denied"})),
        ]);
        let (origin, calls, task) = server(replies).await;
        let mut config = settings();
        config.chats = vec!["oc_room".into(), "oc_dm".into()];
        let mut client = Client::new(config, "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        assert_eq!(client.private_chats().await.unwrap(), 1);
        let error = format!("{:#}", client.private_chats().await.unwrap_err());
        assert!(error.starts_with("chat info for oc_dm: "), "{error}");
        assert!(error.contains("99991672"), "{error}");
        task.await.unwrap();
        assert!(calls.lock().unwrap()[3]
            .0
            .contains("/open-apis/im/v1/chats/oc_dm "));
    }
    #[tokio::test]
    async fn private_chat_uses_chat_mode_from_chat_info() {
        let mut replies = auth();
        replies.extend([
            (200, json!({"code":0,"data":{"chat_mode":"p2p","name":""}})),
            (
                200,
                json!({"code":0,"data":{"chat_mode":"group","chat_type":"private"}}),
            ),
            (200, json!({"code":232011,"msg":"no permission"})),
        ]);
        let (origin, calls, task) = server(replies).await;
        let mut client = Client::new(settings(), "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        assert!(client.private_chat("oc_room").await.unwrap());
        // A private *group* is still a group: chat_type is not the p2p signal.
        assert!(!client.private_chat("oc_room").await.unwrap());
        assert!(client.private_chat("oc_room").await.is_err());
        assert!(client.private_chat("../x").await.is_err());
        task.await.unwrap();
        assert!(calls.lock().unwrap()[2]
            .0
            .contains("/open-apis/im/v1/chats/oc_room"));
    }
    #[tokio::test]
    async fn native_message_reference_reads_context_without_fetching_arbitrary_urls() {
        use crate::slack::links::Reader;
        let mut replies = auth();
        replies.push((200,json!({"code":0,"data":{"items":[{"message_id":"om_root","chat_id":"oc_room","msg_type":"text","create_time":"1700000000000","thread_id":"omt_topic","sender":{"id":"ou_human","id_type":"open_id","sender_type":"user"},"body":{"content":"{\"text\":\"linked context\"}"}}]}})));
        // This bot's own reply and an unmentioned peer reply are context; an unknown bot is not.
        replies.push((200,json!({"code":0,"data":{"has_more":false,"items":[
            {"message_id":"om_self","root_id":"om_root","chat_id":"oc_room","msg_type":"text","create_time":"1700000000100","sender":{"id":"cli_app","id_type":"app_id","sender_type":"app"},"body":{"content":"{\"text\":\"own answer\\n\\nFridica status: complete | turn: 2 | type: reply\"}"}},
            {"message_id":"om_peer","root_id":"om_root","chat_id":"oc_room","msg_type":"text","create_time":"1700000000200","sender":{"id":"cli_peer","id_type":"app_id","sender_type":"app"},"body":{"content":"{\"text\":\"peer note\"}"}},
            {"message_id":"om_stranger","root_id":"om_root","chat_id":"oc_room","msg_type":"text","create_time":"1700000000300","sender":{"id":"cli_stranger","id_type":"app_id","sender_type":"app"},"body":{"content":"{\"text\":\"stranger\"}"}}
        ]}})));
        let (origin, _, task) = server(replies).await;
        let mut config = settings();
        config.peers = vec![crate::config::lark::Peer {
            app_id: "cli_peer".into(),
            open_id: "ou_peer".into(),
        }];
        let mut client = Client::new(config, "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        let messages = vec![json!({"text":"Read lark:oc_room:om_root"})];
        let result = crate::slack::links::read(
            &client,
            &["oc_room".into()],
            "oc_room",
            "om_other",
            &messages,
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(result[0]["text"], "linked context");
        let senders: Vec<_> = result
            .iter()
            .map(|m| m["sender"].as_str().unwrap())
            .collect();
        assert_eq!(senders, ["ou_human", "ou_bot", "ou_peer"]);
        assert_eq!(result[1]["text"], "own answer");
        assert!(client
            .fetch(crate::slack::links::Link {
                link: "https://example.com".into(),
                channel: "oc_other".into(),
                ts: "om_root".into(),
                root: None
            })
            .await
            .is_err());
        task.await.unwrap();
    }
    #[tokio::test]
    async fn resolves_configured_group_and_member_names_with_pagination() {
        let mut replies = auth();
        replies.extend([
            (200,json!({"code":0,"data":{"name":"Engineering"}})),
            (200,json!({"code":0,"data":{"has_more":true,"page_token":"next","items":[{"member_id_type":"open_id","member_id":"ou_admin","name":"Ada"}]}})),
            (200,json!({"code":0,"data":{"has_more":false,"items":[{"member_id_type":"open_id","member_id":"ou_peer","name":"Bob"}]}})),
        ]);
        let (origin, _, task) = server(replies).await;
        let mut client = Client::new(settings(), "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        let (chats, users) = client.names().await.unwrap();
        assert_eq!(chats["oc_room"], "Engineering");
        assert_eq!(users["ou_peer"], "Bob");
        task.await.unwrap();
    }
    #[tokio::test]
    async fn setup_discovers_joined_chats_without_expanding_runtime_scope() {
        let mut replies = auth();
        replies.push((200,json!({"code":0,"data":{"has_more":false,"items":[{"chat_id":"oc_other","name":"Other group"}]}})));
        let (origin, _, task) = server(replies).await;
        let mut client = Client::new(settings(), "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        let groups = client.joined_chats().await.unwrap();
        assert_eq!(groups[0].id, "oc_other");
        assert!(client.history("oc_other", 0., &[]).await.is_err());
        task.await.unwrap();
    }
    #[tokio::test]
    async fn validates_bot_caches_token_and_replies_with_stable_uuid() {
        let receipt =
            json!({"code":0,"data":{"message_id":"om_sent","create_time":"1700000000123"}});
        let mut replies = auth();
        replies.extend([(200, receipt.clone()), (200, receipt)]);
        let (origin, calls, task) = server(replies).await;
        let mut client = Client::new(settings(), "test-secret".into()).unwrap();
        client.origin = origin;
        assert_eq!(
            client.send(post()).await,
            DeliveryOutcome::Rejected {
                code: "lark_not_validated".into()
            }
        );
        client.validate().await.unwrap();
        for attempt in [1, 2] {
            let mut post = post();
            post.attempt = attempt;
            assert!(matches!(
                client.send(post).await,
                DeliveryOutcome::Sent { .. }
            ));
        }
        task.await.unwrap();
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 4);
        assert!(calls[0]
            .0
            .starts_with("POST /open-apis/auth/v3/tenant_access_token/internal "));
        assert!(calls[1].0.starts_with("GET /open-apis/bot/v3/info "));
        assert!(calls[2]
            .0
            .starts_with("POST /open-apis/im/v1/messages/om_root/reply "));
        assert_eq!(calls[2].1["uuid"], calls[3].1["uuid"]);
        assert_eq!(calls[2].1["uuid"].as_str().unwrap().len(), 32);
        assert_eq!(calls[2].1["reply_in_thread"], true);
        assert_eq!(
            calls[2].1["content"],
            json!({"text":"Tests passed."}).to_string()
        );
        assert!(!calls[2].1.to_string().contains("test-secret"));
    }
    #[tokio::test]
    async fn refuses_scope_and_files_before_network_and_distinguishes_uncertain_writes() {
        let mut replies = auth();
        replies.extend([
            (429, json!({"code":99991400})),
            (503, json!({"code":1})),
            (200, json!({"code":230001})),
            (200, json!({"code":0,"data":{}})),
        ]);
        let (origin, _, task) = server(replies).await;
        let mut client = Client::new(settings(), "test-secret".into()).unwrap();
        client.origin = origin;
        client.validate().await.unwrap();
        let mut outside = post();
        outside.post.channel = "oc_other".into();
        assert_eq!(
            client.send(outside).await,
            DeliveryOutcome::Rejected {
                code: "lark_scope".into()
            }
        );
        let mut file = post();
        file.post.kind = "upload".into();
        assert_eq!(
            client.send(file).await,
            DeliveryOutcome::Rejected {
                code: "lark_missing_file".into()
            }
        );
        assert!(matches!(
            client.send(post()).await,
            DeliveryOutcome::RateLimited { .. }
        ));
        assert!(matches!(
            client.send(post()).await,
            DeliveryOutcome::Ambiguous { .. }
        ));
        assert_eq!(
            client.send(post()).await,
            DeliveryOutcome::Rejected {
                code: "lark_api_230001".into()
            }
        );
        assert!(matches!(
            client.send(post()).await,
            DeliveryOutcome::Ambiguous { .. }
        ));
        task.await.unwrap();
    }
    #[tokio::test]
    async fn mismatched_bot_is_never_admitted() {
        let mut replies = auth();
        replies[1].1["bot"]["open_id"] = json!("ou_someone_else");
        let (origin, _, task) = server(replies).await;
        let mut client = Client::new(settings(), "test-secret".into()).unwrap();
        client.origin = origin;
        assert!(client.validate().await.is_err());
        assert!(matches!(
            client.send(post()).await,
            DeliveryOutcome::Rejected { .. }
        ));
        task.await.unwrap();
    }
}
