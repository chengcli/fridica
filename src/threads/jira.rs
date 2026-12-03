//! Keep the primary issue reference on the Slack thread after a tracking job succeeds.
use crate::{config::Config, research::Service};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

pub(super) fn issue_from_result<'a>(config: &Config, trigger: &'a Value) -> Option<&'a str> {
    static ISSUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^https://[a-zA-Z0-9-]+\.atlassian\.net/browse/[A-Z][A-Z0-9_]*-[1-9][0-9]*$")
            .unwrap()
    });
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
        let url = report
            .trim_end()
            .lines()
            .last()?
            .strip_prefix("Jira issue: ")?;
        ISSUE.is_match(url).then_some(url)
    });
    let primary = issues.next()?;
    issues.all(|url| url == primary).then_some(primary)
}
