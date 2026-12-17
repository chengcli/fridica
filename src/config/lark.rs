//! Lark configuration and validation; no credentials or external I/O.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub app_id: String,
    pub open_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub app_id: String,
    pub bot_open_id: String,
    /// Human controller; never inferred from a message, group ownership or bot ID.
    #[serde(default)]
    pub admin_open_id: Option<String>,
    #[serde(default)]
    pub history_enabled: bool,
    #[serde(default)]
    pub general_messages: bool,
    #[serde(default)]
    pub peers: Vec<Peer>,
    pub chats: Vec<String>,
    #[serde(default)]
    pub delegate_chats: Option<Vec<String>>,
    #[serde(default = "secret_env")]
    pub app_secret_env: String,
    #[serde(default)]
    pub app_secret: Option<fridica_core::secret::KeyringRef>,
}
fn secret_env() -> String {
    "LARK_APP_SECRET".into()
}

pub(crate) fn id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|s| {
        !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}
impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            id(&self.app_id, "cli_"),
            "lark.app_id must be a cli_ app ID"
        );
        ensure!(
            id(&self.bot_open_id, "ou_"),
            "lark.bot_open_id must be an ou_ open ID"
        );
        let mut peer_apps = HashSet::new();
        let mut peer_ids = HashSet::new();
        ensure!(self.peers.len() <= 32, "too many Lark peers");
        for peer in &self.peers {
            ensure!(
                id(&peer.app_id, "cli_")
                    && id(&peer.open_id, "ou_")
                    && peer.app_id != self.app_id
                    && peer.open_id != self.bot_open_id
                    && self.admin_open_id.as_deref() != Some(&peer.open_id)
                    && peer_apps.insert(&peer.app_id)
                    && peer_ids.insert(&peer.open_id),
                "invalid or duplicate Lark peer"
            );
        }
        if let Some(admin) = &self.admin_open_id {
            ensure!(
                id(admin, "ou_") && admin != &self.bot_open_id,
                "lark.admin_open_id must identify a human distinct from the bot"
            );
        }
        ensure!(
            !self.chats.is_empty() && unique_chats(&self.chats),
            "lark.chats must list unique oc_ chat IDs"
        );
        if let Some(chats) = &self.delegate_chats {
            ensure!(
                unique_chats(chats) && chats.iter().all(|c| self.chats.contains(c)),
                "lark.delegate_chats must be a unique subset of lark.chats"
            );
        }
        ensure!(
            super::loader::env_name(&self.app_secret_env),
            "invalid lark.app_secret_env"
        );
        Ok(())
    }
    pub(crate) fn scope(&self) -> crate::config::schema::Slack {
        crate::config::schema::Slack {
            workspace: self.app_id.clone(),
            channels: self.chats.clone(),
            delegate_channels: self.delegate_chats.clone(),
            general_messages: self.general_messages,
            ..Default::default()
        }
    }
}
fn unique_chats(chats: &[String]) -> bool {
    let mut seen = HashSet::new();
    chats.iter().all(|c| id(c, "oc_") && seen.insert(c))
}

pub(crate) fn validate_secret(secret: &str) -> Result<()> {
    ensure!(
        !secret.is_empty() && secret.bytes().all(|b| b.is_ascii_graphic()),
        "Lark app secret is missing or invalid"
    );
    Ok(())
}
