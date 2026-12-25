//! What a board says about stalled work. Pure: Jira rows in, findings out.
use crate::config::jira::Watch;
use chrono::{DateTime, NaiveDate};
use serde::Serialize;
use serde_json::{json, Map, Value};

/// A learned rate outside this range is a sign of bad dates, not of pace.
const RATE_RANGE: (f64, f64) = (0.25, 48.);
/// Umbrella items move when their children do, not on their own.
const UMBRELLAS: [&str; 1] = ["Epic"];

/// One issue of a board, as far as the watcher reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub key: String,
    pub summary: String,
    pub kind: String,
    pub status: String,
    /// Jira's status category: `To Do`, `In Progress` or `Done`.
    pub category: String,
    pub assignee: Option<String>,
    pub priority: String,
    pub points: Option<f64>,
    /// Jira's `updated`, as it wrote it and in seconds since the epoch.
    pub updated_text: String,
    pub updated: f64,
    pub created: f64,
    pub started: Option<f64>,
    pub resolved: Option<f64>,
    pub parent: Option<String>,
    pub due: Option<(String, f64)>,
    pub blocks: Vec<String>,
    pub blocked_by: Vec<String>,
    pub ruling: bool,
}

/// Seconds since the epoch for Jira's timestamps (`2026-12-13T16:14-0500`,
/// with or without seconds) and its dates (`2026-12-08`, taken as UTC).
fn seconds(text: &str) -> Option<f64> {
    let text = text.trim();
    for format in ["%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%dT%H:%M%z"] {
        if let Ok(time) = DateTime::parse_from_str(text, format) {
            return Some(time.timestamp_millis() as f64 / 1000.);
        }
    }
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.timestamp_millis() as f64 / 1000.);
    }
    let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp() as f64)
}

/// A custom field's value, however the view spelled it: by ID in `fields`,
/// or under its display name in `customFields` as `{id, value}`.
fn custom<'a>(fields: &'a Value, id: &str) -> Option<&'a Value> {
    if let Some(value) = fields.get(id).filter(|v| !v.is_null()) {
        return Some(value);
    }
    fields["customFields"]
        .as_object()?
        .values()
        .find(|field| field["id"] == id)
        .and_then(|field| field.get("value"))
        .filter(|v| !v.is_null())
}

impl Issue {
    /// `None` for a row the watcher cannot place in time.
    pub fn parse(row: &Value, estimate: &str, start: &str) -> Option<Self> {
        let fields = &row["fields"];
        let time = |name: &str| fields[name].as_str().and_then(seconds);
        let updated_text = fields["updated"].as_str()?.to_owned();
        let mut blocks = vec![];
        let mut blocked_by = vec![];
        for link in fields["issuelinks"].as_array().into_iter().flatten() {
            for direction in ["inward", "outward"] {
                let Some(key) = link[format!("{direction}Issue")]["key"].as_str() else {
                    continue;
                };
                match link["type"][direction].as_str() {
                    Some("is blocked by") => blocked_by.push(key.to_owned()),
                    Some("blocks") => blocks.push(key.to_owned()),
                    _ => {}
                }
            }
        }
        Some(Self {
            key: row["key"].as_str()?.to_owned(),
            summary: fields["summary"].as_str().unwrap_or_default().to_owned(),
            kind: fields["issuetype"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            status: fields["status"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            category: fields["status"]["statusCategory"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            assignee: fields["assignee"]["displayName"]
                .as_str()
                .map(str::to_owned),
            priority: fields["priority"]["name"]
                .as_str()
                .or_else(|| fields["priority"].as_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("Medium")
                .to_owned(),
            points: custom(fields, estimate)
                .and_then(Value::as_f64)
                .filter(|p| p.is_finite() && *p > 0.),
            updated: seconds(&updated_text)?,
            updated_text,
            created: time("created")?,
            started: custom(fields, start)
                .and_then(Value::as_str)
                .and_then(seconds),
            resolved: time("resolutiondate"),
            parent: fields["parent"]["key"].as_str().map(str::to_owned),
            due: fields["duedate"]
                .as_str()
                .and_then(|date| Some((date.into(), seconds(date)?))),
            blocks,
            blocked_by,
            ruling: fields["labels"]
                .as_array()
                .is_some_and(|labels| labels.iter().any(|l| l == "ruling")),
        })
    }

    fn priority_weight(&self) -> f64 {
        match self.priority.as_str() {
            name if name.eq_ignore_ascii_case("Highest") => 0.1,
            name if name.eq_ignore_ascii_case("High") => 0.2,
            name if name.eq_ignore_ascii_case("Low") => 0.8,
            name if name.eq_ignore_ascii_case("Lowest") => 1.0,
            // Medium and unrecognized levels use the default cadence.
            _ => 0.5,
        }
    }

    pub(super) fn umbrella(&self) -> bool {
        UMBRELLAS.contains(&self.kind.as_str())
    }

    /// Work in progress that is not an umbrella issue.
    pub fn watched(&self) -> bool {
        self.category == "In Progress" && !self.umbrella()
    }

    /// Still to be finished.
    pub fn open(&self) -> bool {
        self.category != "Done"
    }
}

/// Hours of wall clock one story point took on this board, and how many
/// finished issues say so: the median of (resolved - started) / points over
/// `done`, or the configured value while there are fewer than `min_samples`.
pub fn rate(done: &[Issue], settings: &Watch) -> (f64, usize) {
    let mut samples: Vec<f64> = done
        .iter()
        .filter(|issue| !issue.umbrella())
        .filter_map(|issue| {
            let hours = (issue.resolved? - issue.started.unwrap_or(issue.created)) / 3600.;
            let rate = hours / issue.points?;
            (rate.is_finite() && rate > 0.).then_some(rate)
        })
        .collect();
    if samples.len() < settings.min_samples {
        return (settings.hours_per_point, samples.len());
    }
    samples.sort_by(f64::total_cmp);
    let middle = samples.len() / 2;
    let median = if samples.len() % 2 == 1 {
        samples[middle]
    } else {
        (samples[middle - 1] + samples[middle]) / 2.
    };
    (median.clamp(RATE_RANGE.0, RATE_RANGE.1), samples.len())
}

/// An issue in progress that has been idle far longer than its points allow.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Finding {
    pub key: String,
    pub summary: String,
    pub status: String,
    pub assignee: Option<String>,
    pub priority: String,
    pub priority_weight: f64,
    pub points: f64,
    /// Whether `points` is the issue's own estimate or the default.
    pub estimated: bool,
    pub idle_hours: f64,
    pub allowance_hours: f64,
    pub updated: String,
    /// How many times the watcher has reported this idle stretch, this one
    /// included.
    pub report: u64,
}

fn round(hours: f64) -> f64 {
    // Keep very short allowances nonzero for display and ordering.
    if hours.abs() < 0.1 {
        hours
    } else {
        (hours * 10.).round() / 10.
    }
}

/// A watched issue's points, allowance and idle time, the last two in
/// hours. Only work in progress is watched, and not an umbrella issue.
fn measure(
    issue: &Issue,
    hours_per_point: f64,
    settings: &Watch,
    now: f64,
) -> Option<(f64, f64, f64)> {
    if !issue.watched() {
        return None;
    }
    let points = issue.points.unwrap_or(settings.default_points);
    let regular = (settings.factor * points * hours_per_point).max(settings.min_hours);
    let allowance = regular * issue.priority_weight();
    Some((points, allowance, (now - issue.updated) / 3600.))
}

/// Issues in progress that are not watched because they are umbrellas, as
/// (key, type).
pub fn umbrellas(issues: &[Issue]) -> Vec<(String, String)> {
    issues
        .iter()
        .filter(|i| i.category == "In Progress" && i.umbrella())
        .map(|i| (i.key.clone(), i.kind.clone()))
        .collect()
}

/// Where one watched issue stands.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Standing {
    pub key: String,
    pub status: String,
    pub assignee: Option<String>,
    pub priority: String,
    pub priority_weight: f64,
    pub points: f64,
    /// False when the issue has no estimate and the default was used.
    pub estimated: bool,
    pub idle_hours: f64,
    pub allowance_hours: f64,
}

/// Every watched issue with its idle time and allowance, nearest its
/// allowance first. This is what `fridica watch --check` shows.
pub fn standing(
    issues: &[Issue],
    hours_per_point: f64,
    settings: &Watch,
    now: f64,
) -> Vec<Standing> {
    let mut rows: Vec<Standing> = issues
        .iter()
        .filter_map(|issue| {
            let (points, allowance, idle) = measure(issue, hours_per_point, settings, now)?;
            Some(Standing {
                key: issue.key.clone(),
                status: issue.status.clone(),
                assignee: issue.assignee.clone(),
                priority: issue.priority.clone(),
                priority_weight: issue.priority_weight(),
                points,
                estimated: issue.points.is_some(),
                idle_hours: round(idle),
                allowance_hours: round(allowance),
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        (b.idle_hours / b.allowance_hours).total_cmp(&(a.idle_hours / a.allowance_hours))
    });
    rows
}

/// The stalled issues to report now, and the record to keep for next time.
///
/// `alerted` is the last record: per issue key, the `updated` value it was
/// reported at and how many times. An idle stretch is reported when it
/// passes the allowance, then again each time a further allowance passes;
/// any Jira activity starts a new stretch.
pub fn stalled(
    issues: &[Issue],
    hours_per_point: f64,
    settings: &Watch,
    alerted: &Value,
    now: f64,
) -> (Vec<Finding>, Value) {
    let mut findings = Vec::new();
    let mut record = Map::new();
    for issue in issues {
        let Some((points, allowance, idle)) = measure(issue, hours_per_point, settings, now) else {
            continue;
        };
        if idle <= allowance {
            continue;
        }
        let before = &alerted[&issue.key];
        let reports = if before["updated"] == issue.updated_text.as_str() {
            before["reports"].as_u64().unwrap_or(0)
        } else {
            0
        };
        // A late first poll can cross several short priority intervals. Send
        // one current alert, then wait for the next boundary instead of replaying
        // the missed intervals on consecutive polls.
        let last = if reports == 0 {
            0
        } else {
            before["interval"].as_u64().unwrap_or(reports)
        };
        let due = idle > allowance * (last as f64 + 1.);
        if !due {
            // The previous ask still owns this revision.
            record.insert(issue.key.clone(), before.clone());
            continue;
        }
        let reports = reports + 1;
        let mut entry = json!({"updated":issue.updated_text,"reports":reports});
        let interval = ((idle / allowance).ceil() as u64).saturating_sub(1);
        if interval > reports {
            entry["interval"] = json!(interval);
        }
        record.insert(issue.key.clone(), entry);
        findings.push(Finding {
            key: issue.key.clone(),
            summary: issue.summary.chars().take(160).collect(),
            status: issue.status.clone(),
            assignee: issue.assignee.clone(),
            priority: issue.priority.clone(),
            priority_weight: issue.priority_weight(),
            points,
            estimated: issue.points.is_some(),
            idle_hours: round(idle),
            allowance_hours: round(allowance),
            updated: issue.updated_text.clone(),
            report: reports,
        });
    }
    // Longest overdue first.
    findings.sort_by(|a, b| {
        (b.idle_hours / b.allowance_hours).total_cmp(&(a.idle_hours / a.allowance_hours))
    });
    (findings, Value::Object(record))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: f64 = 3600.;

    fn row(key: &str, category: &str, points: Option<f64>, updated: &str) -> Value {
        json!({"key":key,"fields":{
            "summary":format!("Work on {key}"),
            "issuetype":{"name":"Task"},
            "status":{"name":category,"statusCategory":{"name":category}},
            "assignee":{"displayName":"Sihe"},
            "created":"2026-12-01T09:00-0500",
            "updated":updated,
            "customFields":{
                "Story point estimate":{"id":"customfield_10016","value":points},
                "Start date":{"id":"customfield_10015"}}}})
    }

    fn issue(row: &Value) -> Issue {
        Issue::parse(row, "customfield_10016", "customfield_10015").unwrap()
    }

    #[test]
    fn reads_jira_rows_in_either_field_spelling() {
        let parsed = issue(&row(
            "PM-1",
            "In Progress",
            Some(5.),
            "2026-12-13T16:14-0500",
        ));
        assert_eq!(parsed.points, Some(5.));
        assert_eq!(parsed.priority, "Medium");
        assert_eq!(parsed.assignee.as_deref(), Some("Sihe"));
        // 16:14 at UTC-5 is 21:14 UTC.
        assert_eq!(parsed.updated, 1_797_196_440.);
        assert_eq!(parsed.started, None);
        let direct = json!({"key":"PM-2","fields":{
            "status":{"name":"Done","statusCategory":{"name":"Done"}},
            "created":"2026-12-01T09:00:00.000-0500","updated":"2026-12-02T09:00:00.000-0500",
            "resolutiondate":"2026-12-02T09:00:00.000-0500",
            "customfield_10016":2,"customfield_10015":"2026-12-01"}});
        let parsed = issue(&direct);
        assert_eq!(parsed.points, Some(2.));
        assert_eq!(parsed.started, Some(1_796_083_200.));
        assert!(parsed.resolved.is_some() && !parsed.open());
        let undated = json!({"key":"PM-3","fields":{"created":"2026-12-01T09:00-0500"}});
        assert!(Issue::parse(&undated, "customfield_10016", "customfield_10015").is_none());
    }

    #[test]
    fn rate_is_the_median_of_finished_issues_once_there_are_enough() {
        let settings = Watch::default();
        let done = |points: f64, hours: f64| {
            let mut i = issue(&row("PM-1", "Done", Some(points), "2026-12-02T09:00-0500"));
            i.resolved = Some(i.created + hours * HOUR);
            i
        };
        // 2, 3, 4, 6 and 40 hours a point.
        let mut rows = vec![
            done(1., 2.),
            done(2., 6.),
            done(5., 20.),
            done(1., 6.),
            done(1., 40.),
        ];
        assert_eq!(rate(&rows[..4], &settings), (2., 4));
        assert_eq!(rate(&rows, &settings), (4., 5));
        // No estimate, no resolution date and umbrellas are not samples.
        let mut unusable = done(1., 1.);
        unusable.points = None;
        rows.push(unusable);
        let mut epic = done(1., 1.);
        epic.kind = "Epic".into();
        rows.push(epic);
        assert_eq!(rate(&rows, &settings), (4., 5));
        // A wild median is held inside the range.
        let fast: Vec<_> = (0..5).map(|_| done(100., 1.)).collect();
        assert_eq!(rate(&fast, &settings), (0.25, 5));
    }

    #[test]
    fn priority_scales_the_whole_allowance_and_repeat_interval() {
        let settings = Watch::default();
        for (priority, weight, hours) in [
            (json!({"name":"Highest"}), 0.1, 2.),
            (json!({"name":"High"}), 0.2, 4.),
            (json!({"name":"Medium"}), 0.5, 10.),
            (json!(" low "), 0.8, 16.),
            (json!({"name":"Lowest"}), 1., 20.),
            (json!({"name":"Custom"}), 0.5, 10.),
            (json!({"name":"  "}), 0.5, 10.),
            (Value::Null, 0.5, 10.),
        ] {
            let mut raw = row("PM-1", "In Progress", Some(5.), "2026-12-13T16:14-0500");
            raw["fields"]["priority"] = priority;
            let issues = [issue(&raw)];
            let at = issues[0].updated;
            let view = standing(&issues, 2., &settings, at);
            assert_eq!(
                (view[0].priority_weight, view[0].allowance_hours),
                (weight, hours)
            );
            let check = |time, prev: &Value| stalled(&issues, 2., &settings, prev, time);
            let boundary = at + hours * HOUR;
            assert!(check(boundary, &json!({})).0.is_empty());
            let (first, state) = check(boundary + 1., &json!({}));
            assert_eq!(first[0].priority_weight, weight);
            assert_eq!(first[0].allowance_hours, hours);
            assert!(check(boundary + hours * HOUR, &state).0.is_empty());
            assert_eq!(check(boundary + hours * HOUR + 1., &state).0[0].report, 2);
        }
    }

    #[test]
    fn priority_applies_after_the_floor_and_to_learned_rates() {
        let settings = Watch::default();
        let mut raw = row("PM-1", "In Progress", None, "2026-12-13T16:14-0500");
        raw["fields"]["priority"] = json!({"name":"Highest"});
        let issues = [issue(&raw)];
        let at = issues[0].updated;
        assert_eq!(standing(&issues, 2., &settings, at)[0].allowance_hours, 1.2);
        assert_eq!(standing(&issues, 5., &settings, at)[0].allowance_hours, 3.);
        assert!(stalled(&issues, 2., &settings, &json!({}), at + 4320.)
            .0
            .is_empty());
        assert_eq!(
            stalled(&issues, 2., &settings, &json!({}), at + 4321.)
                .0
                .len(),
            1
        );
    }

    #[test]
    fn stalls_only_work_in_progress_past_its_allowance_and_reports_each_stretch_once() {
        let settings = Watch::default();
        let updated = "2026-12-13T16:14-0500";
        let at = 1_797_196_440.;
        let issues: Vec<_> = [
            row("PM-1", "In Progress", Some(5.), updated),
            row("PM-2", "In Progress", None, updated),
            row("PM-3", "To Do", Some(1.), updated),
            row("PM-4", "Done", Some(1.), updated),
        ]
        .iter()
        .map(|raw| Issue {
            priority: "Lowest".into(),
            ..issue(raw)
        })
        .collect();
        // At 2 hours per point, the default 2× factor allows 20 hours for 5 points
        // and 12 hours for an unestimated issue (3 points).
        let (none, record) = stalled(&issues, 2., &settings, &json!({}), at + 12. * HOUR);
        assert!(none.is_empty() && record == json!({}));
        let (found, record) = stalled(&issues, 2., &settings, &json!({}), at + 21. * HOUR);
        let keys: Vec<_> = found.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["PM-2", "PM-1"]);
        assert_eq!(
            (
                found[0].points,
                found[0].estimated,
                found[0].allowance_hours
            ),
            (3., false, 12.)
        );
        assert_eq!(
            (
                found[1].idle_hours,
                found[1].allowance_hours,
                found[1].report
            ),
            (21., 20., 1)
        );
        // The same stretch is not reported again until a further allowance passes.
        let (again, kept) = stalled(&issues, 2., &settings, &record, at + 24. * HOUR);
        assert!(again.is_empty());
        assert_eq!(kept, record);
        let (later, record) = stalled(&issues, 2., &settings, &record, at + 25. * HOUR);
        assert_eq!(later.len(), 1);
        assert_eq!((later[0].key.as_str(), later[0].report), ("PM-2", 2));
        // Activity starts a new stretch and drops the record.
        let mut moved = issues.clone();
        moved[1].updated += 30. * HOUR;
        moved[1].updated_text = "2026-12-14T22:14-0500".into();
        let (found, record) = stalled(&moved, 2., &settings, &record, at + 31. * HOUR);
        assert!(found.is_empty());
        assert_eq!(record["PM-1"]["reports"], 1);
        assert!(record.get("PM-2").is_none());
    }

    #[test]
    fn the_floor_holds_small_issues_and_umbrellas_are_skipped() {
        let settings = Watch::default();
        let at = 1_797_196_440.;
        let mut small = issue(&row(
            "PM-1",
            "In Progress",
            Some(1.),
            "2026-12-13T16:14-0500",
        ));
        // The regular 12-hour floor becomes 6 hours at the default Medium priority.
        let (found, _) = stalled(
            std::slice::from_ref(&small),
            1.,
            &settings,
            &json!({}),
            at + 5. * HOUR,
        );
        assert!(found.is_empty());
        let (found, _) = stalled(
            std::slice::from_ref(&small),
            1.,
            &settings,
            &json!({}),
            at + 7. * HOUR,
        );
        assert_eq!(found[0].allowance_hours, 6.);
        small.kind = "Epic".into();
        let (found, _) = stalled(&[small], 1., &settings, &json!({}), at + 500. * HOUR);
        assert!(found.is_empty());
    }
}
