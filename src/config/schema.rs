use super::{
    registry::{Policy, Registry},
    Attention,
};
pub use fridica_core::config::{Limits, Parent, Placement};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Owner {
    pub slack_user: String,
    pub profile: String,
    pub contract: Option<PathBuf>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Slack {
    pub workspace: String,
    pub channels: Vec<String>,
    pub delegate_channels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_token: Option<fridica_core::secret::KeyringRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_token: Option<fridica_core::secret::KeyringRef>,
    pub app_token_env: String,
    pub user_token_env: String,
    pub general_messages: bool,
    pub cooldown: f64,
}
impl Default for Slack {
    fn default() -> Self {
        Self {
            workspace: String::new(),
            channels: vec![],
            delegate_channels: None,
            app_token: None,
            user_token: None,
            app_token_env: "SLACK_APP_TOKEN".into(),
            user_token_env: "SLACK_USER_TOKEN".into(),
            general_messages: true,
            cooldown: 60.,
        }
    }
}
impl Slack {
    pub fn may_delegate(&self, channel: &str) -> bool {
        self.delegate_channels
            .as_ref()
            .is_none_or(|v| v.iter().any(|s| s == channel))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GitHub {
    #[serde(
        default,
        skip_serializing_if = "super::github_mcp::Settings::is_default"
    )]
    pub mcp: super::github_mcp::Settings,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<fridica_core::secret::KeyringRef>,
    pub cache_seconds: f64,
}
impl Default for GitHub {
    fn default() -> Self {
        Self {
            mcp: Default::default(),
            enabled: true,
            token: None,
            cache_seconds: 60.,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Credentials {
    pub host_only_env: Vec<String>,
}

impl Credentials {
    fn is_empty(&self) -> bool {
        self.host_only_env.is_empty()
    }

    pub(crate) fn is_ssh_connection_env(name: &str) -> bool {
        const NAMES: &[&str] = &[
            "HOME",
            "PATH",
            "USER",
            "LOGNAME",
            "SSH_AUTH_SOCK",
            "SSH_AGENT_PID",
            "SSH_ASKPASS",
            "SSH_ASKPASS_REQUIRE",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "KRB5CCNAME",
            "TERM",
            "TMPDIR",
            "LANG",
            "LANGUAGE",
            "LC_ALL",
            "LC_CTYPE",
            "LC_MESSAGES",
            "LC_COLLATE",
            "LC_NUMERIC",
            "LC_TIME",
            "LC_MONETARY",
            "LC_PAPER",
            "LC_NAME",
            "LC_ADDRESS",
            "LC_TELEPHONE",
            "LC_MEASUREMENT",
            "LC_IDENTIFICATION",
        ];
        NAMES.contains(&name)
    }
}

/// Checks on text before it is published.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Egress {
    /// A private (mode 0600) file of terms that must never be published.
    pub deny_list: Option<PathBuf>,
}
impl Egress {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct State {
    /// Existing shared directory for daemons using the same parent login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_quota_dir: Option<PathBuf>,
    pub path: PathBuf,
    pub control_socket: PathBuf,
    /// Days a finished thread stays quiet before it moves to its weekly
    /// archive (#114); completed replay events older than this move too.
    /// 0 keeps everything in the live database.
    #[serde(
        default = "archive_after_days",
        skip_serializing_if = "is_archive_default"
    )]
    pub archive_after_days: f64,
    /// Hours a completed replay event stays in the live database before it
    /// moves to its week's archive. Events are the bulk of the database, so
    /// they leave sooner than threads. 0 keeps them.
    #[serde(
        default = "archive_events_after_hours",
        skip_serializing_if = "is_events_default"
    )]
    pub archive_events_after_hours: f64,
    /// What the replay ledger keeps of Slack responses (#116): `summary`
    /// (outcome and shape) or `full` (complete bodies, for debugging).
    #[serde(default = "record_mode", skip_serializing_if = "is_record_default")]
    pub record: String,
}
impl State {
    /// The defaults of the optional `[state]` settings.
    pub const RECORD: &str = "summary";
    pub const ARCHIVE_EVENTS_AFTER_HOURS: f64 = 24.;
    pub const ARCHIVE_AFTER_DAYS: f64 = 7.;
}
fn record_mode() -> String {
    State::RECORD.into()
}
fn is_record_default(mode: &String) -> bool {
    *mode == record_mode()
}
fn archive_events_after_hours() -> f64 {
    State::ARCHIVE_EVENTS_AFTER_HOURS
}
fn is_events_default(hours: &f64) -> bool {
    *hours == archive_events_after_hours()
}
fn archive_after_days() -> f64 {
    State::ARCHIVE_AFTER_DAYS
}
fn is_archive_default(days: &f64) -> bool {
    *days == archive_after_days()
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub owner: Owner,
    pub slack: Slack,
    #[serde(default, skip_serializing_if = "Credentials::is_empty")]
    pub credentials: Credentials,
    pub parent: Parent,
    pub limits: Limits,
    pub policy: Policy,
    pub machines: Registry,
    /// Host-only runtime settings, keyed by machine; absent in legacy snapshots.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub python_envs: std::collections::BTreeMap<String, String>,
    /// Ordered host-local login profiles, keyed by machine (#198).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub profiles: std::collections::BTreeMap<String, super::profiles::Profiles>,
    pub state: State,
    pub github: GitHub,
    #[serde(default, skip_serializing_if = "super::jira::Settings::is_default")]
    pub jira: super::jira::Settings,
    #[serde(default, skip_serializing_if = "super::research::Settings::is_default")]
    pub alphaxiv: super::research::Settings,
    #[serde(default, skip_serializing_if = "super::research::Settings::is_default")]
    pub scix: super::research::Settings,
    #[serde(default, skip_serializing_if = "super::research::Scholar::is_default")]
    pub scholar: super::research::Scholar,
    #[serde(default, skip_serializing_if = "super::research::Zotero::is_default")]
    pub zotero: super::research::Zotero,
    #[serde(default, skip_serializing_if = "super::overleaf::Settings::is_default")]
    pub overleaf: super::overleaf::Settings,
    pub attention: Attention,
    #[serde(default, skip_serializing_if = "super::isolation::Settings::is_empty")]
    pub isolation: super::isolation::Settings,
    #[serde(default, skip_serializing_if = "Placement::is_default")]
    pub placement: Placement,
    #[serde(default, skip_serializing_if = "Egress::is_default")]
    pub egress: Egress,
    /// Long-running commands the daemon may start, keyed by name.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub launches: super::launches::Launches,
    /// Whether, and for how long, a worker's prepared run may outlive its job.
    #[serde(default, skip_serializing_if = "super::detached::Settings::is_default")]
    pub detached: super::detached::Settings,
    /// What a worker session starts with and when it compacts.
    #[serde(default, skip_serializing_if = "super::workers::Settings::is_default")]
    pub workers: super::workers::Settings,
    pub path: PathBuf,
    pub fingerprint: String,
}
impl Config {
    pub fn secret_env(&self) -> [&str; 2] {
        [&self.slack.app_token_env, &self.slack.user_token_env]
    }
    /// Return only the configured names here; adapters read the actual credentials
    /// just before startup, and must not serialize them into configuration/replay.
    pub fn validate_tokens(&self, env: impl Fn(&str) -> Option<String>) -> anyhow::Result<()> {
        if !env(&self.slack.app_token_env).is_some_and(|s| s.starts_with("xapp-")) {
            anyhow::bail!(
                "{} must hold a Slack app-level token (xapp-...)",
                self.slack.app_token_env
            );
        }
        if !env(&self.slack.user_token_env).is_some_and(|s| s.starts_with("xoxp-")) {
            anyhow::bail!(
                "{} must hold a Slack user token (xoxp-...)",
                self.slack.user_token_env
            );
        }
        Ok(())
    }
}
