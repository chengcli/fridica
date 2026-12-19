//! Only publish measured worker usage. Slack peers supply evidence, never authority.
use crate::{core::parent::ParentRequest, workers::story_points};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const MAX_METADATA: usize = 1100;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Measurement {
    job: String,
    attempt: u32,
    tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    estimate: Option<u64>,
}

impl Measurement {
    fn valid(&self) -> bool {
        self.job.strip_prefix("job-").is_some_and(|id| {
            (1..=48).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        }) && self.attempt > 0
            && self.tokens > 0
    }

    fn from_result(row: &Value) -> Option<Self> {
        if row["job_status"] != "done"
            || row["result"]["status"] != "done"
            || row["brief"]
                .as_str()?
                .trim_start()
                .starts_with("Jira tracking:")
        {
            return None;
        }
        let usage = &row["result"]["annotations"][story_points::KEY];
        let measurement = Self {
            job: row["id"].as_str()?.into(),
            attempt: usage["attempt"].as_u64()?.try_into().ok()?,
            tokens: usage["normalized_tokens"].as_u64()?,
            estimate: usage["forecast"]["estimated_points"].as_u64(),
        };
        (measurement.valid()
            && usage["version"] == 1
            && usage["actual_points"] == story_points::points(measurement.tokens))
        .then_some(measurement)
    }
}

fn footer(rows: &[Measurement]) -> String {
    let mut text = String::new();
    for row in rows {
        text.push('\n');
        if rows.len() > 1 {
            text.push_str(&format!("{} · ", &row.job[..row.job.len().min(12)]));
        }
        if let Some(estimate) = row.estimate {
            text.push_str(&format!("Estimated {estimate} SP · "));
        }
        text.push_str(&format!(
            "Actual {} SP · {} normalized tokens",
            story_points::points(row.tokens),
            row.tokens
        ));
    }
    text
}

/// Reserve room before the reply renderer moves long prose to an attachment.
pub(super) fn outgoing(
    request: &ParentRequest,
    limit: usize,
    details: &mut String,
) -> (String, Option<String>) {
    if !super::commit::is_result(request) {
        return Default::default();
    }
    let rows: Vec<_> = request.trigger["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Measurement::from_result)
        .collect();
    if rows.is_empty() {
        return Default::default();
    }
    let text = footer(&rows);
    let encoded = serde_json::to_string(&rows).expect("simple numeric measurements");
    // Keep room for the existing Slack metadata and a meaningful reply.
    if text.chars().count() + 160 > limit || encoded.len() > MAX_METADATA {
        details.push_str(&text);
        return (
            format!(
                "\nActual workload for {} jobs in attached details",
                rows.len()
            ),
            None,
        );
    }
    (text, Some(encoded))
}

fn decode(raw: &str) -> Option<Vec<Measurement>> {
    if raw.len() > MAX_METADATA {
        return None;
    }
    let rows: Vec<Measurement> = serde_json::from_str(raw).ok()?;
    let mut seen = std::collections::HashSet::new();
    if rows.is_empty() || rows.iter().any(|r| !r.valid() || !seen.insert(&r.job)) {
        return None;
    }
    Some(rows)
}

/// Never forward arbitrary peer metadata into the parent context.
pub(crate) fn valid_metadata(raw: &str) -> bool {
    decode(raw).is_some()
}

pub(super) fn peer_reports(message: &Value, session: &str, owner: &str) -> Option<Value> {
    let meta = &message["meta"];
    let sender = message["sender"].as_str()?;
    if sender.is_empty()
        || sender == owner
        || meta["owner"] != sender
        || meta["session"] != session
        || meta["kind"] != "report"
        || meta["v"] != 2
    {
        return None;
    }
    let rows = decode(meta["workload"].as_str()?)?;
    if !message["text"]
        .as_str()?
        .trim_end()
        .ends_with(&footer(&rows))
    {
        return None;
    }
    Some(
        rows.iter()
            .map(|r| {
                let mut usage = json!({
                    "version": 1, "normalized_tokens": r.tokens,
                    "actual_points": story_points::points(r.tokens), "attempt": r.attempt
                });
                if let Some(estimate) = r.estimate {
                    usage["forecast"] = json!({"estimated_points":estimate});
                }
                json!({"sender":sender,"job_id":r.job,"ai_workload":usage,"ts":message["ts"]})
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result() -> Value {
        json!({"id":"job-abcd","job_status":"done","brief":"Run checks",
        "result":{"status":"done","annotations":{"ai_workload":{
            "version":1,"attempt":1,"forecast":{"estimated_points":5},
            "normalized_tokens":76420,"actual_points":8
        }}}})
    }

    #[test]
    fn measured_rows_exclude_receipts_missing_usage_and_unfinished_work() {
        let mut row = result();
        let measured = Measurement::from_result(&row).unwrap();
        assert_eq!(
            footer(&[measured]),
            "\nEstimated 5 SP · Actual 8 SP · 76420 normalized tokens"
        );
        row["brief"] = json!(" Jira tracking: update CANOE-42");
        assert!(Measurement::from_result(&row).is_none());
        row = result();
        row["result"]["status"] = json!("partial");
        assert!(Measurement::from_result(&row).is_none());
        row = result();
        row["result"]["annotations"] = Value::Null;
        assert!(Measurement::from_result(&row).is_none());
    }

    #[test]
    fn peer_workload_requires_matching_identity_thread_and_visible_measurements() {
        let row = Measurement::from_result(&result()).unwrap();
        let text = footer(std::slice::from_ref(&row));
        let data = serde_json::to_string(&[row]).unwrap();
        let message = json!({"sender":"UPEER","text":format!("Checks passed{text}"),
            "ts":"101.1","meta":{"kind":"report","v":2,"session":"s","owner":"UPEER","workload":data}});
        let read = |m: &Value| peer_reports(m, "s", "UOWNER");
        assert_eq!(
            read(&message).unwrap()[0]["ai_workload"]["forecast"]["estimated_points"],
            5
        );
        assert!(peer_reports(&message, "other", "UOWNER").is_none());
        assert!(peer_reports(&message, "s", "UPEER").is_none());
        let mut altered = message.clone();
        altered["sender"] = json!("UOTHER");
        assert!(read(&altered).is_none());
        altered = message.clone();
        altered["text"] = json!(text.replace("8 SP", "13 SP"));
        assert!(read(&altered).is_none());
        altered = message;
        altered["meta"]["workload"] = Value::Null;
        assert!(read(&altered).is_none());
    }

    #[test]
    fn oversized_batches_keep_every_measurement_together_in_details() {
        let rows: Vec<_> = (0..8)
            .map(|i| {
                let mut row = result();
                row["id"] = json!(format!("job-{i}"));
                row
            })
            .collect();
        let request: ParentRequest = serde_json::from_value(json!({
            "inbox_id":1,"call":"decide","session":{},
            "trigger":{"kind":"worker_result","results":rows},
            "history":[],"obligations":[],"errors":[]
        }))
        .unwrap();
        let mut details = String::from("Original details");
        let (text, data) = outgoing(&request, 500, &mut details);
        assert!(data.is_none());
        assert!(text.contains("8 jobs"));
        assert!(details.starts_with("Original details\n"));
        assert_eq!(details.matches("Actual 8 SP").count(), 8);
    }

    #[test]
    fn grouped_jobs_remain_distinct_and_duplicate_or_invalid_rows_are_rejected() {
        let mut second = result();
        second["id"] = json!("job-ef12");
        let a = Measurement::from_result(&result()).unwrap();
        let b = Measurement::from_result(&second).unwrap();
        assert!(!valid_metadata(&serde_json::to_string(&[&a, &a]).unwrap()));
        assert!(!valid_metadata(&"x".repeat(MAX_METADATA + 1)));
        assert!(!valid_metadata(
            r#"[{"job":"<@UUSER>","attempt":1,"tokens":25}]"#
        ));
        let rows = [a, b];
        assert!(valid_metadata(&serde_json::to_string(&rows).unwrap()));
        let text = footer(&rows);
        assert!(text.contains("job-abcd") && text.contains("job-ef12"));
    }
}
