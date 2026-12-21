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
    #[serde(skip_serializing_if = "Watch::is_default")]
    pub watch: Watch,
}

/// The board watcher (`crate::watch`): how often it reads a sprint and how
/// long an issue may sit idle for its story points.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Watch {
    /// Compare condition-set decisions locally without emitting extra asks.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shadow: bool,
    /// Exact owner-started sessions that opt into Slack board updates.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub board_threads: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rulings: Option<Rulings>,
    pub enabled: bool,
    pub interval_minutes: u32,
    /// An issue is stalled when idle longer than this multiple of
    /// points x hours per point.
    pub factor: f64,
    /// Hours of wall clock one story point is expected to take.
    pub hours_per_point: f64,
    /// Take the rate from the project's finished issues instead, once it
    /// has `min_samples` of them in the last `calibration_days`.
    pub learn: bool,
    /// Minimum regular idle allowance, before applying the priority weight.
    pub min_hours: f64,
    /// For an issue without an estimate.
    pub default_points: f64,
    pub calibration_days: u32,
    pub min_samples: usize,
}

/// Jira Cloud account IDs, scoped to the configured story-points site and project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rulings {
    pub pi_account_id: String,
    pub suggestion_account_id: String,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            shadow: false,
            board_threads: vec![],
            rulings: None,
            enabled: true,
            interval_minutes: 30,
            factor: 2.,
            hours_per_point: 2.,
            learn: false,
            min_hours: 12.,
            default_points: 3.,
            calibration_days: 30,
            min_samples: 5,
        }
    }
}

impl Watch {
    pub(super) fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub(super) fn validate(&self) -> Result<()> {
        if let Some(ids) = &self.rulings {
            for id in [&ids.pi_account_id, &ids.suggestion_account_id] {
                ensure!(
                    !id.is_empty()
                        && id.len() <= 128
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b":_-.".contains(&b)),
                    "jira.watch.rulings requires the PI and suggestion author's Jira account IDs"
                );
            }
        }
        let within =
            |value: f64, low: f64, high: f64| value.is_finite() && (low..=high).contains(&value);
        ensure!(
            (5..=1440).contains(&self.interval_minutes),
            "jira.watch.interval_minutes must be between 5 and 1440"
        );
        ensure!(
            within(self.factor, 1., 100.)
                && within(self.hours_per_point, 0.01, 168.)
                && within(self.min_hours, 0., 720.)
                && within(self.default_points, 0.5, 100.),
            "jira.watch needs factor 1-100, hours_per_point 0.01-168, min_hours 0-720 and default_points 0.5-100"
        );
        ensure!(
            (1..=365).contains(&self.calibration_days) && (1..=1000).contains(&self.min_samples),
            "jira.watch needs calibration_days 1-365 and min_samples 1-1000"
        );
        Ok(())
    }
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
pub use fridica_agent::jira::TOKEN_ENV;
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
