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

    pub(crate) fn matches_site(&self, url: &str) -> bool {
        url.strip_prefix(&self.site)
            .is_some_and(|path| path.starts_with('/'))
    }

    pub(crate) fn matches_issue(&self, url: &str) -> bool {
        url.strip_prefix(&format!("{}/browse/{}-", self.site, self.project))
            .is_some_and(|number| {
                !number.starts_with('0')
                    && !number.is_empty()
                    && number.bytes().all(|c| c.is_ascii_digit())
            })
    }
}
