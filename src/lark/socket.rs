//! Lark's protobuf WebSocket framing (pbbp2), as specified by the official
//! larksuite/oapi-sdk-go ws/pbbp2.pb.go and oapi-sdk-python ws/client.py.
//! A successful event acknowledgement follows SQLite intake, never model work.
use super::{client::Client, ingress};
use crate::{
    core::{delivery::Delivery, parent::Parent},
    threads::runtime::Runtime,
};
use anyhow::{bail, ensure, Context, Result};
use fridica_core::store::Store as _;
use futures_util::{SinkExt, StreamExt};
use prost::Message;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message as WsMessage},
};

const MAX_PAYLOAD: usize = 1024 * 1024;
#[derive(Clone, PartialEq, Message)]
struct Header {
    #[prost(string, required, tag = "1")]
    key: String,
    #[prost(string, required, tag = "2")]
    value: String,
}
#[derive(Clone, PartialEq, Message)]
struct Frame {
    #[prost(uint64, required, tag = "1")]
    seq_id: u64,
    #[prost(uint64, required, tag = "2")]
    log_id: u64,
    #[prost(int32, required, tag = "3")]
    service: i32,
    #[prost(int32, required, tag = "4")]
    method: i32,
    #[prost(message, repeated, tag = "5")]
    headers: Vec<Header>,
    #[prost(string, optional, tag = "6")]
    payload_encoding: Option<String>,
    #[prost(string, optional, tag = "7")]
    payload_type: Option<String>,
    #[prost(bytes = "vec", optional, tag = "8")]
    payload: Option<Vec<u8>>,
    #[prost(string, optional, tag = "9")]
    log_id_new: Option<String>,
}
impl Frame {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|h| h.key == name)
            .map(|h| h.value.as_str())
    }
    fn ping(service: i32) -> Self {
        Self {
            service,
            headers: vec![Header {
                key: "type".into(),
                value: "ping".into(),
            }],
            ..Default::default()
        }
    }
}
struct Parts {
    created: Instant,
    chunks: Vec<Option<Vec<u8>>>,
    bytes: usize,
}
#[derive(Default)]
struct Fragments(HashMap<String, Parts>);
impl Fragments {
    fn payload(&mut self, frame: &Frame) -> Result<Option<Vec<u8>>> {
        let count: usize = frame.header("sum").unwrap_or("1").parse()?;
        let index: usize = frame.header("seq").unwrap_or("0").parse()?;
        let bytes = frame.payload.as_deref().unwrap_or_default();
        ensure!(
            (1..=64).contains(&count) && index < count && bytes.len() <= MAX_PAYLOAD,
            "invalid Lark fragments"
        );
        if count == 1 {
            return Ok(Some(bytes.to_vec()));
        }
        let key = frame.header("message_id").context("missing fragment ID")?;
        self.0
            .retain(|_, p| p.created.elapsed() < Duration::from_secs(30));
        ensure!(
            self.0.contains_key(key) || self.0.len() < 16,
            "too many Lark fragments"
        );
        let parts = self.0.entry(key.into()).or_insert_with(|| Parts {
            created: Instant::now(),
            chunks: vec![None; count],
            bytes: 0,
        });
        ensure!(parts.chunks.len() == count, "inconsistent Lark fragments");
        if let Some(prior) = &parts.chunks[index] {
            ensure!(prior == bytes, "conflicting Lark fragment");
        } else {
            parts.bytes += bytes.len();
            ensure!(parts.bytes <= MAX_PAYLOAD, "Lark event too large");
            parts.chunks[index] = Some(bytes.to_vec());
        }
        if parts.chunks.iter().any(Option::is_none) {
            return Ok(None);
        }
        let parts = self.0.remove(key).unwrap();
        Ok(Some(
            parts.chunks.into_iter().flat_map(|c| c.unwrap()).collect(),
        ))
    }
}
fn ping_interval(value: &Value) -> Duration {
    Duration::from_secs(value["PingInterval"].as_u64().unwrap_or(120).clamp(1, 3600))
}

/// One connection. The host retries it without changing the durable runtime.
pub async fn receive<P: Parent + 'static, D: Delivery + 'static>(
    client: &Client,
    runtime: &Arc<Runtime<P, D>>,
) -> Result<()> {
    let endpoint = client.endpoint().await?;
    let url = endpoint["URL"]
        .as_str()
        .context("missing Lark connection URL")?;
    let parsed =
        reqwest::Url::parse(url).map_err(|_| anyhow::anyhow!("invalid Lark connection URL"))?;
    ensure!(
        parsed.scheme() == "wss" && parsed.username().is_empty() && parsed.password().is_none(),
        "insecure Lark connection URL"
    );
    let service: i32 = parsed
        .query_pairs()
        .find(|(k, _)| k == "service_id")
        .context("missing Lark service ID")?
        .1
        .parse()?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_PAYLOAD))
        .max_frame_size(Some(MAX_PAYLOAD));
    let (socket, _) = tokio::time::timeout(
        Duration::from_secs(20),
        connect_async_with_config(url, Some(config), false),
    )
    .await
    .context("Lark connection timed out")?
    .map_err(|_| anyhow::anyhow!("Lark connection failed"))?;
    eprintln!("INFO lark: connected");
    consume(
        socket,
        service,
        ping_interval(&endpoint["ClientConfig"]),
        &client.settings,
        runtime,
    )
    .await
}

async fn consume<S, P: Parent + 'static, D: Delivery + 'static>(
    mut socket: tokio_tungstenite::WebSocketStream<S>,
    service: i32,
    mut interval: Duration,
    settings: &super::Settings,
    runtime: &Arc<Runtime<P, D>>,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    runtime
        .store()
        .transact(|u| u.keep_socket_status("connected"))
        .await?;
    let mut ping = tokio::time::interval(interval);
    let mut last_received = Instant::now();
    let mut fragments = Fragments::default();
    loop {
        tokio::select! {
            _ = ping.tick() => {
                ensure!(last_received.elapsed() < interval * 3, "Lark heartbeat timed out");
                socket.send(WsMessage::Binary(Frame::ping(service).encode_to_vec().into())).await
                    .map_err(|_| anyhow::anyhow!("Lark heartbeat failed"))?;
            },
            received = socket.next() => {
                let received = received.context("Lark connection closed")?.map_err(|_| anyhow::anyhow!("Lark receive failed"))?;
                last_received = Instant::now();
                let bytes = match received {
                    WsMessage::Binary(bytes) => bytes,
                    WsMessage::Close(_) => bail!("Lark connection closed"),
                    WsMessage::Ping(bytes) => { socket.send(WsMessage::Pong(bytes)).await.map_err(|_| anyhow::anyhow!("Lark pong failed"))?; continue; },
                    _ => continue,
                };
                let mut frame = Frame::decode(bytes)?;
                if frame.method == 0 {
                    if frame.header("type") == Some("pong") {
                        if let Some(bytes) = &frame.payload {
                            if !bytes.is_empty() {
                                interval = ping_interval(&serde_json::from_slice::<Value>(bytes)?);
                                ping = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
                            }
                        }
                    }
                    continue;
                }
                if frame.method != 1 || frame.header("type") != Some("event") { continue; }
                let Some(bytes) = fragments.payload(&frame)? else { continue; };
                let event: Value = serde_json::from_slice(&bytes)?;
                let started = Instant::now();
                let outcome = match ingress::normalize(settings, &event) {
                    Ok(Some(message)) => runtime.intake(message).await.map(|_|()),
                    Ok(None) => Ok(()),
                    Err(error) => Err(error),
                };
                // Failed storage must cause redelivery. No secrets or event bodies
                // are echoed in the acknowledgement or diagnostics.
                frame.headers.push(Header {key:"biz_rt".into(),value:started.elapsed().as_millis().to_string()});
                frame.payload = Some(json!({"code":if outcome.is_ok() {200} else {500}}).to_string().into_bytes());
                socket.send(WsMessage::Binary(frame.encode_to_vec().into())).await
                    .map_err(|_| anyhow::anyhow!("Lark acknowledgement failed"))?;
                outcome?;
            }
        }
    }
}

#[cfg(test)]
#[path = "../../tests/support/lark_socket.rs"]
mod tests;
