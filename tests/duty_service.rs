//! One DutyService schedule against Fridica's SQLite decision ledger. The
//! scheduling rule and the recovery fault are both local to this experiment.
use anyhow::{ensure, Context, Result};
use fridica::{
    core::store::{CoordinationRecord, Store as _},
    store::Store,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const STREAM: &str = "test/duty-service";

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
enum Slot {
    A,
    B,
}
use Slot::{A, B};

#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct State {
    pending: BTreeSet<Slot>,
    cursor: Slot,
}

#[derive(Debug)]
enum Step {
    Init,
    Serve,
    ReenrollA,
    ResetCursor,
}

async fn read(store: &Store) -> Result<State> {
    let record = store
        .transact(|u| u.latest_decision(STREAM))
        .await?
        .context("missing duty snapshot")?;
    Ok(serde_json::from_str(&record.projection)?)
}

async fn step(store: &Store, action: Step) -> Result<State> {
    store
        .transact(move |u| {
            let previous = u.latest_decision(STREAM)?;
            let expected = previous.as_ref().map_or(0, |r| r.revision);
            let state = if matches!(action, Step::Init) {
                ensure!(previous.is_none(), "already initialized");
                State {
                    pending: [A, B].into(),
                    cursor: A,
                }
            } else {
                let mut state: State = serde_json::from_str(
                    &previous.context("uninitialized duty stream")?.projection,
                )?;
                match action {
                    Step::Serve => {
                        let slot = state
                            .pending
                            .get(&state.cursor)
                            .or_else(|| state.pending.first())
                            .copied()
                            .context("no duty due")?;
                        state.pending.remove(&slot);
                        state.cursor = match slot {
                            A => B,
                            B => A,
                        };
                    }
                    Step::ReenrollA => ensure!(state.pending.insert(A), "A still due"),
                    Step::ResetCursor => state.cursor = A,
                    Step::Init => unreachable!(),
                }
                state
            };
            let revision = expected + 1;
            let record = CoordinationRecord {
                stream: STREAM.into(),
                origin: "scheduler".into(),
                command_id: revision.to_string(),
                digest: format!("{expected}/{action:?}"),
                revision,
                projection: serde_json::to_string(&state)?,
                created: revision as f64,
            };
            ensure!(u.append_decision(&record)?, "duty revision conflict");
            Ok(())
        })
        .await?;
    // Observe the committed projection in a separate transaction.
    read(store).await
}

#[derive(Serialize)]
struct Trace {
    case: &'static str,
    states: [State; 5],
}

#[tokio::test]
async fn cursor_survives_reopen_and_breaks_the_reenrollment_cycle() -> Result<()> {
    for reset in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.sqlite3");
        let store = Store::open(path.clone()).await?;
        let initial = step(&store, Step::Init).await?;
        let first = step(&store, Step::Serve).await?;
        assert_eq!(first.pending, [B].into());
        assert_eq!(first.cursor, B);
        store.close().await?;

        let store = Store::open(path).await?;
        let reloaded = read(&store).await?;
        assert_eq!(reloaded, first);
        // Both stores recovered correctly. Only the mutant loses its cursor
        // during recovery, installing the initial value while retaining B.
        let recovered = if reset {
            step(&store, Step::ResetCursor).await?
        } else {
            reloaded
        };
        let reenrolled = step(&store, Step::ReenrollA).await?;
        let second = step(&store, Step::Serve).await?;
        store.close().await?;
        assert_eq!(second.pending, if reset { [B] } else { [A] }.into());
        let trace = Trace {
            case: if reset { "reset" } else { "durable" },
            states: [initial, first, recovered, reenrolled, second],
        };
        println!("DUTY_TRACE {}", serde_json::to_string(&trace)?);
    }
    Ok(())
}
