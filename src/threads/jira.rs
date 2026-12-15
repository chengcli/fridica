//! Bind Jira tracking to a thread and attribute updates to the originating work.
use crate::core::parent::ParentRequest;
use crate::{config::Config, research::Service};
use chrono::{DateTime, SecondsFormat};
use fridica_core::store::{JobView, Unit};
use regex::Regex;
use serde_json::{json, Value};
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

/// A report describes one observation of the source job. The time belongs to
/// that event, even when Jira tracking or a retry happens hours later.
fn worker_report(job: &JobView, result: &Value, notes: &[Value]) -> Option<Value> {
    if job.brief.trim_start().starts_with("Jira tracking:") {
        return None;
    }
    let (at, progress) = match job.status.as_str() {
        "queued" if job.attempt == 0 => (job.queued_at, "Queued"),
        // A retried job keeps its original queued_at. Wait for the new start.
        "queued" => return None,
        "running" => notes
            .iter()
            .find(|n| n["job_id"] == job.id && n["worker_id"] == job.worker_id)
            .and_then(|n| Some((n["at"].as_f64()?, n["note"].as_str()?)))
            .unwrap_or((job.started_at, "Started")),
        _ => (
            job.finished_at,
            result["summary"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(&job.status),
        ),
    };
    if !at.is_finite() || at <= 0. {
        return None;
    }
    let at = DateTime::from_timestamp_millis((at * 1000.).round() as i64)?;
    let mut row = json!({
        "job_id":job.id, "worker_id":job.worker_id, "role":job.role,
        "task":job.brief.chars().take(480).collect::<String>(),
        "status":job.status, "progress":progress.chars().take(240).collect::<String>(),
        "reported_at":at.to_rfc3339_opts(SecondsFormat::Millis, true),
    });
    let sources = [
        job.brief.as_str(),
        progress,
        result["report"].as_str().unwrap_or_default(),
    ];
    let pull_requests: Vec<_> =
        crate::github::links::matching_links(sources, |link| link.kind == "pull")
            .into_iter()
            .map(|link| link.url())
            .collect();
    if !pull_requests.is_empty() {
        row["pull_requests"] = pull_requests.into();
    }
    if let Some(status) = result["status"].as_str() {
        row["result_status"] = json!(status);
    }
    Some(row)
}

pub(super) fn attach_reports(
    u: &mut dyn Unit,
    request: &mut ParentRequest,
    config: &Config,
) -> anyhow::Result<()> {
    use crate::config::jira::matches_target;
    use crate::workers::story_points;
    if !config.jira.enabled {
        return Ok(());
    }
    let context = &request.session["context"];
    let table = config
        .jira
        .bot_table
        .as_ref()
        .is_some_and(|t| matches_target(&t.site, &t.project, context));
    let fields = &config.jira.story_points;
    let points = (matches_target(&fields.site, &fields.project, context)
        || (!context["jira_issue"].is_string() && !context["jira_sprint"].is_string()))
    .then_some(fields);
    if !table && points.is_none() {
        return Ok(());
    }
    let is_result = matches!(
        request.trigger["kind"].as_str(),
        Some("worker_result" | "worker_interrupted")
    );
    let session = request.session["id"].as_str().unwrap_or_default();
    if !crate::workers::supervisor::owns_slack_root(
        session,
        &config.slack.workspace,
        &config.owner.slack_user,
        &u.thread_messages(session, -1)?,
    ) {
        return Ok(());
    }
    if request.trigger["kind"] == "message"
        && matches_target(&fields.site, &fields.project, context)
    {
        if let Some(reports) = super::workload::peer_reports(
            &request.trigger["message"],
            session,
            &config.owner.slack_user,
        ) {
            request.session["jira_peer_reports"] = reports;
        }
    }
    if let Some(fields) = points {
        request.session["jira_story_points"] =
            json!({"fields":fields,"by_role":story_points::estimates(&u.all_jobs(64)?)});
    }
    let session = request.session["id"].as_str().unwrap_or_default();
    let work = &request.session["work"];
    let candidates = if is_result {
        &request.trigger["results"]
    } else if matches!(
        request.trigger["kind"].as_str(),
        Some("message" | "owner_instruction" | "charter")
    ) {
        &work["jobs"]
    } else {
        return Ok(());
    };
    let Some(candidates) = candidates.as_array().filter(|rows| {
        rows.iter().any(|r| {
            !r["brief"]
                .as_str()
                .is_some_and(|s| s.trim_start().starts_with("Jira tracking:"))
        })
    }) else {
        return Ok(());
    };
    let jobs = if is_result {
        // The store's thread view has each job's actual completion timestamp.
        u.thread_jobs(session)?
    } else {
        // Active jobs alone suffice for an owner's status/sync request.
        let active = work["busy"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .filter_map(Value::as_u64)
            .sum::<u64>();
        u.active_jobs(active as usize)?
    };
    let notes = work["progress"].as_array().map_or(&[][..], Vec::as_slice);
    let reports: Vec<_> = jobs
        .iter()
        .filter(|job| job.session_id == session)
        .filter_map(|job| {
            let source = candidates.iter().find(|r| r["id"] == job.id)?;
            let mut report = worker_report(job, &source["result"], notes)?;
            if points.is_some() {
                let usage = &source["result"]["annotations"][story_points::KEY];
                let context = &request.session["context"];
                let same_target = usage["jira_target"].is_null()
                    || usage["jira_target"] == context["jira_issue"]
                    || usage["jira_target"] == context["jira_sprint"];
                if same_target && usage["version"] == 1 {
                    report[story_points::KEY] = usage.clone();
                }
            }
            Some(report)
        })
        .collect();
    if !reports.is_empty() {
        request.session["jira_worker_reports"] = reports.into();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_report_uses_its_own_note_and_preserves_explicit_pr_evidence() {
        let mut job = JobView {
            id: "job-2".into(),
            worker_id: "worker-2".into(),
            status: "running".into(),
            started_at: 12.,
            brief: format!(
                concat!("{} https://github.com/acme/science/issues/34 ",
                    "https://github.com/acme/science/issues/2 https://github.com/acme/science/issues/3 ",
                    "https://github.com/acme/science/pull/34 and #56"),
                "work ".repeat(110)
            ),
            ..Default::default()
        };
        let notes = [
            json!({"job_id":"job-1","worker_id":"worker-1","at":19,"note":"Other work"}),
            json!({"job_id":"job-2","worker_id":"worker-2","at":18.25,"note":"CPU check passed"}),
        ];
        let report = worker_report(&job, &Value::Null, &notes).unwrap();
        assert_eq!(report["progress"], "CPU check passed");
        assert_eq!(report["reported_at"], "1970-01-01T00:00:18.250Z");
        assert_eq!(
            report["pull_requests"],
            json!(["https://github.com/acme/science/pull/34"])
        );
        let started = worker_report(&job, &Value::Null, &[]).unwrap();
        assert_eq!(started["reported_at"], "1970-01-01T00:00:12.000Z");
        job.brief = "Jira tracking: sync the checks".into();
        job.attempt = 2;
        assert!(worker_report(&job, &Value::Null, &notes).is_none());
    }

    /// A worker's checkout can be main, a merge commit or another ref, so its
    /// commit is never reported as the PR head.
    #[test]
    fn a_clean_checkout_of_another_ref_is_not_reported_as_the_pr_head() {
        let job = JobView {
            id: "job-3".into(),
            status: "done".into(),
            finished_at: 30.,
            brief: "Review https://github.com/acme/science/pull/34 against main".into(),
            ..Default::default()
        };
        let main = "decd232b79229c84da0f13fc5921fe170fbc481d";
        let result = json!({"summary":"Reviewed","report":"",
            "machine_state":{"branch":"main","commit":main,"dirty":false,"notes":""}});
        let row = worker_report(&job, &result, &[]).unwrap();
        assert_eq!(
            row["pull_requests"],
            json!(["https://github.com/acme/science/pull/34"])
        );
        assert!(
            row.get("head").is_none() && !row.to_string().contains(main),
            "{row}"
        );
        let prompt = include_str!("../../assets/prompts/jira-bot-table.md");
        assert!(prompt.contains("neutral label “Fridica”") && !prompt.contains("Slack owner ID"));
        assert!(!prompt.contains("report row's head"));
        // Only a fresh read immediately before the write, with a full SHA, qualifies.
        assert!(prompt.contains("uncached read of that exact PR immediately before the Jira write"));
        assert!(prompt.contains("full 40-character lowercase hexadecimal SHA"));
        assert!(prompt.contains(
            "github_state, the forked context, the brief and worker checkouts do not qualify"
        ));
    }
}
