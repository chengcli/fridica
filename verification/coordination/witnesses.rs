// Historical fixture ONLY for v1.1.5 (1929f58). A passing test here means
// the old failure occurred. See README.md for isolated replay instructions.
// The current regression suite lives in tests/watch.rs and tests/parent_compatibility.rs.
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/watch.rs"));

#[tokio::test]
async fn witness_partial_page_retires_watch() {
    let mut h = Harness::new().await;
    let mut broken = row("PM-2", "In Progress", None);
    broken["fields"]["created"] = Value::Null;
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "Done", None), broken];
    let reports = h.pass().await;
    assert!(reports[0].1.done);
    assert_eq!(h.state().await["done"], true);
    // Even a repaired response won't be read on the next tick.
    *h.board.sprint.lock().unwrap() = vec![row("PM-2", "In Progress", None)];
    h.later(2.);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 1);
}

struct Interleave(Store);
impl Board for Interleave {
    fn search<'a>(
        &'a self,
        _: &'a str,
        queries: &'a [Query],
    ) -> AdapterFuture<'a, anyhow::Result<Vec<Vec<Value>>>> {
        Box::pin(async move {
            let mut pages = vec![Vec::new(); queries.len()];
            pages[0] = vec![row("PM-1", "Done", None)];
            // Hold the response across two real committed control actions.
            self.0
                .transact(|u| watch::set_paused(u, OWNED, true))
                .await?;
            self.0
                .transact(|u| watch::set_paused(u, OWNED, false))
                .await?;
            Ok(pages)
        })
    }
}

#[tokio::test]
async fn witness_pre_pause_poll_commits_after_resume() {
    let h = Harness::new().await;
    let watcher = Watcher {
        config: h.watcher.config.clone(),
        store: h.watcher.store.clone(),
        clock: h.watcher.clock.clone(),
        board: Arc::new(Interleave(h.store.clone())),
    };
    let reports = watcher.pass(&mut Schedule::default()).await.unwrap();
    assert!(reports[0].1.done);
    assert_eq!(h.state().await["done"], true);
    assert_eq!(h.scalar("SELECT count(*) || '' FROM obligations WHERE json_extract(source_json,'$.kind')='jira_progress'").await, "1");
}

#[test]
fn witness_reopen_without_comment_change_is_silent() {
    use watch::ruling::{enqueue, inspect};
    let target = watch::Target::parse(SPRINT).unwrap();
    let pending = inspect(&decision(vec![]), None, "CANOE").unwrap();
    let (seen, opened) = enqueue(
        OWNED,
        &target,
        &json!({}),
        std::slice::from_ref(&pending),
        UPDATED,
    );
    assert_eq!(opened.len(), 1);
    // Issue leaves the open-rulings query, then reappears unchanged.
    let (seen, _) = enqueue(
        OWNED,
        &target,
        &json!({"rulings":seen}),
        &[],
        UPDATED + HOUR,
    );
    let (_, reopened) = enqueue(
        OWNED,
        &target,
        &json!({"rulings":seen}),
        &[pending],
        UPDATED + 2. * HOUR,
    );
    assert!(reopened.is_empty());
}

mod wake {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/parent_compatibility.rs"
    ));

    #[tokio::test]
    async fn witness_pause_consumes_due_key() {
        use fridica::core::store::{NewAsk, Store as _};
        let f = Fixture::new(vec![]).await;
        // Isolate a thread with no Slack message newer than its last reply.
        f.store
            .transact(|u| {
                u.open_thread(SESSION, "TTEAM", "CROOM", "100.1", 10.)?;
                u.open_asks(
                    SESSION,
                    &[NewAsk {
                        id: "a".into(),
                        due: 20.,
                        summary: "recheck".into(),
                        source: "{}".into(),
                    }],
                    11.,
                )
            })
            .await
            .unwrap();
        controls::apply(
            &f.store,
            SESSION.into(),
            Control::Pause {
                reason: "hold".into(),
            },
            Authority::Owner,
            12.,
        )
        .await
        .unwrap();
        assert_eq!(attention::sweep(&f.store, 20.).await.unwrap(), 1);
        assert_eq!(
            f.actor().step(SESSION.into()).await.unwrap(),
            Step::Observed
        );
        controls::apply(
            &f.store,
            SESSION.into(),
            Control::Resume,
            Authority::Owner,
            21.,
        )
        .await
        .unwrap();
        let f = f.reopen().await;
        assert_eq!(attention::sweep(&f.store, 1000.).await.unwrap(), 0);
        assert_eq!(
            f.scalar("SELECT state FROM obligations WHERE id='a'").await,
            "open"
        );
        assert_eq!(f.scalar("SELECT control FROM threads").await, "active");
        assert_eq!(
            f.scalar("SELECT state FROM thread_inbox WHERE kind='obligation_due'")
                .await,
            "done"
        );
        assert_eq!(
            f.scalar(
                "SELECT count(*) || '' FROM thread_inbox WHERE state IN ('pending','processing')"
            )
            .await,
            "0"
        );
    }
}
