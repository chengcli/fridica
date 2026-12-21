//! Deterministic two-origin trace. The installations use a single writer.
//! No Slack, Jira, model or OS credential access.
use fridica::{
    core::{
        coordination::campaign::{Charter, Command, Dispatch, DispatchAction},
        store::Store as _,
    },
    store::Store,
    threads::coordination::{
        apply, Intent, Operation, OperationKind, Principal, Proposal, Receipt,
    },
};
use serde_json::json;

#[path = "support/coordination_trace.rs"]
mod coordination_trace;
#[path = "support/pilot_traces.rs"]
mod pilot_traces;

async fn deliver(
    store: &Store,
    actor: &'static str,
    origin: &'static str,
    proposal: Proposal,
) -> anyhow::Result<Receipt> {
    store
        .transact(move |u| {
            apply(
                u,
                "test/site/campaign",
                "root",
                Principal {
                    installation: origin,
                    actor,
                },
                proposal,
                1.,
            )
        })
        .await
}

fn propose(expected: u64, operation: Operation) -> Proposal {
    Proposal {
        command_id: format!("c{expected}"),
        expected,
        operation,
    }
}
fn command(expected: u64, command: Command) -> Proposal {
    propose(expected, Operation::Campaign { command })
}

fn charter() -> serde_json::Result<Charter> {
    serde_json::from_value(json!({
        "manager":"first","writer":"root","nominators":["peer"],
        "seats":{"check":{"eligible":["reviewer"],"requires_cuda":true}},
        "head":"h1","ruling":{"issue":"DEMO-1","generation":1,"proposal":"12@v1","assignee":"pi"}
    }))
}

async fn prepare(path: std::path::PathBuf) -> anyhow::Result<Store> {
    use Command::*;
    let store = Store::open(path.clone()).await?;
    let charter = charter()?;
    let create = propose(0, Operation::Establish { charter });
    assert!(deliver(&store, "peer", "b", create.clone()).await.is_err());
    let opened = deliver(&store, "root", "a", create).await?;
    assert_eq!(opened.projection.board().vacant, ["check"]);
    let assign = |epoch| Assign {
        seat: "check".into(),
        candidate: "reviewer".into(),
        epoch,
    };
    let delayed = command(1, assign(0));
    let moved = command(
        1,
        Handover {
            manager: "second".into(),
            epoch: 0,
        },
    );
    deliver(&store, "first", "a", moved.clone()).await?;
    store.close().await?;
    let store = Store::open(path.clone()).await?;
    assert!(deliver(&store, "first", "b", delayed).await.is_err());
    assert!(deliver(&store, "first", "b", command(2, assign(0)))
        .await
        .is_err());
    let mut roster = command(2, assign(1));
    // Both origins chose c1. They do not share an ID namespace.
    roster.command_id = moved.command_id.clone();
    let assigned = deliver(&store, "second", "b", roster.clone()).await?;
    assert_eq!(assigned.projection.board().awaiting_acceptance.len(), 1);
    let repeated = deliver(&store, "first", "a", moved).await?;
    assert!(repeated.replayed && !repeated.reserved);
    assert_eq!(repeated.revision, 2);
    assert!(deliver(&store, "peer", "b", roster).await.is_err());
    let seat = "check".to_string();
    deliver(
        &store,
        "reviewer",
        "b",
        command(3, Accept { seat: seat.clone() }),
    )
    .await?;
    deliver(
        &store,
        "reviewer",
        "b",
        command(
            4,
            Review {
                seat: seat.clone(),
                head: "h1".into(),
            },
        ),
    )
    .await?;
    deliver(
        &store,
        "reviewer",
        "b",
        command(
            5,
            Verify {
                seat,
                head: "h1".into(),
            },
        ),
    )
    .await?;
    let ruling = serde_json::from_value(
        json!({"issue":"DEMO-1","generation":1,"proposal":"12@v1","assignee":"pi"}),
    )?;
    deliver(&store, "pi", "a", command(6, Agree { ruling })).await?;
    let approved = deliver(&store, "second", "b", command(7, Decide { epoch: 1 })).await?;
    assert!(approved.projection.board().decided);
    Ok(store)
}

#[tokio::test]
async fn handover_and_ambiguous_send_survive_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let store = prepare(path.clone()).await?;
    let intent = Intent {
        resource: "jira/site/123".into(),
        operation: OperationKind::JiraTransition,
        payload_digest: "a".repeat(64),
    };
    let effect = |expected, action| {
        propose(
            expected,
            Operation::Effect {
                intent: intent.clone(),
                action,
            },
        )
    };
    let reserve = effect(
        8,
        DispatchAction::Reserve {
            observed_revision: 8,
        },
    );
    assert!(deliver(&store, "second", "b", reserve.clone())
        .await
        .is_err());
    assert!(
        deliver(&store, "root", "a", reserve.clone())
            .await?
            .reserved
    );
    store.close().await?;
    let store = Store::open(path).await?;
    let recovered = deliver(&store, "root", "a", effect(9, DispatchAction::Restart)).await?;
    assert_eq!(
        recovered.projection.effect(&intent)?,
        Some(&Dispatch::Unknown)
    );
    assert_eq!(recovered.projection.board().unresolved_effects, 1);
    let replay = deliver(&store, "root", "a", reserve).await?;
    assert!(replay.replayed && !replay.reserved);
    assert!(deliver(
        &store,
        "root",
        "a",
        effect(
            10,
            DispatchAction::Reserve {
                observed_revision: 10
            }
        )
    )
    .await
    .is_err());
    let confirmed = deliver(
        &store,
        "root",
        "a",
        effect(
            10,
            DispatchAction::Confirm {
                receipt: "provider-123".into(),
            },
        ),
    )
    .await?;
    assert_eq!(confirmed.projection.board().unresolved_effects, 0);
    assert!(!confirmed.reserved);
    Ok(())
}

use fridica::core::delivery::AdapterFuture;
use fridica::threads::coordination::gateway::{
    execute, AuthorizedTransition, Jira, Outcome, Status,
};
use fridica_agent::jira::TransitionOutcome;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct FakeJira {
    status: AtomicUsize,
    sent: AtomicUsize,
    changed_during_read: Option<Store>,
    wait: Option<tokio::sync::Notify>,
    not_sent: bool,
}
impl Jira for FakeJira {
    fn read<'a>(&'a self, _: &'a str, _: u64) -> AdapterFuture<'a, anyhow::Result<Status>> {
        Box::pin(async move {
            if let Some(store) = &self.changed_during_read {
                store
                    .transact(|u| {
                        let record = fridica::core::store::CoordinationRecord {
                            stream: "jira/v1/https://test.atlassian.net/1".into(),
                            revision: 1,
                            origin: "b".into(),
                            command_id: "concurrent".into(),
                            digest: "concurrent-revision".into(),
                            projection: json!({"phase":"confirmed","request":transition()})
                                .to_string(),
                            created: 2.,
                        };
                        assert!(u.append_decision(&record)?);
                        Ok(())
                    })
                    .await?;
            }
            Ok(Status {
                id: self.status.load(Ordering::SeqCst) as u64,
                updated: "r1".into(),
            })
        })
    }
    fn attempt<'a>(&'a self, _: &'a AuthorizedTransition) -> AdapterFuture<'a, TransitionOutcome> {
        Box::pin(async move {
            if self.not_sent {
                return TransitionOutcome::NotSent;
            }
            self.sent.fetch_add(1, Ordering::SeqCst);
            if let Some(wait) = &self.wait {
                wait.notify_one();
                return std::future::pending().await;
            }
            TransitionOutcome::Unknown
        })
    }
}

#[tokio::test]
async fn gateway_rechecks_and_never_replays_an_uncertain_operation() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let store = prepare(path.clone()).await?;
    let jira = FakeJira::default();
    let clock = fridica::core::time::ReplayClock::new(10.);
    let request = transition();
    // A stale Jira precondition and a stale campaign basis both prevent sending.
    assert!(execute(&store, &jira, &clock, request.clone())
        .await
        .is_err());
    jira.status.store(1, Ordering::SeqCst);
    let mut old = request.clone();
    old.revision = 7;
    assert!(execute(&store, &jira, &clock, old).await.is_err());
    assert_eq!(jira.sent.load(Ordering::SeqCst), 0);
    assert_eq!(
        execute(&store, &jira, &clock, request.clone()).await?,
        Outcome::NeedsReview
    );
    store.close().await?;
    let store = Store::open(path).await?;
    assert_eq!(
        execute(&store, &jira, &clock, request.clone()).await?,
        Outcome::NeedsReview
    );
    let mut competing = request.clone();
    competing.campaign = "second".into();
    assert!(execute(&store, &jira, &clock, competing)
        .await
        .unwrap_err()
        .to_string()
        .contains("earlier issue"));
    jira.status.store(2, Ordering::SeqCst);
    assert_eq!(
        execute(&store, &jira, &clock, request.clone()).await?,
        Outcome::Satisfied
    );
    assert_eq!(
        execute(&store, &jira, &clock, request).await?,
        Outcome::Recorded
    );
    assert_eq!(jira.sent.load(Ordering::SeqCst), 1);
    Ok(())
}

fn transition() -> AuthorizedTransition {
    AuthorizedTransition {
        campaign: "test/site/campaign".into(),
        installation: "a".into(),
        writer: "root".into(),
        revision: 8,
        site: "https://test.atlassian.net".into(),
        issue: 1,
        transition: 22,
        from_status: 1,
        from_updated: "r1".into(),
        to_status: 2,
    }
}

#[tokio::test]
async fn finished_competing_write_during_preflight_invalidates_the_read() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = prepare(dir.path().join("db")).await?;
    let jira = FakeJira {
        status: 1.into(),
        changed_during_read: Some(store.clone()),
        ..Default::default()
    };
    let clock = fridica::core::time::ReplayClock::new(100.);
    let reason = execute(&store, &jira, &clock, transition())
        .await
        .unwrap_err();
    assert!(reason.to_string().contains("resource changed"));
    assert_eq!(jira.sent.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn unsent_permits_a_fresh_plan_but_an_interrupted_send_only_permits_readback(
) -> anyhow::Result<()> {
    use fridica::threads::coordination::gateway::recover_interrupted;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let store = prepare(path.clone()).await?;
    let clock = fridica::core::time::ReplayClock::new(100.);
    let mut jira = FakeJira {
        status: 1.into(),
        not_sent: true,
        ..Default::default()
    };
    assert_eq!(
        execute(&store, &jira, &clock, transition()).await?,
        Outcome::NotSent
    );
    assert_eq!(jira.sent.load(Ordering::SeqCst), 0);
    let mut next = transition();
    next.revision = 10;
    jira.not_sent = false;
    jira.wait = Some(tokio::sync::Notify::new());
    tokio::select! {
        result=execute(&store,&jira,&clock,next.clone())=> panic!("unexpected result {result:?}"),
        _=jira.wait.as_ref().unwrap().notified()=>{}
    }
    assert!(execute(&store, &jira, &clock, next)
        .await
        .unwrap_err()
        .to_string()
        .contains("in flight"));
    store.close().await?;
    let store = Store::open(path).await?;
    let interrupted = store
        .transact(|u| recover_interrupted(u, "https://test.atlassian.net", 1, 102.))
        .await?
        .unwrap();
    jira.status.store(2, Ordering::SeqCst);
    assert_eq!(
        execute(&store, &jira, &clock, interrupted).await?,
        Outcome::Satisfied
    );
    assert_eq!(jira.sent.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn trace_campaign() -> anyhow::Result<()> {
    pilot_traces::campaign().await
}

#[tokio::test]
async fn trace_dispatch() -> anyhow::Result<()> {
    pilot_traces::dispatch().await
}

#[tokio::test]
async fn trace_handover() -> anyhow::Result<()> {
    pilot_traces::handover().await
}
