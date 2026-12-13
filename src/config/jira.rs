use anyhow::{ensure, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_table: Option<BotTable>,
    #[serde(skip_serializing_if = "StoryPoints::is_default")]
    pub story_points: StoryPoints,
}

impl Settings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// Jira custom field IDs belong to a site. Limit this mapping to one project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotTable {
    pub site: String,
    pub project: String,
    pub bot: String,
    pub pull_request: String,
    pub progress: String,
    pub reported_at: String,
}

impl BotTable {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            Regex::new(r"^https://[a-z0-9-]+\.atlassian\.net$")?.is_match(&self.site),
            "jira.bot_table.site must be a Jira Cloud HTTPS origin without a trailing slash"
        );
        ensure!(
            Regex::new(r"^[A-Z][A-Z0-9_]*$")?.is_match(&self.project),
            "jira.bot_table.project must be a Jira project key"
        );
        let field_id = Regex::new(r"^customfield_[1-9][0-9]*$")?;
        let mut ids = HashSet::new();
        for field in [
            &self.bot,
            &self.pull_request,
            &self.progress,
            &self.reported_at,
        ] {
            ensure!(
                field_id.is_match(field) && ids.insert(field),
                "jira.bot_table needs four distinct customfield_<number> IDs"
            );
        }
        Ok(())
    }
}

pub(crate) const ACTUAL_FIELD_NAME: &str = "Actual Story Points";
pub const TOKEN_ENV: &str = "JIRA_API_TOKEN";
pub(crate) const TOKEN_ENTRY: &str = "fridica/jira/token";
/// Never forward stale credentials inherited from older deployments.
pub(crate) const RETIRED_TOKENS: [&str; 4] = [
    "ATLASSIAN_MCP_TOKEN",
    "ATLASSIAN_MCP_READ_TOKEN",
    "ATLASSIAN_API_TOKEN",
    "ATLASSIAN_ADMIN_TOKEN",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StoryPoints {
    pub site: String,
    pub project: String,
    pub estimate: String,
    pub actual: String,
}

impl Default for StoryPoints {
    fn default() -> Self {
        Self {
            site: "https://fridica.atlassian.net".into(),
            project: "CANOE".into(),
            estimate: "customfield_10016".into(),
            actual: ACTUAL_FIELD_NAME.into(),
        }
    }
}

impl StoryPoints {
    pub(super) fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub(super) fn validate(&self, table: Option<&BotTable>) -> Result<()> {
        let field = Regex::new(r"^customfield_[1-9][0-9]*$")?;
        ensure!(
            Regex::new(r"^https://[a-z0-9-]+\.atlassian\.net$")?.is_match(&self.site)
                && Regex::new(r"^[A-Z][A-Z0-9_]*$")?.is_match(&self.project),
            "jira.story_points needs a Jira Cloud HTTPS origin and project key"
        );
        ensure!(
            field.is_match(&self.estimate)
                && (self.actual == ACTUAL_FIELD_NAME || field.is_match(&self.actual))
                && self.estimate != self.actual,
            "jira.story_points requires an estimate customfield_<number> ID and a distinct actual ID or '{ACTUAL_FIELD_NAME}'"
        );
        if let Some(t) = table.filter(|t| t.site == self.site) {
            for id in [&t.bot, &t.pull_request, &t.progress, &t.reported_at] {
                ensure!(
                    id != &self.estimate && id != &self.actual,
                    "jira.story_points fields conflict with jira.bot_table"
                );
            }
        }
        Ok(())
    }
}

pub(crate) fn matches_target(site: &str, project: &str, context: &serde_json::Value) -> bool {
    if let Some(url) = context["jira_issue"].as_str().filter(|s| !s.is_empty()) {
        return url
            .strip_prefix(&format!("{site}/browse/{project}-"))
            .is_some_and(|number| {
                !number.starts_with('0')
                    && !number.is_empty()
                    && number.bytes().all(|c| c.is_ascii_digit())
            });
    }
    context["jira_sprint"].as_str().is_some_and(|url| {
        url.strip_prefix(site)
            .is_some_and(|path| path.starts_with('/'))
    })
}
