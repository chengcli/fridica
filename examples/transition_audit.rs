//! Aggregate, read-only checks of retained Fridica transitions. Never emit identities or payloads.
//! A worker_call is a durable intent. A paired completion is a recorded callback, which can
//! be stale, interrupted or failed. Neither event establishes a remote effect.
//! Pending means no later callback was observed inside [start, end). The mutable complete flag
//! reflects the read snapshot, which can include changes made after that interval.
use anyhow::{ensure, Result};
use clap::Parser;
use fridica_store_sqlite::schema;
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::{btree_map::Entry, BTreeMap, BTreeSet},
    path::PathBuf,
};

#[derive(Parser)]
struct Args {
    /// Authorized Fridica SQLite store (requires schema 14).
    state: PathBuf,
    /// Inclusive UTC unix second.
    #[arg(long)]
    start: i64,
    /// Exclusive UTC unix second.
    #[arg(long)]
    end: i64,
}

#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct JobId(String);
#[derive(Deserialize, PartialEq)]
struct WorkerId(String);
#[derive(Deserialize)]
struct Reservation {
    id: JobId,
    worker_id: WorkerId,
}
#[derive(Deserialize)]
struct Commit {
    jobs: Vec<Reservation>,
}
#[derive(Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct Attempt {
    job_id: JobId,
    attempt: u32,
}
#[derive(Deserialize)]
struct Worker {
    worker_id: WorkerId,
}
#[derive(Deserialize)]
struct Intent {
    request: Attempt,
    spec: Worker,
}

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Matched,
    #[default]
    Inconclusive,
    Conflict,
}

#[derive(Default, Serialize)]
struct Report {
    status: Status,
    start: i64,
    end: i64,
    schema_version: usize,
    actor_commits: usize,
    external_delegations: usize,
    // Reservations are distinct jobs. Retrying one job adds another attempt.
    reservations: usize,
    reservations_without_call: usize,
    intents: usize,
    matched_intents: usize,
    paired_completions: usize,
    missing_reservations: usize,
    unmatched_completions: usize,
    pending_intents: usize,
    incomplete_rows: usize,
    conflicts: usize,
}

fn audit(db: &Connection, start: i64, end: i64) -> Result<Report> {
    ensure!(start < end, "expected a nonempty observation interval");
    let mut report = Report {
        start,
        end,
        schema_version: schema::version(db)?,
        ..Report::default()
    };
    ensure!(report.schema_version == 14, "expected Fridica schema 14");
    let mut query = db.prepare(
        "SELECT kind, complete, payload_json FROM replay_events
         WHERE time >= ? AND time < ?
         AND kind IN ('actor_commit','external_delegate','worker_call','worker_completion')
         ORDER BY seq",
    )?;
    let mut rows = query.query(params![start, end])?;
    let mut jobs = BTreeMap::new();
    let mut calls = BTreeSet::new();
    let mut completions = BTreeSet::new();
    while let Some(row) = rows.next()? {
        let parse = || anyhow::anyhow!("unreadable projection in retained event");
        let kind = row.get_ref(0)?.as_str().map_err(|_| parse())?;
        let complete = row.get::<_, i64>(1)?;
        ensure!(matches!(complete, 0 | 1), "invalid replay completion flag");
        if complete == 0 {
            report.incomplete_rows += 1;
            // A call starts incomplete. Its flag can flip after the window ends.
            if kind != "worker_call" {
                continue;
            }
        }
        let payload = row.get_ref(2)?.as_str().map_err(|_| parse())?;
        match kind {
            "actor_commit" | "external_delegate" => {
                let turn: Commit = serde_json::from_str(payload).map_err(|_| parse())?;
                if kind == "actor_commit" {
                    report.actor_commits += 1;
                } else {
                    report.external_delegations += 1;
                }
                for job in turn.jobs {
                    ensure!(
                        !job.id.0.is_empty() && !job.worker_id.0.is_empty(),
                        "invalid binding"
                    );
                    match jobs.entry(job.id) {
                        Entry::Vacant(slot) => {
                            slot.insert((job.worker_id, false));
                        }
                        Entry::Occupied(_) => report.conflicts += 1,
                    }
                }
            }
            "worker_call" => {
                let intent: Intent = serde_json::from_str(payload).map_err(|_| parse())?;
                ensure!(
                    intent.request.attempt > 0
                        && !intent.request.job_id.0.is_empty()
                        && !intent.spec.worker_id.0.is_empty(),
                    "invalid worker intent"
                );
                let job = jobs.get_mut(&intent.request.job_id);
                if !calls.insert(intent.request) {
                    report.conflicts += 1;
                    continue;
                }
                match job {
                    Some((bound, called)) => {
                        *called = true;
                        if *bound == intent.spec.worker_id {
                            report.matched_intents += 1;
                        } else {
                            report.conflicts += 1;
                        }
                    }
                    // Retention or the left edge of the query can hide a prior commit.
                    None => report.missing_reservations += 1,
                }
            }
            "worker_completion" => {
                let key: Attempt = serde_json::from_str(payload).map_err(|_| parse())?;
                ensure!(
                    key.attempt > 0 && !key.job_id.0.is_empty(),
                    "invalid completion"
                );
                let observed = calls.contains(&key);
                if !completions.insert(key) {
                    report.conflicts += 1;
                } else if observed {
                    report.paired_completions += 1;
                } else {
                    // Admission failures and cached redelivery can bypass worker_call.
                    report.unmatched_completions += 1;
                }
            }
            _ => unreachable!(),
        }
    }
    report.reservations = jobs.len();
    report.reservations_without_call = jobs.values().filter(|(_, called)| !called).count();
    report.intents = calls.len();
    report.pending_intents = report.intents - report.paired_completions;
    report.status = if report.conflicts > 0 {
        Status::Conflict
    } else if report.intents > 0
        && report.reservations_without_call == 0
        && report.missing_reservations == 0
        && report.incomplete_rows == 0
        && report.pending_intents == 0
        && report.unmatched_completions == 0
    {
        Status::Matched
    } else {
        Status::Inconclusive
    };
    Ok(report)
}

fn main() -> Result<()> {
    let args = Args::parse();
    let mut db = Connection::open_with_flags(args.state, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
    // Pin the schema check and event scan to one read snapshot.
    let snapshot = db.transaction()?;
    let report = audit(&snapshot, args.start, args.end)?;
    drop(snapshot);
    println!("{}", serde_json::to_string(&report)?);
    match report.status {
        Status::Matched => Ok(()),
        Status::Conflict => anyhow::bail!("conflicting worker observations"),
        Status::Inconclusive => anyhow::bail!("inconclusive observation window"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    type Event = (&'static str, Value);

    fn retained(events: &[Event]) -> Result<Connection> {
        let mut db = Connection::open_in_memory()?;
        schema::migrate(&mut db)?;
        for (kind, event) in events {
            db.execute(
                "INSERT INTO replay_events(kind,time,payload_json) VALUES(?,1,?)",
                params![kind, event.to_string()],
            )?;
        }
        Ok(db)
    }

    fn fixture(events: &[Event]) -> Result<Report> {
        audit(&retained(events)?, 1, 2)
    }

    fn jobs() -> Value {
        json!({"jobs":[{"id":"j","worker_id":"w"}]})
    }

    fn call(attempt: u32, worker: &str) -> Event {
        (
            "worker_call",
            json!({"request":{"job_id":"j","attempt":attempt},"spec":{"worker_id":worker}}),
        )
    }

    fn finish(attempt: u32) -> Event {
        (
            "worker_completion",
            json!({"job_id":"j","attempt":attempt,"completion":{"interrupted":false}}),
        )
    }

    #[test]
    fn soft_plans_do_not_authorize_jobs() -> Result<()> {
        let good = fixture(&[
            ("parent_result", jobs()),
            ("actor_commit", jobs()),
            call(1, "w"),
            finish(1),
        ])?;
        assert_eq!(good.status, Status::Matched);
        assert_eq!((good.start, good.end, good.schema_version), (1, 2, 14));
        assert_eq!(
            (
                good.matched_intents,
                good.paired_completions,
                good.conflicts
            ),
            (1, 1, 0)
        );
        let absent = fixture(&[("parent_result", jobs()), call(1, "w"), finish(1)])?;
        assert_eq!(absent.missing_reservations, 1);
        assert_eq!(absent.status, Status::Inconclusive);
        Ok(())
    }

    #[test]
    fn binding_and_attempt_are_independent() -> Result<()> {
        let r = fixture(&[("actor_commit", jobs()), call(1, "other"), finish(2)])?;
        assert_eq!(r.status, Status::Conflict);
        assert_eq!(
            (r.conflicts, r.unmatched_completions, r.pending_intents),
            (1, 1, 1)
        );
        assert!(fixture(&[("worker_call", json!({"request":{}}))]).is_err());
        Ok(())
    }

    #[test]
    fn external_retry_has_two_attempts_for_one_reservation() -> Result<()> {
        let r = fixture(&[
            ("external_delegate", jobs()),
            call(1, "w"),
            finish(1),
            call(2, "w"),
            finish(2),
        ])?;
        assert_eq!(r.status, Status::Matched);
        assert_eq!((r.actor_commits, r.external_delegations), (0, 1));
        assert_eq!(
            (r.reservations, r.matched_intents, r.paired_completions),
            (1, 2, 2)
        );
        Ok(())
    }

    #[test]
    fn pending_call_is_checked_even_before_its_flag_flips() -> Result<()> {
        let db = retained(&[("actor_commit", jobs()), call(1, "w")])?;
        db.execute(
            "UPDATE replay_events SET complete=0 WHERE kind='worker_call'",
            [],
        )?;
        let pending = audit(&db, 1, 2)?;
        assert_eq!(pending.status, Status::Inconclusive);
        assert_eq!(
            (
                pending.incomplete_rows,
                pending.matched_intents,
                pending.pending_intents
            ),
            (1, 1, 1)
        );

        db.execute(
            "UPDATE replay_events SET complete=1 WHERE kind='worker_call'",
            [],
        )?;
        db.execute(
            "INSERT INTO replay_events(kind,time,payload_json) VALUES('worker_completion',2,?)",
            [finish(1).1.to_string()],
        )?;
        let same_window = audit(&db, 1, 2)?;
        assert_eq!(same_window.status, Status::Inconclusive);
        assert_eq!(
            (
                same_window.incomplete_rows,
                same_window.matched_intents,
                same_window.pending_intents
            ),
            (0, 1, 1)
        );
        assert_eq!(audit(&db, 1, 3)?.status, Status::Matched);
        let next = audit(&db, 2, 3)?;
        assert_eq!(
            (next.status, next.unmatched_completions),
            (Status::Inconclusive, 1)
        );
        Ok(())
    }

    #[test]
    fn duplicates_cannot_reopen_a_completed_attempt() -> Result<()> {
        let r = fixture(&[
            ("actor_commit", jobs()),
            call(1, "w"),
            finish(1),
            call(1, "w"),
            finish(1),
        ])?;
        assert_eq!(r.status, Status::Conflict);
        assert_eq!((r.intents, r.paired_completions, r.conflicts), (1, 1, 2));
        let orphan = fixture(&[finish(1), finish(1)])?;
        assert_eq!((orphan.unmatched_completions, orphan.conflicts), (1, 1));
        Ok(())
    }

    #[test]
    fn an_unobserved_reservation_prevents_full_coverage() -> Result<()> {
        let batch = json!({"jobs":[{"id":"j","worker_id":"w"},{"id":"j2","worker_id":"w"}]});
        let r = fixture(&[("actor_commit", batch), call(1, "w"), finish(1)])?;
        assert_eq!(r.status, Status::Inconclusive);
        assert_eq!((r.reservations, r.reservations_without_call), (2, 1));
        Ok(())
    }

    #[test]
    fn an_incomplete_call_can_reveal_a_binding_conflict() -> Result<()> {
        let db = retained(&[("actor_commit", jobs()), call(1, "other")])?;
        db.execute(
            "UPDATE replay_events SET complete=0 WHERE kind='worker_call'",
            [],
        )?;
        assert_eq!(audit(&db, 1, 2)?.status, Status::Conflict);
        db.execute(
            "UPDATE replay_events SET complete=2 WHERE kind='worker_call'",
            [],
        )?;
        assert!(audit(&db, 1, 2).is_err());
        Ok(())
    }
}
