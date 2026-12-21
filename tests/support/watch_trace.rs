//! Test-only barriers. The caller is the only writer and waits at every
//! request, control and completion until its committed snapshot is read.
use super::*;
use fridica::core::coordination::WatchCursor;

#[derive(PartialEq)]
pub(super) struct Snapshot {
    cursor: WatchCursor,
    state: Value,
    reports: i64,
    ruling_asks: i64,
}

impl Snapshot {
    pub(super) async fn read(db: &Store) -> anyhow::Result<Self> {
        db.call(|c| {
            // Watcher::pass can swallow a store error and return no report.
            // Such a run has no evidence of a legitimate rejection.
            let (context, reports, ruling_asks, failed): (String, i64, i64, bool) = c.query_row(
                "SELECT context_json,
                    (SELECT count(*) FROM replay_events WHERE kind='jira_watch'),
                    (SELECT count(*) FROM obligations WHERE session_id=?1
                     AND json_extract(source_json,'$.kind')='jira_ruling'),
                    EXISTS (SELECT 1 FROM health_events WHERE kind='jira_watch_state_failed')
                 FROM threads WHERE id=?1",
                [OWNED],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            anyhow::ensure!(!failed, "watch transaction failed");
            let state = serde_json::from_str::<Value>(&context)?["jira_watch"].take();
            let cursor = serde_json::from_value::<Option<WatchCursor>>(state["cursor"].clone())?
                .unwrap_or_default();
            Ok(Self {
                cursor,
                state,
                reports,
                ruling_asks,
            })
        })
        .await
    }

    pub(super) fn record(
        &self,
        trace: &mut Trace,
        action: &'static str,
        command: u64,
        outcome: &'static str,
        claim: Option<WatchCursor>,
    ) {
        // Idle is 3 in WatchWake. Generation zero is a live claim.
        trace.record(
            action,
            command,
            self.cursor.generation,
            outcome,
            json!({
                "sequence": self.cursor.sequence,
                "paused": self.state["paused"] == true,
                "retired": self.state["done"] == true,
                "checkpoint": !self.state["last_poll"].is_null(),
                "reports": self.reports,
                "failures": self.state["failures"].as_u64().unwrap_or(0),
                "claim": claim.map_or(3, |c| c.generation),
                "claim_seq": claim.map_or(0, |c| c.sequence),
            }),
        );
    }

    pub(super) fn ruling(
        &self,
        trace: &mut Trace,
        action: &'static str,
        command: u64,
        outcome: &'static str,
    ) {
        let ruling = &self.state["rulings"][0];
        trace.record(
            action,
            command,
            ruling["open_generation"].as_u64().unwrap_or(0),
            outcome,
            json!({
                "closed": ruling["closed"] == true,
                "vote": ruling["action"].as_str().unwrap_or("none"),
                "asks": self.ruling_asks,
                "reports": self.reports,
            }),
        );
    }
}

pub(super) struct Pending(tokio::sync::Notify);

impl Board for Pending {
    fn search<'a>(
        &'a self,
        _: &'a str,
        _: &'a [Query],
    ) -> AdapterFuture<'a, anyhow::Result<Vec<watch::SearchResult>>> {
        Box::pin(async move {
            self.0.notify_one();
            std::future::pending().await
        })
    }
}

/// Let the watcher commit a fresh claim and enter I/O, then cancel the
/// second search. Only the original request can now yield a completion.
pub(super) async fn reclaim(watcher: &Watcher<Pending>) {
    let mut schedule = Schedule::default();
    tokio::select! {
        _ = watcher.board.0.notified() => {}
        _ = watcher.pass(&mut schedule) => panic!("second poll did not reach the adapter"),
    }
}

pub(super) async fn request(
    db: &Store,
    trace: &Mutex<Trace>,
    command: u64,
) -> anyhow::Result<WatchCursor> {
    let start = Snapshot::read(db).await?;
    start.record(
        &mut trace.lock().unwrap(),
        "Start",
        command,
        "requested",
        Some(start.cursor),
    );
    Ok(start.cursor)
}

pub(super) struct ReadPage {
    pub store: Store,
    pub trace: Arc<Mutex<Trace>>,
    pub command: u64,
    pub board: Arc<Fake>,
}

impl Board for ReadPage {
    fn search<'a>(
        &'a self,
        site: &'a str,
        queries: &'a [Query],
    ) -> AdapterFuture<'a, anyhow::Result<Vec<watch::SearchResult>>> {
        Box::pin(async move {
            request(&self.store, &self.trace, self.command).await?;
            self.board.search(site, queries).await
        })
    }
}

fn watcher<B: Board>(h: &Harness, board: B) -> Watcher<B> {
    Watcher {
        config: h.watcher.config.clone(),
        store: h.watcher.store.clone(),
        clock: h.watcher.clock.clone(),
        board: Arc::new(board),
    }
}

pub(super) fn competing_watcher(h: &Harness) -> Watcher<Pending> {
    watcher(h, Pending(tokio::sync::Notify::new()))
}

pub(super) async fn poll(
    h: &mut Harness,
    trace: &Mutex<Trace>,
    command: u64,
    board: impl Board,
) -> anyhow::Result<()> {
    let reports = watcher(h, board).pass(&mut h.schedule).await?;
    let outcome = if reports.is_empty() {
        "rejected"
    } else {
        "committed"
    };
    Snapshot::read(&h.store).await?.record(
        &mut trace.lock().unwrap(),
        "Finish",
        command,
        outcome,
        None,
    );
    Ok(())
}
