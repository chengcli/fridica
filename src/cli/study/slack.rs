use super::*;
use reqwest::Client;

/// The visible first line of every posted reply. The reply is sent with the
/// receiver's own user token, so it must not read as typed by that person.
pub(super) const ATTRIBUTION: &str = "Written by my Fridica (AI assistant), not by me:";

/// One Slack Web API call. `get` sends `params` as the query string; otherwise
/// they are the JSON body (none when null).
pub(super) trait Transport {
    async fn call(&self, method: &str, get: bool, params: Value) -> Result<Value>;
}

pub(super) struct Http {
    client: Client,
    token: String,
}
impl Http {
    pub(super) fn new(config: &Config) -> Result<Self> {
        let name = &config.slack.user_token_env;
        let token = crate::secrets::resolve(
            &crate::secrets::NativeStore,
            name,
            std::env::var_os(name).as_deref(),
            config.slack.user_token.as_ref(),
        )?;
        let client = Client::builder()
            .https_only(true)
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { client, token })
    }
}
impl Transport for Http {
    async fn call(&self, method: &str, get: bool, params: Value) -> Result<Value> {
        let url = format!("https://slack.com/api/{method}");
        let request = match (get, &params) {
            (true, Value::Object(query)) => self.client.get(url).query(
                &query
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str().unwrap_or_default()))
                    .collect::<Vec<_>>(),
            ),
            (true, _) => self.client.get(url),
            (false, Value::Null) => self.client.post(url),
            (false, body) => self.client.post(url).json(body),
        };
        let mut response = request
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|_| Temporary(60, false))
            .context("Slack request failed")?;
        let status = response.status();
        if status.as_u16() == 429 || status.is_server_error() {
            let wait = response
                .headers()
                .get("retry-after")
                .and_then(|s| s.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(60);
            return Err(Temporary(wait.clamp(60, 86400), status.as_u16() == 429))
                .context("Slack is temporarily unavailable");
        }
        ensure!(
            response.status().is_success(),
            "Slack returned HTTP {}",
            response.status().as_u16()
        );
        let mut data = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow!("incomplete Slack response"))?
        {
            ensure!(
                data.len() + chunk.len() <= 1024 * 1024,
                "Slack study response exceeded limit"
            );
            data.extend_from_slice(&chunk);
        }
        let value: Value =
            serde_json::from_slice(&data).map_err(|_| anyhow!("invalid Slack response"))?;
        if value["ok"] != true {
            let reason = match value["error"].as_str() {
                Some("missing_scope") => "missing_scope",
                Some("not_authed" | "invalid_auth" | "token_revoked") => "authentication failed",
                Some("not_in_channel" | "channel_not_found" | "thread_not_found") => {
                    "study thread unavailable"
                }
                _ => "request refused",
            };
            bail!("Slack: {reason}");
        }
        Ok(value)
    }
}

pub(super) struct Slack<T>(pub(super) T);
impl<T: Transport> Slack<T> {
    pub(super) async fn identity(&self, g: &Grant) -> Result<()> {
        let r = self.0.call("auth.test", false, Value::Null).await?;
        ensure!(
            r["team_id"] == g.team && r["user_id"] == g.owner,
            "Slack identity does not match study receiver"
        );
        Ok(())
    }
    /// Read only the granted thread; `im:history` itself covers every DM.
    pub(super) async fn page(&self, g: &Grant, cursor: &str) -> Result<Value> {
        self.0
            .call(
                "conversations.replies",
                true,
                json!({"channel":g.channel,"ts":g.root_ts,"limit":"100","cursor":cursor}),
            )
            .await
    }
    pub(super) async fn post(&self, g: &Grant, text: &str) -> Result<String> {
        let text = format!("{ATTRIBUTION}\n{text}");
        let r = self.0.call("chat.postMessage", false, json!({"channel":g.channel,"thread_ts":g.root_ts,"text":text.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;"),"metadata":{"event_type":"fridica_study_reply","event_payload":{"version":1}},"parse":"none","mrkdwn":false,"link_names":false,"unfurl_links":false,"unfurl_media":false,"reply_broadcast":false})).await?;
        let ts = r["ts"]
            .as_str()
            .filter(|s| valid_ts(s))
            .context("missing Slack reply timestamp")?;
        ensure!(
            r["channel"] == g.channel
                && r["message"]["thread_ts"] == g.root_ts
                && r["message"]["user"] == g.owner,
            "Slack reply could not be correlated"
        );
        Ok(ts.into())
    }
}

impl<T: Transport> StudyApi for Slack<T> {
    async fn identity(&self, g: &Grant) -> Result<()> {
        Slack::identity(self, g).await
    }
    async fn page(&self, g: &Grant, cursor: &str) -> Result<Value> {
        Slack::page(self, g, cursor).await
    }
    async fn post(&self, g: &Grant, text: &str) -> Result<String> {
        Slack::post(self, g, text).await
    }
}
