//! Keep the primary Jira reference on the Slack thread after a tracking job succeeds.
use crate::{config::Config, research::Service};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(PartialEq)]
pub(super) enum Target {
    Issue(String),
    Sprint(String),
}

impl Target {
    fn parse(line: &str) -> Option<Self> {
        static ISSUE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"^https://[a-zA-Z0-9-]+\.atlassian\.net/browse/[A-Z][A-Z0-9_]*-[1-9][0-9]*$",
            )
            .unwrap()
        });
        static SPRINT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"^https://[a-zA-Z0-9-]+\.atlassian\.net/issues/\?jql=sprint%20%3D%20[1-9][0-9]*$",
            )
            .unwrap()
        });
        if let Some(url) = line.strip_prefix("Jira sprint: ") {
            return SPRINT.is_match(url).then(|| Self::Sprint(url.to_owned()));
        }
        let url = line.strip_prefix("Jira issue: ")?;
        ISSUE.is_match(url).then(|| Self::Issue(url.to_owned()))
    }
}

pub(super) fn target_from_result(config: &Config, trigger: &Value) -> Option<Target> {
    let mut issues = trigger["results"].as_array()?.iter().filter_map(|row| {
        if row["job_status"] != "done"
            || row["result"]["status"] != "done"
            || !row["brief"].as_str()?.starts_with("Jira tracking:")
        {
            return None;
        }
        let machine = config.machines.get(row["machine"].as_str()?)?;
        let workspace = machine.workspace(row["workspace"].as_str()?)?;
        if !Service::Jira.available(config, &machine.name, &workspace.policy) {
            return None;
        }
        let report = row["result"]["report"].as_str()?;
        Target::parse(report.trim_end().lines().last()?)
    });
    let primary = issues.next()?;
    issues.all(|url| url == primary).then_some(primary)
}
