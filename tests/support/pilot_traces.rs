//! Test-only, single-writer schedules for the coordination pilot. Inspect
//! committed projections at barriers, including after rejected commands.
use super::*;
use anyhow::{Context, Result};
use coordination_trace::Trace;
use fridica::{core::coordination::campaign::SeatRule, threads::coordination::Projection};
use serde_json::Value;
use std::sync::Mutex;

async fn current(store: &Store) -> Result<(u64, Projection)> {
    let row = store
        .transact(|u| u.latest_decision("campaign/v1/test/site/campaign"))
        .await?
        .context("missing campaign")?;
    Ok((
        row.revision.try_into()?,
        serde_json::from_str(&row.projection)?,
    ))
}

async fn approval(
    store: &Store,
    trace: &mut Trace,
    action: &'static str,
    slot: u64,
    outcome: &'static str,
) -> Result<()> {
    let (revision, projection) = current(store).await?;
    let board = projection.board();
    let state = serde_json::to_value(&projection.campaign)?;
    let seats = state["assignments"].as_object().context("missing roster")?;
    trace.record(
        action,
        slot,
        revision,
        outcome,
        json!({
            "assigned": board.vacant.is_empty(),
            "accepted": seats.values().filter(|s| s["accepted"] == true).count(),
            "reviewed": seats.values().filter(|s| s["review"] == board.head).count(),
            "cuda": state["assignments"]["gpu"]["cuda"] == board.head,
            "agreed": state["vote"] == state["charter"]["ruling"],
            "ready": board.ready,
            "decided": board.decided,
        }),
    );
    Ok(())
}

pub(super) async fn campaign() -> Result<()> {
    use Command::*;
    const ROSTER: [(&str, &str); 3] = [("gpu", "one"), ("cpu", "two"), ("docs", "three")];
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("db")).await?;
    let mut charter = charter()?;
    let ruling = charter.ruling.clone();
    charter.seats = ROSTER
        .into_iter()
        .map(|(seat, actor)| {
            (
                seat.into(),
                SeatRule {
                    eligible: [actor.into()].into(),
                    requires_cuda: seat == "gpu",
                },
            )
        })
        .collect();
    let mut trace = Trace::new("campaign", "campaign");
    deliver(
        &store,
        "root",
        "a",
        propose(0, Operation::Establish { charter }),
    )
    .await?;
    approval(&store, &mut trace, "Init", 0, "observed").await?;

    // Campaign.Assign is a whole-roster transition. Issue the three
    // assignments in one transaction with no intermediate visible state.
    let roster = ROSTER.map(|(seat, actor)| Assign {
        seat: seat.into(),
        candidate: actor.into(),
        epoch: 0,
    });
    approval(&store, &mut trace, "Offer", 1, "requested").await?;
    store
        .transact(move |u| {
            for (index, entry) in roster.into_iter().enumerate() {
                apply(
                    u,
                    "test/site/campaign",
                    "root",
                    Principal {
                        installation: "a",
                        actor: "first",
                    },
                    command(1 + index as u64, entry),
                    1.,
                )?;
            }
            Ok(())
        })
        .await?;
    approval(&store, &mut trace, "Assign", 1, "committed").await?;
    let accepts = ["Accept1", "Accept2", "Accept3"]
        .into_iter()
        .zip(ROSTER)
        .map(|(action, (seat, actor))| (action, actor, Accept { seat: seat.into() }));
    let reviews = ["Review1", "Review2", "Review3"]
        .into_iter()
        .zip(ROSTER)
        .map(|(action, (seat, actor))| {
            let review = Review {
                seat: seat.into(),
                head: "h1".into(),
            };
            (action, actor, review)
        });
    let remaining = [
        (
            "RunCUDA",
            "one",
            Verify {
                seat: "gpu".into(),
                head: "h1".into(),
            },
        ),
        ("Agree", "pi", Agree { ruling }),
        ("Decide", "first", Decide { epoch: 0 }),
    ];
    // The charter and three roster entries occupy revisions 1–4. The
    // logical roster command occupies one trace slot, then one per command.
    for (i, (action, actor, entry)) in (0..).zip(accepts.chain(reviews).chain(remaining)) {
        deliver(&store, actor, "a", command(4 + i, entry)).await?;
        approval(&store, &mut trace, action, 2 + i, "committed").await?;
    }
    trace.emit();
    Ok(())
}

async fn ownership(
    store: &Store,
    trace: &mut Trace,
    action: &'static str,
    slot: u64,
    outcome: &'static str,
) -> Result<()> {
    let (revision, projection) = current(store).await?;
    let board = projection.board();
    trace.record(
        action,
        slot,
        revision,
        outcome,
        json!({
            "epoch": board.epoch, "assigned": board.vacant.is_empty(), "version": revision - 1,
        }),
    );
    Ok(())
}

pub(super) async fn handover() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("db")).await?;
    let mut trace = Trace::new("handover", "handover");
    let charter = charter()?;
    let create = propose(0, Operation::Establish { charter });
    deliver(&store, "root", "a", create).await?;
    ownership(&store, &mut trace, "Init", 0, "observed").await?;
    // Keep the peer's command off the wire until after rotation. Both
    // installations use the same command ID for the same vacant seat.
    let assign = |epoch| Proposal {
        command_id: "assign".into(),
        ..command(
            1 + epoch,
            Command::Assign {
                seat: "check".into(),
                candidate: "reviewer".into(),
                epoch,
            },
        )
    };
    let old = assign(0);
    ownership(&store, &mut trace, "Disconnect", 1, "requested").await?;
    let rotate = command(
        1,
        Command::Handover {
            manager: "second".into(),
            epoch: 0,
        },
    );
    deliver(&store, "first", "a", rotate).await?;
    ownership(&store, &mut trace, "Rotate", 2, "committed").await?;
    let new = assign(1);
    ownership(&store, &mut trace, "Reconnect", 1, "observed").await?;
    for (action, slot, actor, origin, proposal) in [
        ("ProcessOld", 1, "first", "b", old),
        ("ProcessNew", 3, "second", "a", new.clone()),
        ("ProcessNew", 3, "second", "a", new),
    ] {
        let outcome = match deliver(&store, actor, origin, proposal).await {
            Ok(receipt) if receipt.replayed => "replayed",
            Ok(_) => "committed",
            Err(err) if err.to_string() == "stale campaign revision" => "rejected",
            Err(err) => return Err(err),
        };
        ownership(&store, &mut trace, action, slot, outcome).await?;
    }
    trace.emit();
    Ok(())
}

struct Gateway {
    store: Store,
    adapter: FakeJira,
    trace: Mutex<Trace>,
}

impl Gateway {
    async fn record(&self, edge: &'static str, outcome: &'static str) -> Result<()> {
        let row = self
            .store
            .transact(|u| u.latest_decision("jira/v1/https://test.atlassian.net/1"))
            .await?;
        let (revision, journal) = match row {
            None => (0, "free"),
            Some(row) => {
                let state: Value = serde_json::from_str(&row.projection)?;
                let phase = match state["phase"].as_str() {
                    Some("reserved") => "inflight",
                    Some("unknown") => "unknown",
                    Some("confirmed") => "confirmed",
                    _ => anyhow::bail!("unsupported gateway phase"),
                };
                (row.revision.try_into()?, phase)
            }
        };
        let sends = self.adapter.sent.load(Ordering::SeqCst);
        self.trace.lock().unwrap().record(
            edge,
            u64::from(edge != "Init"),
            revision,
            outcome,
            json!({ "journal": journal, "sends": sends }),
        );
        Ok(())
    }
}

impl Jira for Gateway {
    fn read<'a>(&'a self, site: &'a str, issue: u64) -> AdapterFuture<'a, Result<Status>> {
        Box::pin(async move {
            let observed = self.adapter.read(site, issue).await?;
            if self.adapter.sent.load(Ordering::SeqCst) == 0 {
                self.record("Observe", "requested").await?;
            }
            Ok(observed)
        })
    }
    fn attempt<'a>(
        &'a self,
        request: &'a AuthorizedTransition,
    ) -> AdapterFuture<'a, TransitionOutcome> {
        Box::pin(async move {
            let response = self.adapter.attempt(request).await;
            // The adapter has counted the send. The gateway cannot see the
            // uncertain reply until this boundary returns.
            self.record("Reserve", "committed").await.unwrap();
            response
        })
    }
}

pub(super) async fn dispatch() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let mut gateway = Gateway {
        store: prepare(path.clone()).await?,
        adapter: FakeJira {
            status: 1.into(),
            ..Default::default()
        },
        trace: Mutex::new(Trace::new("dispatch", "dispatch")),
    };
    let clock = fridica::core::time::ReplayClock::new(100.);
    gateway.record("Init", "observed").await?;
    let outcome = execute(&gateway.store, &gateway, &clock, transition()).await?;
    assert_eq!(outcome, Outcome::NeedsReview);
    gateway.record("Remote", "unknown").await?;
    gateway.store.close().await?;
    gateway.store = Store::open(path).await?;
    gateway.record("Restart", "recovered").await?;
    gateway.adapter.status.store(2, Ordering::SeqCst);
    let outcome = execute(&gateway.store, &gateway, &clock, transition()).await?;
    assert_eq!(outcome, Outcome::Satisfied);
    gateway.record("Resolve", "confirmed").await?;
    gateway.trace.into_inner().unwrap().emit();
    Ok(())
}
