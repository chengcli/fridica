//! Workload calibration for worker jobs. Keep raw counts for recalibration.
use fridica_agent::usage::Usage;
use fridica_core::store::JobView;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) const KEY: &str = "ai_workload";

pub(crate) fn points(tokens: u64) -> u64 {
    // Compare distances in token units so the midpoint rounds up.
    let (mut low, mut high) = (1_u128, 2_u128);
    while u128::from(tokens) * 2 >= (low + high) * 10_000 {
        (low, high) = (high, low + high);
    }
    low as u64
}

pub(crate) fn measurement(usage: Usage, backend: &str, attempt: u32) -> Value {
    // Count cached reads at 10%, fresh input at 100% and output at 200%.
    let normalized = usage
        .input
        .saturating_add(usage.output.saturating_mul(2))
        .saturating_add(usage.cached.div_ceil(10));
    json!({"version":1,"backend":backend,"attempt":attempt,"tokens":usage,
        "actual_tokens":usage.total(),"normalized_tokens":normalized,
        "actual_points":points(normalized)})
}

/// Only expose aggregate statistics to the parent, never other threads' text.
pub(crate) fn estimates(jobs: &[JobView]) -> BTreeMap<String, Value> {
    let mut samples: BTreeMap<String, Vec<(u64, u64)>> = BTreeMap::new();
    for job in jobs {
        if job.status != "done" || job.brief.trim_start().starts_with("Jira tracking:") {
            continue;
        }
        let Some(result) = job
            .result_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
        else {
            continue;
        };
        let data = &result["annotations"][KEY];
        if result["status"] != "done" || data["version"] != 1 || data["attempt"] != 1 {
            continue;
        }
        if let (Some(norm), Some(raw)) = (
            data["normalized_tokens"].as_u64(),
            data["actual_tokens"].as_u64(),
        ) {
            samples
                .entry(job.role.clone())
                .or_default()
                .push((norm, raw));
        }
    }
    samples
        .into_iter()
        .map(|(role, mut rows)| {
            rows.sort_unstable();
            let (normalized, tokens) = rows[rows.len() / 2];
            let estimate = json!({
                "estimated_points":points(normalized),
                "estimated_tokens":tokens,
                "samples":rows.len()
            });
            (role, estimate)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nearest_fibonacci_and_disjoint_weights() {
        assert_eq!(
            [1, 14999, 15000, 30000, 40000, 78000, 210000, 340000].map(points),
            [1, 1, 2, 3, 5, 8, 21, 34]
        );
        let row = measurement(
            Usage {
                input: 10000,
                cached: 100000,
                output: 15000,
            },
            "codex",
            1,
        );
        assert_eq!(row["actual_tokens"], 125000);
        assert_eq!(row["normalized_tokens"], 50000);
        assert_eq!(row["actual_points"], 5);
    }

    #[test]
    fn median_ignores_tracking_retries_and_incomplete_work() {
        let job = |input, attempt, brief: &str, status: &str| {
            let usage = measurement(
                Usage {
                    input,
                    ..Default::default()
                },
                "claude",
                attempt,
            );
            let result = json!({"status":status,"annotations":{KEY:usage}});
            JobView {
                role: "review".into(),
                status: "done".into(),
                brief: brief.into(),
                result_json: Some(result.to_string()),
                ..Default::default()
            }
        };
        let rows = [
            job(10000, 1, "", "done"),
            job(80000, 1, "", "done"),
            job(30000, 1, "", "done"),
            job(999999, 1, "Jira tracking: sync", "done"),
            job(1, 2, "", "done"),
            job(2, 1, "", "partial"),
        ];
        assert_eq!(
            estimates(&rows)["review"],
            json!({"estimated_points":3,"estimated_tokens":30000,"samples":3})
        );
    }
}
