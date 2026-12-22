//! Scripted planners share a snapshot. Only the trusted host has a SQLite
//! writer. Identities and the approved operation are synthetic test inputs.
use anyhow::{ensure, Context, Result};
use fridica::{
    core::{
        coordination::campaign::{Charter, Command, Dispatch, DispatchAction, Ruling},
        store::{CoordinationRecord, Store as _},
    },
    store::Store,
    threads::coordination::{
        apply, Board, Intent, Operation, OperationKind, Principal, Proposal, Receipt,
    },
};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::Barrier;

// The policy receives a view, never a store handle or a dispatch permit.
fn plan(snapshot: &Receipt, id: &str, choose: impl FnOnce(Board<'_>) -> Operation) -> Proposal {
    Proposal {
        command_id: id.into(),
        expected: snapshot.revision,
        operation: choose(snapshot.projection.board()),
    }
}

fn approved() -> Intent {
    Intent {
        resource: "demo/1".into(),
        operation: OperationKind::JiraTransition,
        payload_digest: "a".repeat(64),
    }
}

mod host {
    use super::*;

    // Private constructor, no Clone or Deserialize. Consuming this witness
    // represents one local attempt. There is no external adapter in this test.
    #[derive(Debug)]
    pub struct Permit(Intent);
    impl Permit {
        pub fn consume(self) -> Intent {
            self.0
        }
    }

    pub async fn commit(
        store: &Store,
        actor: &'static str,
        proposal: Proposal,
    ) -> Result<(Receipt, Option<Permit>)> {
        // The harness supplies the authenticated actor separately from the
        // proposal. apply checks current authority and revision inside the write.
        let source = Principal {
            installation: "local",
            actor,
        };
        let receipt = store
            .transact(move |u| {
                if let Operation::Effect { intent, action } = &proposal.operation {
                    ensure!(
                        matches!(action, DispatchAction::Reserve { .. }) && *intent == approved(),
                        "outside approved scope"
                    );
                }
                apply(u, "trial", "writer", source, proposal, 1.)
            })
            .await?;
        // A failed transaction or replay cannot yield a permit.
        let permit = receipt.reserved.then(|| Permit(approved()));
        Ok((receipt, permit))
    }
}
use host::commit;

async fn latest(store: &Store) -> Result<CoordinationRecord> {
    store
        .transact(|u| u.latest_decision("campaign/v1/trial"))
        .await?
        .context("missing campaign")
}

async fn denied(
    store: &Store,
    actor: &'static str,
    proposal: Proposal,
    reason: &str,
) -> Result<()> {
    let before = latest(store).await?;
    let err = commit(store, actor, proposal).await.unwrap_err();
    assert_eq!(err.to_string(), reason);
    assert_eq!(latest(store).await?, before);
    Ok(())
}

async fn establish(store: &Store) -> Result<(Receipt, Ruling)> {
    let charter: Charter = serde_json::from_value(json!({
        "manager":"manager","writer":"writer","nominators":[],
        "seats":{"review":{"eligible":["primary","alternate"],"requires_cuda":false}},
        "head":"h1","ruling":{"issue":"DEMO-1","generation":1,"proposal":"v1","assignee":"pi"}
    }))?;
    let ruling = charter.ruling.clone();
    let proposal = Proposal {
        command_id: "create".into(),
        expected: 0,
        operation: Operation::Establish { charter },
    };
    Ok((commit(store, "writer", proposal).await?.0, ruling))
}

fn assign(candidate: &str, epoch: u64) -> Command {
    Command::Assign {
        seat: "review".into(),
        candidate: candidate.into(),
        epoch,
    }
}

#[tokio::test]
async fn a_new_manager_can_choose_an_alternative_without_reviving_a_stale_plan() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("db")).await?;
    let (original, _) = establish(&store).await?;
    let before = latest(&store).await?;
    let old = plan(&original, "choose", |b| Operation::Campaign {
        command: assign("primary", b.epoch),
    });
    let rotate = plan(&original, "rotate", |b| Operation::Campaign {
        command: Command::Handover {
            manager: "successor".into(),
            epoch: b.epoch,
        },
    });
    assert_eq!(latest(&store).await?, before);
    let (current, _) = commit(&store, "manager", rotate).await?;
    let alternative = plan(&current, "choose", |b| Operation::Campaign {
        command: assign("alternate", b.epoch),
    });
    let rebased = Proposal {
        expected: current.revision,
        ..old.clone()
    };
    let cases = [
        ("manager", old, "stale campaign revision"),
        ("successor", rebased, "stale or unauthorized manager"),
        (
            "manager",
            alternative.clone(),
            "stale or unauthorized manager",
        ),
    ];
    let rejections = cases.len();
    for (actor, proposal, reason) in cases {
        denied(&store, actor, proposal, reason).await?;
    }
    let (accepted, permit) = commit(&store, "successor", alternative).await?;
    assert!(permit.is_none());
    let assigned = accepted.projection.board().awaiting_acceptance;
    assert_eq!(assigned, [("review", "alternate")]);
    println!(
        "TYPED_COORDINATION {}",
        json!({"case":"handover","denied":rejections,"assigned":assigned.len()})
    );
    Ok(())
}

fn reserve(snapshot: &Receipt, id: &str) -> Proposal {
    plan(snapshot, id, |_| Operation::Effect {
        intent: approved(),
        action: DispatchAction::Reserve {
            observed_revision: snapshot.revision,
        },
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_planners_one_reservation_and_no_new_permit_on_replay() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let store = Store::open(path.clone()).await?;
    let (mut state, ruling) = establish(&store).await?;
    let seat = "review".to_owned();
    for (actor, command) in [
        ("manager", assign("primary", 0)),
        ("primary", Command::Accept { seat: seat.clone() }),
        (
            "primary",
            Command::Review {
                seat,
                head: "h1".into(),
            },
        ),
        ("pi", Command::Agree { ruling }),
        ("manager", Command::Decide { epoch: 0 }),
    ] {
        let id = format!("step-{}", state.revision);
        let proposal = plan(&state, &id, |_| Operation::Campaign { command });
        state = commit(&store, actor, proposal).await?.0;
    }
    assert!(state.projection.board().decided);
    let snapshot = Arc::new(state);
    let unauthorized = reserve(&snapshot, "wrong-principal");
    denied(
        &store,
        "manager",
        unauthorized,
        "only the root writer may dispatch",
    )
    .await?;
    let mut changed = reserve(&snapshot, "wrong-resource");
    if let Operation::Effect { intent, .. } = &mut changed.operation {
        intent.resource = "demo/2".into();
    }
    denied(&store, "writer", changed, "outside approved scope").await?;

    let gate = Arc::new(Barrier::new(2));
    let proposer = |id: &'static str| {
        let (store, gate, view) = (store.clone(), gate.clone(), snapshot.clone());
        tokio::spawn(async move {
            let proposal = reserve(&view, id);
            gate.wait().await;
            let outcome = commit(&store, "writer", proposal.clone()).await;
            (proposal, outcome)
        })
    };
    let (left, right) = tokio::try_join!(proposer("left"), proposer("right"))?;
    let ((winner, granted), (_, rejected)) = if left.1.is_ok() {
        (left, right)
    } else {
        (right, left)
    };
    let (receipt, permit) = granted?;
    let permits = usize::from(permit.is_some());
    assert_eq!(rejected.unwrap_err().to_string(), "stale campaign revision");
    assert_eq!(receipt.revision, snapshot.revision + 1);
    assert_eq!(permit.context("missing permit")?.consume(), approved());
    let committed = latest(&store).await?;
    assert_eq!(committed.command_id, winner.command_id);
    store.close().await?;
    let store = Store::open(path).await?;
    let (replay, permit) = commit(&store, "writer", winner).await?;
    assert!(replay.replayed && !replay.reserved && permit.is_none());
    assert_eq!(replay.revision, receipt.revision);
    assert_eq!(
        replay.projection.effect(&approved())?,
        Some(&Dispatch::InFlight)
    );
    let fresh = reserve(&replay, "new-id");
    denied(&store, "writer", fresh, "resolve outstanding effect first").await?;
    assert_eq!(latest(&store).await?, committed);
    println!(
        "TYPED_COORDINATION {}",
        json!({"case":"race","proposers":2,"permits":permits,"replay_permits":usize::from(permit.is_some())})
    );
    Ok(())
}
