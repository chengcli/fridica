#[path = "support/coordination_trace.rs"]
mod coordination_trace;
use coordination_trace::Trace;
use fridica::{
    attention::{self, Message},
    config::{self, Config, LoadContext},
    core::{
        delivery::*,
        parent::*,
        time::{ReplayClock, SequenceIds},
        Authority,
    },
    store::Store,
    threads::dispatcher::Dispatcher,
    threads::{
        actor::{Actor, Step},
        controls::{self, Control},
    },
};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
const SESSION: &str = "TTEAM:CROOM:100.1";
struct Script {
    responses: Mutex<VecDeque<Result<Value, ParentFailure>>>,
    calls: Mutex<Vec<ParentRequest>>,
    hook: Mutex<Option<Hook>>,
}
enum Hook {
    Pause(Store),
    Channel(Store),
    CloseDue(Store),
    ObserveClaim(Store, tokio::sync::oneshot::Sender<(u64, Value)>),
}
impl Parent for Script {
    fn decide(&self, r: ParentRequest) -> AdapterFuture<'_, Result<Value, ParentFailure>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(r);
            let hook = self.hook.lock().unwrap().take();
            match hook {
                Some(Hook::ObserveClaim(store, tx)) => tx.send(wake_state(&store).await).unwrap(),
                Some(Hook::CloseDue(store)) => attention::disposition(
                    &store,
                    "a".into(),
                    attention::Disposition::OwnerClosed { reason: "Handled already".into() },
                    Authority::Owner,
                    21.,
                ).await.unwrap(),
                Some(Hook::Pause(store)) => controls::apply(&store,SESSION.into(),Control::Pause{reason:"Owner paused during call".into()},Authority::Owner,21.).await.unwrap(),
                Some(Hook::Channel(store)) => store.call(|c| {c.execute("INSERT INTO messages(event_id,workspace,channel,ts,root_ts,sender,text,source,received_at) VALUES('late','TTEAM','CROOM','99.5','99.5','UBOB','arrived during parent call','socket',0)",[])?;Ok(())}).await.unwrap(),
                None => {},
            }
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected parent call")
        })
    }
}
struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    config: Arc<Config>,
    parent: Arc<Script>,
    clock: Arc<ReplayClock>,
    ids: Arc<SequenceIds>,
}
impl Fixture {
    async fn new(responses: Vec<Result<Value, ParentFailure>>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("project")).unwrap();
        let context = LoadContext {
            home: dir.path().join("home"),
            runtime_dir: None,
            uid: users::get_current_uid(),
            protected: vec![],
        };
        let source=format!("[owner]\nslack_user='UOWNER'\n[slack]\nworkspace='TTEAM'\nchannels=['CROOM']\n[machines.local]\nbackends=['codex']\n[machines.local.policy]\ngpu_confine=false\n[machines.local.workspaces]\nproject={}\n[state]\npath='state.db'\n",json!(dir.path().join("project")));
        let config = Arc::new(
            config::loader::parse(&source, &dir.path().join("config.toml"), &context).unwrap(),
        );
        let store = Store::open(config.state.path.clone()).await.unwrap();
        Self {
            _dir: dir,
            store,
            config,
            parent: Arc::new(Script {
                responses: Mutex::new(responses.into()),
                calls: Mutex::new(vec![]),
                hook: Mutex::new(None),
            }),
            clock: Arc::new(ReplayClock::new(20.)),
            ids: Arc::new(SequenceIds::default()),
        }
    }
    fn actor(&self) -> Actor<Script> {
        Actor {
            limits: Default::default(),
            parent_timeout: Duration::from_secs(2),
            ..Actor::configured(
                self.config.clone(),
                Arc::new(self.store.clone()),
                self.parent.clone(),
                self.clock.clone(),
                self.ids.clone(),
            )
            .unwrap()
        }
    }
    async fn reopen(self) -> Self {
        let Self {
            _dir,
            store,
            config,
            parent,
            clock,
            ids,
        } = self;
        // Closing waits for the lock to be released; dropping would race it.
        store.close().await.unwrap();
        let store = Store::open(config.state.path.clone()).await.unwrap();
        Self {
            _dir,
            store,
            config,
            parent,
            clock,
            ids,
        }
    }
    async fn intake(&self, n: usize) {
        attention::intake(
            &self.store,
            Message {
                event_id: format!("e{n}"),
                workspace: "TTEAM".into(),
                channel: "CROOM".into(),
                ts: format!("100.{n}"),
                thread_ts: Some("100.1".into()),
                sender: "UALICE".into(),
                text: "<@UOWNER> help".into(),
                files: vec![],
                source: "socket".into(),
                meta: None,
                attachments: vec![],
            },
            "UOWNER".into(),
            10.,
            900.,
            format!("o{n}"),
        )
        .await
        .unwrap();
    }
    async fn scalar(&self, sql: &'static str) -> String {
        self.store
            .call(move |c| Ok(c.query_row(sql, [], |r| r.get(0))?))
            .await
            .unwrap()
    }

    /// No new message will rescue this thread if its timer goes missing.
    async fn open_timer(&self) {
        use fridica::core::store::{NewAsk, Store as _};
        self.store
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
    }
}
struct Sink(Mutex<VecDeque<DeliveryOutcome>>);
impl Delivery for Sink {
    fn send(&self, _: ClaimedPost) -> AdapterFuture<'_, DeliveryOutcome> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected delivery")
        })
    }
}

#[tokio::test]
async fn details_only_reply_links_the_ordered_upload_before_answer_closure() {
    for outcome in [
        DeliveryOutcome::Sent {
            reference: "201.1".into(),
        },
        DeliveryOutcome::Rejected {
            code: "refused".into(),
        },
        DeliveryOutcome::Ambiguous {
            code: "disconnect".into(),
        },
    ] {
        let sent = matches!(outcome, DeliveryOutcome::Sent { .. });
        // Details this long are a file; shorter ones fold into the message.
        let details = format!("  {}  ", "Full answer. ".repeat(200));
        let f = Fixture::new(vec![Ok(
            json!({"reply":{"text":"  ","details":details,"status":"complete","answers":["o1"]}}),
        )])
        .await;
        f.intake(1).await;
        assert_eq!(
            f.actor().step(SESSION.into()).await.unwrap(),
            Step::Committed
        );
        assert_eq!(
            f.scalar("SELECT text FROM outbox WHERE kind='reply'").await,
            "The reply is in the attached details file."
        );
        assert_eq!(
            f.scalar("SELECT CAST(blob AS TEXT) FROM outbox WHERE kind='upload'")
                .await,
            details.trim()
        );
        assert_eq!(
            f.scalar("SELECT CAST(count(*) AS TEXT) FROM obligation_posts")
                .await,
            "2"
        );
        let dispatcher = Dispatcher {
            store: Arc::new(f.store.clone()),
            delivery: Arc::new(Sink(Mutex::new(
                vec![
                    DeliveryOutcome::Sent {
                        reference: "200.1".into(),
                    },
                    outcome,
                ]
                .into(),
            ))),
            clock: f.clock.clone(),
            owner: "UOWNER".into(),
            observe_only: false,
            timeout: Duration::from_secs(1),
            heads: None,
        };
        assert_eq!(dispatcher.drain(1).await.unwrap(), 1);
        assert_eq!(
            f.scalar("SELECT state FROM obligations").await,
            "awaiting_delivery"
        );
        assert_eq!(dispatcher.drain(1).await.unwrap(), usize::from(sent));
        assert_eq!(
            f.scalar("SELECT state FROM obligations").await,
            if sent {
                "answered"
            } else {
                "awaiting_delivery"
            }
        );
    }
}

#[tokio::test]
async fn overflow_and_waiting_mentions_preserve_full_reply_and_protected_spans() {
    let text = format!(
        "UBOB check `UBOB` at https://example.test/UBOB. {}",
        "word ".repeat(1800)
    );
    let f=Fixture::new(vec![Ok(json!({"reply":{"text":text,"details":"Original notes: UBOB","status":"waiting","discussion":"finished"}}))]).await;
    f.intake(1).await;
    f.store
        .call(|c| {
            c.execute("UPDATE messages SET text='<@UOWNER> ask <@UBOB>'", [])?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    let post = f.scalar("SELECT text FROM outbox WHERE kind='reply'").await;
    assert!(post.starts_with("<@UALICE> <@UBOB> check `UBOB` at https://example.test/UBOB."));
    assert!(post.chars().count() <= 7000);
    assert!(post.ends_with("_The full reply is in the attached details file._"));
    let details = f
        .scalar("SELECT CAST(blob AS TEXT) FROM outbox WHERE kind='upload'")
        .await;
    assert!(details.starts_with("<@UBOB> check `UBOB`"));
    assert!(details.ends_with("\n\n---\n\nOriginal notes: UBOB"));
    assert_eq!(f.parent.calls.lock().unwrap().len(), 1);
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM thread_inbox WHERE kind='debrief'")
            .await,
        "0"
    );
}

#[tokio::test]
async fn first_decision_gets_only_prior_channel_roots_and_repair_keeps_the_snapshot() {
    let f = Fixture::new(vec![
        Ok(json!({"unknown":"repair"})),
        Ok(json!({"reply":{"text":"Done","status":"complete"}})),
        Ok(json!({})),
    ])
    .await;
    f.store.call(|c|{
        for n in 1..=12 {c.execute("INSERT INTO messages(event_id,workspace,channel,ts,root_ts,sender,text,source,received_at) VALUES(?,'TTEAM','CROOM',?,?,'UBOB',?,'socket',0)",rusqlite::params![format!("prior{n}"),format!("{n}.0"),format!("{n}.0"),format!("Prior {n}")])?;}
        for (id,ws,ch,ts,root) in [("future","TTEAM","CROOM","200.0","200.0"),("foreign","TTEAM","COTHER","99.0","99.0"),("team","TOTHER","CROOM","99.0","99.0"),("nested","TTEAM","CROOM","99.0","1.0")] {
            c.execute("INSERT INTO messages(event_id,workspace,channel,ts,root_ts,sender,text,source,received_at) VALUES(?,?,?,?,?,'UBOB','must not appear','socket',0)",rusqlite::params![id,ws,ch,ts,root])?;
        } Ok(())
    }).await.unwrap();
    f.intake(1).await;
    *f.parent.hook.lock().unwrap() = Some(Hook::Channel(f.store.clone()));
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    {
        let calls = f.parent.calls.lock().unwrap();
        let channel = &calls[0].session["channel_context"];
        assert_eq!(channel.as_array().unwrap().len(), 10);
        assert_eq!(channel[0]["event_id"], "prior3");
        assert_eq!(channel[9]["event_id"], "prior12");
        assert_eq!(calls[1].session["channel_context"], *channel);
        for kind in ["decide", "repair", "triage"] {
            let mut request = calls[0].clone();
            request.call = kind.into();
            let prompt = fridica::parent::prompts::build(&f.config, &request)
                .unwrap()
                .0;
            let data: Value =
                serde_json::from_str(prompt.split("\n\nData:\n").nth(1).unwrap()).unwrap();
            assert_eq!(
                data.get("channel_context").is_some(),
                matches!(kind, "decide" | "repair")
            );
            assert!(data["session"].get("channel_context").is_none());
        }
    }
    f.intake(2).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert!(f.parent.calls.lock().unwrap()[2]
        .session
        .get("channel_context")
        .is_none());
}

#[tokio::test]
async fn unavailable_parent_settles_once_preserves_asks_and_new_instruction_can_reopen() {
    let f=Fixture::new(vec![Err(ParentFailure{code:"parent_exit_7".into()}),Ok(json!({"reopen_blocked":true,"reply":{"text":"Resolved","status":"complete","answers":["o1"]}}))]).await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(f.scalar("SELECT state FROM thread_inbox").await, "done");
    assert_eq!(f.scalar("SELECT status FROM threads").await, "blocked");
    assert_eq!(f.scalar("SELECT state FROM obligations").await, "open");
    assert_eq!(
        f.scalar("SELECT error FROM parent_turns").await,
        "parent_unavailable"
    );
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM obligation_posts")
            .await,
        "0"
    );
    let f = f.reopen().await;
    f.clock.set(1000.);
    assert_eq!(attention::sweep(&f.store, 1000.).await.unwrap(), 1);
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Observed
    );
    assert_eq!(f.parent.calls.lock().unwrap().len(), 1);
    controls::apply(
        &f.store,
        SESSION.into(),
        Control::Instruct {
            text: "Try with the corrected input".into(),
        },
        Authority::Owner,
        1001.,
    )
    .await
    .unwrap();
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(f.scalar("SELECT status FROM threads").await, "complete");
    assert_eq!(
        f.scalar("SELECT error FROM parent_turns ORDER BY id DESC LIMIT 1")
            .await,
        ""
    );
    assert_eq!(
        f.scalar("SELECT state FROM obligations").await,
        "awaiting_delivery"
    );
}

/// After a decision fails (for example a schema the backend refused, #136),
/// an owner retry gives the same message a new parent turn, once; a thread
/// whose last decision did not fail has nothing to retry.
#[tokio::test]
async fn an_owner_retry_reruns_the_message_whose_decision_failed_once() {
    let f = Fixture::new(vec![
        Err(ParentFailure {
            code: "parent_exit_1".into(),
        }),
        Ok(json!({"reply":{"text":"Answered","status":"complete","answers":["o1"]}})),
    ])
    .await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(f.scalar("SELECT status FROM threads").await, "blocked");
    assert_eq!(f.scalar("SELECT state FROM thread_inbox").await, "done");
    let retry = || {
        controls::apply(
            &f.store,
            SESSION.into(),
            Control::Retry,
            Authority::Owner,
            10.,
        )
    };
    retry().await.unwrap();
    assert_eq!(f.scalar("SELECT state FROM thread_inbox").await, "pending");
    assert_eq!(f.scalar("SELECT status FROM threads").await, "complete");
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    let calls = f.parent.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].trigger["kind"], "message");
    assert_eq!(calls[1].trigger["message"], calls[0].trigger["message"]);
    assert_eq!(
        f.scalar("SELECT state FROM obligations").await,
        "awaiting_delivery"
    );
    // The last decision succeeded: nothing to retry, and nothing changes.
    let error = retry().await.unwrap_err();
    assert_eq!(error.to_string(), "nothing to retry");
    assert_eq!(f.scalar("SELECT state FROM thread_inbox").await, "done");
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM audit WHERE action='thread.retry'")
            .await,
        "1"
    );
}

#[tokio::test]
async fn one_repair_names_every_text_overflow_and_accepts_exact_character_limits() {
    let action = |summary: usize, decision: usize, acceptance: usize| {
        json!({
            "summary": "名".repeat(summary),
            "decisions":["prior", "δ".repeat(decision)],
            "delegations":[{"brief":"prepare evidence","machine":"local","workspace":"project",
                "items":[{"id":"verify","acceptance":"条".repeat(acceptance)}]}]
        })
    };
    let mut raw = action(2117, 544, 343);
    raw["note"] = json!({"next_step":"x".repeat(1001)});
    let repaired = action(2000, 500, 300);
    let f = Fixture::new(vec![Ok(raw.clone()), Ok(repaired.clone())]).await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    {
        let calls = f.parent.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].previous.as_ref(), Some(&raw));
        let error = &calls[1].errors[0];
        for message in [
            "summary has 2117 characters, maximum 2000",
            "decisions[1] has 544 characters, maximum 500",
            "note.next_step has 1001 characters, maximum 1000",
            "delegations[0].items[0].acceptance has 343 characters",
            "one nonempty line of at most 300 characters",
        ] {
            assert!(error.contains(message), "{error}");
        }
        assert!(!error.contains(['名', 'δ', '条']));
    }
    assert_eq!(
        f.scalar("SELECT summary FROM threads").await,
        repaired["summary"]
    );
    assert_eq!(
        f.scalar("SELECT decisions_json FROM threads").await,
        repaired["decisions"].to_string()
    );
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM jobs").await,
        "1"
    );
}

#[tokio::test]
async fn blank_and_multiline_acceptance_still_block_the_entire_action_after_repair() {
    let raw = json!({
        "reply":{"text":"Claimed success","status":"complete","answers":["o1"]},
        "summary":"Must not persist",
        "delegations":[{"brief":"job", "items":[
            {"id":"first", "acceptance":"a\nb"},
            {"id":"second", "acceptance":"  "}
        ]}]
    });
    let f = Fixture::new(vec![Ok(raw.clone()), Ok(raw)]).await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    {
        let calls = f.parent.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        let error = &calls[1].errors[0];
        assert!(error.contains("items[0].acceptance"), "{error}");
        assert!(error.contains("items[1].acceptance"), "{error}");
    }
    assert_eq!(f.scalar("SELECT summary FROM threads").await, "");
    assert_eq!(f.scalar("SELECT status FROM threads").await, "blocked");
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM jobs").await,
        "0"
    );
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM outbox").await,
        "0"
    );
}

#[tokio::test]
async fn invalid_repair_rejects_every_proposed_effect_and_records_both_responses() {
    let raw = json!({"reply":{"text":"Claimed success","status":"complete","answers":["o1"]},"summary":"Must not persist","context":{"branch":"must-not-change"},"delegations":[{"brief":"valid work"},{"brief":"invalid work","machine":"missing"}]});
    let f = Fixture::new(vec![Ok(raw.clone()), Ok(raw.clone())]).await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(f.parent.calls.lock().unwrap().len(), 2);
    assert_eq!(f.parent.calls.lock().unwrap()[1].previous, Some(raw));
    for table in ["jobs", "workers", "obligation_posts"] {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        assert_eq!(
            f.store
                .call(move |c| Ok(c.query_row(&sql, [], |r| r.get::<_, i64>(0))?))
                .await
                .unwrap(),
            0
        );
    }
    assert_eq!(f.scalar("SELECT summary FROM threads").await, "");
    assert_eq!(f.scalar("SELECT context_json FROM threads").await, "{}");
    assert_eq!(f.scalar("SELECT state FROM obligations").await, "open");
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM parent_turns")
            .await,
        "2"
    );
    assert_eq!(
        f.scalar("SELECT error FROM parent_turns ORDER BY id DESC LIMIT 1")
            .await,
        "parent_invalid_after_repair"
    );
    // Nothing is posted; the owner is asked to review, with both errors kept.
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM outbox").await,
        "0"
    );
    // The thread is blocked, which lists it for the owner, with the cause audited.
    assert_eq!(f.scalar("SELECT status FROM threads").await, "blocked");
    assert!(f
        .scalar("SELECT details_json FROM audit WHERE action='parent.blocked'")
        .await
        .contains("parent_invalid_after_repair"));
    for sql in [
        "SELECT json_extract(context_json,'$.validation_error') FROM parent_turns WHERE call='decide'",
        "SELECT json_extract(context_json,'$.validation_error') FROM parent_turns WHERE call='repair'",
    ] {
        let error = f.scalar(sql).await;
        assert!(error.contains("machine"), "{sql}: {error}");
    }
}

#[tokio::test]
async fn recording_faults_and_failed_fallback_commit_do_not_acknowledge_or_post() {
    for fault in [
        "parent_context_recording_failed",
        "parent_recording_failed",
        "parent_context_snapshot_missing",
        "commit",
    ] {
        let f = Fixture::new(vec![Err(ParentFailure {
            code: if fault == "commit" {
                "parent_exit_7"
            } else {
                fault
            }
            .into(),
        })])
        .await;
        f.intake(1).await;
        if fault == "commit" {
            f.store.call(|c|{c.execute_batch("CREATE TEMP TRIGGER fail_fallback BEFORE INSERT ON audit WHEN NEW.action='parent.blocked' BEGIN SELECT RAISE(ABORT,'fixture'); END;")?;Ok(())}).await.unwrap();
        }
        assert_eq!(f.actor().step(SESSION.into()).await.unwrap(), Step::Failed);
        assert_eq!(
            f.scalar("SELECT CAST(count(*) AS TEXT) FROM outbox").await,
            "0"
        );
        assert_eq!(
            f.scalar("SELECT CAST(count(*) AS TEXT) FROM parent_turns")
                .await,
            "0"
        );
        assert_eq!(f.scalar("SELECT state FROM thread_inbox").await, "pending");
        assert_eq!(
            f.scalar("SELECT state FROM obligations WHERE id='o1'")
                .await,
            "open"
        );
    }
}

#[tokio::test]
async fn channel_context_uses_frozen_budget_without_loading_attachment_content() {
    for (length, count) in [(1200, 3), (4100, 1)] {
        let f = Fixture::new(vec![Ok(json!({}))]).await;
        f.store.call(move|c|{
            for n in 1..=10 {
                c.execute("INSERT INTO messages(event_id,workspace,channel,ts,root_ts,sender,text,attachments_json,source,received_at) VALUES(?,'TTEAM','CROOM',?,?,'UBOB',?,?,'socket',0)",rusqlite::params![format!("prior{n}"),format!("{n}.0"),format!("{n}.0"),"x".repeat(length),json!([{"url":"https://private.invalid/never-read"}]).to_string()])?;
            }Ok(())
        }).await.unwrap();
        f.intake(1).await;
        assert_eq!(
            f.actor().step(SESSION.into()).await.unwrap(),
            Step::Committed
        );
        let calls = f.parent.calls.lock().unwrap();
        let context = calls[0].session["channel_context"].as_array().unwrap();
        assert_eq!(context.len(), count);
        assert_eq!(context.last().unwrap()["event_id"], "prior10");
        assert!(!serde_json::to_string(context)
            .unwrap()
            .contains("private.invalid"));
    }
}

#[tokio::test]
async fn fallback_respects_observe_only_and_owner_pause_during_failure() {
    for observe in [true, false] {
        let f = Fixture::new(vec![Err(ParentFailure {
            code: "parent_exit_7".into(),
        })])
        .await;
        f.intake(1).await;
        let mut actor = f.actor();
        actor.observe_only = observe;
        if !observe {
            *f.parent.hook.lock().unwrap() = Some(Hook::Pause(f.store.clone()));
        }
        assert_eq!(
            actor.step(SESSION.into()).await.unwrap(),
            if observe { Step::Observed } else { Step::Stale }
        );
        assert_eq!(
            f.scalar("SELECT CAST(count(*) AS TEXT) FROM outbox").await,
            "0"
        );
        assert_eq!(f.scalar("SELECT state FROM obligations").await, "open");
        assert_eq!(f.parent.calls.lock().unwrap().len(), usize::from(!observe));
        if !observe {
            assert_eq!(f.scalar("SELECT control FROM threads").await, "paused");
            assert_eq!(actor.step(SESSION.into()).await.unwrap(), Step::Observed);
            assert_eq!(f.parent.calls.lock().unwrap().len(), 1);
        }
    }
}

#[tokio::test]
async fn blank_replies_are_quiet_but_cannot_answer_obligations() {
    let f = Fixture::new(vec![
        Ok(json!({"reply":{"text":" \n","details":" ","status":"complete","answers":["o1"]}})),
        Ok(json!({"reply":{"text":" ","status":"complete"}})),
    ])
    .await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(f.parent.calls.lock().unwrap().len(), 2);
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM outbox").await,
        "0"
    );
    assert_eq!(f.scalar("SELECT state FROM obligations").await, "open");
}

#[tokio::test]
async fn infrastructure_failure_signals_do_not_spawn_recursive_signals() {
    let error = || {
        Err(ParentFailure {
            code: "parent_recording_failed".into(),
        })
    };
    let f = Fixture::new(vec![error(), error()]).await;
    f.intake(1).await;
    assert_eq!(f.actor().step(SESSION.into()).await.unwrap(), Step::Failed);
    assert_eq!(attention::sweep(&f.store, 20.).await.unwrap(), 1);
    assert_eq!(f.actor().step(SESSION.into()).await.unwrap(), Step::Failed);
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations WHERE kind='signal'")
            .await,
        "1"
    );
    assert_eq!(attention::sweep(&f.store, 20.).await.unwrap(), 0);
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM outbox").await,
        "0"
    );
}

async fn timer_with_disposition() -> Fixture {
    let f = Fixture::new(vec![Ok(json!({
        "dispositions":[{"id":"a","state":"declined","reason":"Resolved in Jira"}]
    }))])
    .await;
    f.open_timer().await;
    f
}

async fn pause_timer(f: &Fixture) {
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
}

#[tokio::test]
async fn paused_due_work_reaches_the_parent_once_after_resume_and_restart() {
    let f = timer_with_disposition().await;
    pause_timer(&f).await;
    assert_eq!(attention::sweep(&f.store, 20.).await.unwrap(), 1);
    assert_eq!(f.actor().step(SESSION.into()).await.unwrap(), Step::Idle);
    assert!(f.parent.calls.lock().unwrap().is_empty());
    assert_eq!(f.scalar("SELECT state FROM thread_inbox").await, "pending");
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
    f.clock.set(21.);
    assert_eq!(attention::sweep(&f.store, 21.).await.unwrap(), 0);
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(f.scalar("SELECT state FROM obligations").await, "declined");
    assert_eq!(attention::sweep(&f.store, 1000.).await.unwrap(), 0);
    assert_eq!(f.actor().step(SESSION.into()).await.unwrap(), Step::Idle);
    assert_eq!(f.parent.calls.lock().unwrap().len(), 1);
}

// Read all three fields in a single SQLite snapshot. Unknown values and
// multiple tokens are outside this one-timer abstraction and fail capture.
async fn wake_state(store: &Store) -> (u64, Value) {
    store
        .call(|c| {
            let row = c.query_row(
                "SELECT t.version,
                        CASE t.control WHEN 'active' THEN 0 WHEN 'paused' THEN 1 END,
                        CASE o.state WHEN 'open' THEN 'open' WHEN 'declined' THEN 'handled' END,
                        (SELECT CASE count(*) WHEN 0 THEN 'none' WHEN 1 THEN
                            CASE max(i.state) WHEN 'pending' THEN 'queued'
                                              WHEN 'processing' THEN 'claimed'
                                              WHEN 'done' THEN 'spent' END END
                         FROM thread_inbox i WHERE i.session_id=t.id
                           AND i.kind='obligation_due' AND i.ref=o.id)
                 FROM threads t JOIN obligations o ON t.id=o.session_id
                 WHERE t.id=?1 AND o.id='a'",
                [SESSION],
                |r| {
                    let paused: bool = r.get(1)?;
                    let due: String = r.get(2)?;
                    let token: String = r.get(3)?;
                    Ok((
                        u64::from(r.get::<_, u32>(0)?),
                        json!({"paused":paused, "due":due, "token":token}),
                    ))
                },
            )?;
            Ok(row)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn trace_wake() {
    async fn observe(
        trace: &mut Trace,
        f: &Fixture,
        action: &'static str,
        command: u64,
        outcome: &'static str,
    ) {
        let (revision, state) = wake_state(&f.store).await;
        trace.record(action, command, revision, outcome, state);
    }

    let mut trace = Trace::new("wake", "wake");
    let f = timer_with_disposition().await;
    observe(&mut trace, &f, "Init", 0, "observed").await;
    pause_timer(&f).await;
    observe(&mut trace, &f, "Pause", 2, "committed").await;
    attention::sweep(&f.store, 20.).await.unwrap();
    observe(&mut trace, &f, "Sweep", 1, "committed").await;
    let park = f.actor().step(SESSION.into()).await.unwrap();
    assert_eq!(park, Step::Idle);
    observe(&mut trace, &f, "Park", 1, "idle").await;
    controls::apply(
        &f.store,
        SESSION.into(),
        Control::Resume,
        Authority::Owner,
        21.,
    )
    .await
    .unwrap();
    observe(&mut trace, &f, "Resume", 3, "committed").await;
    let f = f.reopen().await;
    f.clock.set(21.);
    observe(&mut trace, &f, "Restart", 4, "recovered").await;

    // Sample at the parent boundary after claim commits and before the
    // callback returns the disposition. The final snapshot alone loses it.
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    *f.parent.hook.lock().unwrap() = Some(Hook::ObserveClaim(f.store.clone(), tx));
    let step = f.actor().step(SESSION.into()).await.unwrap();
    assert_eq!(step, Step::Committed);
    let (revision, state) = rx.try_recv().expect("missing parent claim observation");
    trace.record("Claim", 1, revision, "claimed", state);
    observe(&mut trace, &f, "Settle", 1, "committed").await;
    trace.emit();
}

#[tokio::test]
async fn observation_keeps_the_due_wake_until_an_active_turn_can_run() {
    let f = Fixture::new(vec![Ok(json!({
        "dispositions":[{"id":"a","state":"deferred","until":200.,"reason":"Wait for review"}]
    }))])
    .await;
    f.open_timer().await;
    attention::sweep(&f.store, 20.).await.unwrap();
    let mut actor = f.actor();
    actor.observe_only = true;
    assert_eq!(actor.step(SESSION.into()).await.unwrap(), Step::Observed);
    assert_eq!(actor.step(SESSION.into()).await.unwrap(), Step::Idle);
    assert!(f.parent.calls.lock().unwrap().is_empty());
    actor.observe_only = false;
    f.clock.set(81.);
    assert_eq!(actor.step(SESSION.into()).await.unwrap(), Step::Committed);
    assert_eq!(attention::sweep(&f.store, 199.).await.unwrap(), 0);
    assert_eq!(attention::sweep(&f.store, 200.).await.unwrap(), 1);
}

#[tokio::test]
async fn an_unresolved_due_turn_has_one_future_checkpoint_and_backs_off() {
    let f = Fixture::new(vec![
        Ok(json!({})),
        Ok(json!({"reply":{"text":"How did the review go?","status":"waiting"}})),
        Ok(json!({"reply":{"text":"Reviewed","status":"complete","answers":["a"]}})),
    ])
    .await;
    f.open_timer().await;
    assert_eq!(attention::sweep(&f.store, 20.).await.unwrap(), 1);
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    let f = f.reopen().await;
    assert_eq!(f.scalar("SELECT state FROM obligations").await, "deferred");
    assert_eq!(attention::sweep(&f.store, 919.).await.unwrap(), 0);
    for time in [920., 920. + 86400.] {
        f.clock.set(time);
        assert_eq!(attention::sweep(&f.store, time - 1.).await.unwrap(), 0);
        assert_eq!(attention::sweep(&f.store, time).await.unwrap(), 1);
        assert_eq!(attention::sweep(&f.store, time).await.unwrap(), 0);
        assert_eq!(
            f.actor().step(SESSION.into()).await.unwrap(),
            Step::Committed
        );
    }
    assert_eq!(
        f.scalar("SELECT state FROM obligations").await,
        "awaiting_delivery"
    );
    assert_eq!(attention::sweep(&f.store, 200000.).await.unwrap(), 0);
    assert_eq!(f.parent.calls.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn repeated_explicit_deferrals_and_an_independent_review_horizon() {
    // The observer fixes a review horizon before the first decision. Only
    // the second run also gives the scheduler a separate ask for that time.
    // Two quiet decisions precede the default three-turn streak signal.
    let start = 20.;
    let hour = 3600.;
    let second = start + 36. * hour;
    let review = start + 48. * hour;
    let third = start + 72. * hour;
    let defer = |until: f64| {
        json!({"dispositions": [{
            "id": "a", "state": "deferred", "until": until, "reason": "Pending review"
        }]})
    };
    for separate_ask in [false, true] {
        let mut first = defer(second);
        if separate_ask {
            first["asks"] = json!([{"summary":"Review unresolved work","due":review}]);
        }
        let f = Fixture::new(vec![Ok(first), Ok(defer(third))]).await;
        f.open_timer().await;
        for now in [start, second] {
            f.clock.set(now);
            assert_eq!(attention::sweep(&f.store, now).await.unwrap(), 1);
            assert_eq!(attention::sweep(&f.store, now).await.unwrap(), 0);
            assert_eq!(
                f.actor().step(SESSION.into()).await.unwrap(),
                Step::Committed
            );
        }
        let f = f.reopen().await;
        f.clock.set(review);
        let wakes = attention::sweep(&f.store, review).await.unwrap();
        assert_eq!(attention::sweep(&f.store, review).await.unwrap(), 0);
        // Report the gap as a measurement so a future escalation policy can
        // improve this result without violating a regression assertion.
        let observed = f
            .scalar(
                "SELECT json_object('next_due',due,
                     'signals',(SELECT count(*) FROM obligations WHERE kind='signal'),
                     'posts',(SELECT count(*) FROM outbox),
                     'jobs',(SELECT count(*) FROM jobs))
                 FROM obligations WHERE id='a' AND state='deferred'",
            )
            .await;
        println!("separate_ask={separate_ask} review_wakes={wakes} {observed}");
        let measurement: Value = serde_json::from_str(&observed).unwrap();
        assert_eq!(measurement["next_due"].as_f64(), Some(third));
        assert_eq!(measurement["posts"], 0);
        assert_eq!(measurement["jobs"], 0);
        if separate_ask {
            assert_eq!(wakes, 1);
            assert_eq!(
                f.scalar(
                    "SELECT count(*) || '' FROM thread_inbox i JOIN obligations o ON o.id=i.ref
                     WHERE i.kind='obligation_due' AND i.state='pending'
                     AND o.kind='ask' AND o.id!='a'"
                )
                .await,
                "1"
            );
        }
        f.clock.set(third);
        assert_eq!(attention::sweep(&f.store, third).await.unwrap(), 1);
        assert_eq!(attention::sweep(&f.store, third).await.unwrap(), 0);
        assert_eq!(
            f.scalar(
                "SELECT count(*) || '' FROM thread_inbox
                 WHERE kind='obligation_due' AND ref='a' AND state='pending'"
            )
            .await,
            "1"
        );
    }
}

#[tokio::test]
async fn owner_closure_during_a_due_call_fences_its_reply_and_timer() {
    let f = Fixture::new(vec![Ok(
        json!({"reply":{"text":"Still waiting","status":"waiting"}}),
    )])
    .await;
    f.open_timer().await;
    attention::sweep(&f.store, 20.).await.unwrap();
    *f.parent.hook.lock().unwrap() = Some(Hook::CloseDue(f.store.clone()));
    assert_eq!(f.actor().step(SESSION.into()).await.unwrap(), Step::Stale);
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Observed
    );
    assert_eq!(
        f.scalar("SELECT state FROM obligations").await,
        "owner_closed"
    );
    assert_eq!(f.scalar("SELECT count(*) || '' FROM outbox").await, "0");
    assert_eq!(attention::sweep(&f.store, 200000.).await.unwrap(), 0);
}

#[tokio::test]
async fn held_due_work_survives_failure_and_runs_after_successful_owner_reopening() {
    let f=Fixture::new(vec![Err(ParentFailure{code:"parent_exit_7".into()}),Ok(json!({"reopen_blocked":true,"reply":{"text":"Ready to review outstanding asks","status":"complete"}})),Ok(json!({"reply":{"text":"Answer","status":"complete","answers":["o1"]}}))]).await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    f.clock.set(1000.);
    attention::sweep(&f.store, 1000.).await.unwrap();
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Observed
    );
    assert_eq!(
        f.scalar("SELECT state FROM thread_inbox WHERE kind='obligation_due'")
            .await,
        "pending"
    );
    assert_eq!(f.parent.calls.lock().unwrap().len(), 1);
    controls::apply(
        &f.store,
        SESSION.into(),
        Control::Instruct {
            text: "Backend fixed; continue reviewing".into(),
        },
        Authority::Owner,
        1000.,
    )
    .await
    .unwrap();
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    f.clock.set(1061.);
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(
        f.parent.calls.lock().unwrap()[2].trigger["kind"],
        "obligation_due"
    );
    assert_eq!(
        f.scalar("SELECT state FROM obligations").await,
        "awaiting_delivery"
    );
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM thread_inbox WHERE kind='obligation_due'")
            .await,
        "1"
    );
}

// #141: the stand-in for a failed call blocks the thread; the next successful
// turn, here on a peer's mention with no owner instruction and no
// reopen_blocked, reopens it and drops the stand-in note.
#[tokio::test]
async fn successful_turn_after_a_failed_call_reopens_the_thread_without_reopen_blocked() {
    let f = Fixture::new(vec![
        Err(ParentFailure {
            code: "parent_exit_1".into(),
        }),
        Ok(json!({"reply":{"text":"On it","status":"complete","answers":["o2"]}})),
    ])
    .await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(f.scalar("SELECT status FROM threads").await, "blocked");
    assert_eq!(
        f.scalar("SELECT json_extract(data_json,'$.next_step') FROM notes ORDER BY revision DESC LIMIT 1").await,
        "Owner review before retrying"
    );
    f.intake(2).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    {
        let calls = f.parent.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].session["parent_review_required"], true);
        assert_eq!(calls[1].session["status"], "blocked");
    }
    assert_eq!(f.scalar("SELECT status FROM threads").await, "complete");
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM outbox").await,
        "1"
    );
    assert_eq!(
        f.scalar("SELECT state FROM obligations WHERE id='o2'")
            .await,
        "awaiting_delivery"
    );
    assert_eq!(
        f.scalar("SELECT json_extract(data_json,'$.blocker')||'|'||json_extract(data_json,'$.next_step') FROM notes ORDER BY revision DESC LIMIT 1").await,
        "|"
    );
    assert_eq!(
        f.scalar("SELECT error FROM parent_turns ORDER BY id DESC LIMIT 1")
            .await,
        ""
    );
}

// The parent may still block on its own after a failed call: the thread then
// stays blocked on the parent's reason, not the stand-in's.
#[tokio::test]
async fn parent_blocking_again_after_a_failed_call_keeps_the_thread_blocked() {
    let f = Fixture::new(vec![
        Err(ParentFailure {
            code: "parent_exit_1".into(),
        }),
        Ok(json!({"reply":{"text":"Blocked: I need the branch name.","status":"blocked"},"note":{"blocker":"branch name unknown"}})),
    ])
    .await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    f.intake(2).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(f.scalar("SELECT status FROM threads").await, "blocked");
    assert_eq!(
        f.scalar("SELECT json_extract(data_json,'$.blocker')||'|'||json_extract(data_json,'$.next_step') FROM notes ORDER BY revision DESC LIMIT 1").await,
        "branch name unknown|"
    );
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations WHERE state='open'")
            .await,
        "2"
    );
}

// Only the stand-in's own note fields are dropped: what the reopening turn
// writes itself is kept.
#[tokio::test]
async fn reopening_after_a_failed_call_keeps_the_note_the_parent_writes_now() {
    let f = Fixture::new(vec![
        Err(ParentFailure {
            code: "parent_timeout".into(),
        }),
        Ok(json!({"reply":{"text":"Running it; Zoey reviews after.","status":"complete"},"note":{"blocker":"Zoey's review pending","next_step":"Ask Zoey"}})),
    ])
    .await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    f.intake(2).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(f.scalar("SELECT status FROM threads").await, "complete");
    assert_eq!(
        f.scalar("SELECT json_extract(data_json,'$.blocker')||'|'||json_extract(data_json,'$.next_step') FROM notes ORDER BY revision DESC LIMIT 1").await,
        "Zoey's review pending|Ask Zoey"
    );
}

#[tokio::test]
async fn failed_parent_turns_post_nothing_and_a_new_mention_retries_the_parent() {
    let f = Fixture::new(vec![
        Err(ParentFailure {
            code: "parent_timeout".into(),
        }),
        Err(ParentFailure {
            code: "parent_exit_7".into(),
        }),
    ])
    .await;
    let actor = f.actor();
    f.intake(1).await;
    assert_eq!(actor.step(SESSION.into()).await.unwrap(), Step::Committed);
    // A new request in the blocked thread tries the parent again; neither
    // failure is posted, each keeps its own cause, and both asks stay open.
    f.intake(2).await;
    assert_eq!(actor.step(SESSION.into()).await.unwrap(), Step::Committed);
    assert_eq!(f.parent.calls.lock().unwrap().len(), 2);
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM outbox").await,
        "0"
    );
    assert_eq!(f.scalar("SELECT status FROM threads").await, "blocked");
    assert_eq!(
        f.scalar(
            "SELECT group_concat(json_extract(context_json,'$.failure'),',') FROM parent_turns"
        )
        .await,
        "parent_timeout,parent_exit_7"
    );
    assert_eq!(
        f.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations WHERE state='open'")
            .await,
        "2"
    );
}

#[tokio::test]
async fn owner_closed_asks_retire_held_due_events_without_another_model_call() {
    let f = Fixture::new(vec![Err(ParentFailure {
        code: "parent_exit_7".into(),
    })])
    .await;
    f.intake(1).await;
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    f.clock.set(1000.);
    attention::sweep(&f.store, 1000.).await.unwrap();
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Observed
    );
    attention::disposition(
        &f.store,
        "o1".into(),
        attention::Disposition::OwnerClosed {
            reason: "Resolved independently".into(),
        },
        Authority::Owner,
        1001.,
    )
    .await
    .unwrap();
    f.clock.set(1061.);
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Observed
    );
    assert_eq!(
        f.scalar("SELECT state FROM thread_inbox WHERE kind='obligation_due'")
            .await,
        "done"
    );
    assert_eq!(f.parent.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn waiting_worker_result_addresses_the_owner_who_requested_the_work() {
    let f = Fixture::new(vec![Ok(
        json!({"reply":{"text":"Which option should I use?","status":"waiting"}}),
    )])
    .await;
    f.intake(1).await;
    // A completed job whose originating instruction came through owner controls.
    f.store.call(|c| {
        c.execute("UPDATE thread_inbox SET state='done'", [])?;
        c.execute("INSERT INTO thread_inbox(session_id,kind,ref,payload_json,created,state,dedup_key) VALUES(?,'owner_instruction','instruction','{}',10,'done','owner-origin')", [SESSION])?;
        let origin = c.last_insert_rowid();
        c.execute("INSERT INTO workers(id,session_id,machine,workspace,backend,created,updated) VALUES('worker',?,'local','project','codex',10,10)", [SESSION])?;
        c.execute("INSERT INTO jobs(id,worker_id,session_id,brief,status,result_json,inbox_id,queued_at) VALUES('job','worker',?,'Review options','done','{}',?,10)", rusqlite::params![SESSION,origin])?;
        c.execute("INSERT INTO thread_inbox(session_id,kind,ref,payload_json,created,dedup_key) VALUES(?,'worker_result','job','{}',11,'job-result')", [SESSION])?;
        Ok(())
    }).await.unwrap();
    assert_eq!(
        f.actor().step(SESSION.into()).await.unwrap(),
        Step::Committed
    );
    assert_eq!(
        f.scalar("SELECT text FROM outbox WHERE kind='report'")
            .await,
        "<@UOWNER> Which option should I use?"
    );
}

/// The Jira board watcher has no model: it opens an ask outside any turn.
/// That ask must reach the parent as a turn that carries the finding.
#[tokio::test]
async fn a_board_watcher_report_gives_the_parent_a_turn_with_the_finding() {
    struct OneIssue;
    impl fridica::watch::Board for OneIssue {
        fn search<'a>(
            &'a self,
            _: &'a str,
            queries: &'a [fridica::watch::Query],
        ) -> AdapterFuture<'a, anyhow::Result<Vec<fridica::watch::SearchResult>>> {
            Box::pin(async move {
                Ok(queries
                    .iter()
                    .map(|q| {
                        if q.jql != "sprint = 7" {
                            return vec![];
                        }
                        vec![json!({"key":"PM-1","fields":{"summary":"Port the solver",
                            "issuetype":{"name":"Task"},"priority":{"name":"High"},
                            "status":{"name":"In Progress","statusCategory":{"name":"In Progress"}},
                            "assignee":{"displayName":"Alice"},
                            "created":"2026-12-01T09:00-0500","updated":"2026-12-13T16:14-0500",
                            "customFields":{"Story point estimate":{"id":"customfield_10016","value":5}}}})]
                    })
                    .map(|issues| fridica::watch::SearchResult {
                        issues, coverage: fridica::watch::PageCoverage::Complete,
                    })
                    .collect())
            })
        }
    }
    let f = Fixture::new(vec![
        Ok(json!({"reply":null})),
        Ok(json!({"reply":{"text":"<@UALICE> is PM-1 still moving?","status":"complete"}})),
    ])
    .await;
    // A campaign the owner started, tracked in sprint 7.
    attention::intake(
        &f.store,
        Message {
            event_id: "root".into(),
            workspace: "TTEAM".into(),
            channel: "CROOM".into(),
            ts: "100.1".into(),
            thread_ts: None,
            sender: "UOWNER".into(),
            text: "Port the solver. Alice owns it.".into(),
            files: vec![],
            source: "socket".into(),
            meta: None,
            attachments: vec![],
        },
        "UOWNER".into(),
        10.,
        900.,
        "o-root".into(),
    )
    .await
    .unwrap();
    {
        use fridica::core::store::Store as _;
        f.store
            .transact(|u| {
                u.patch_context(
                    SESSION,
                    r#"{"jira_sprint":"https://fridica.atlassian.net/issues/?jql=sprint%20%3D%207"}"#,
                )
            })
            .await
            .unwrap();
    }
    // High priority reduces the regular 20-hour allowance to 4 hours.
    let now = 1_797_196_440. + 5. * 3600.;
    f.clock.set(now);
    let watcher = fridica::watch::Watcher {
        config: f.config.clone(),
        store: Arc::new(f.store.clone()),
        clock: f.clock.clone(),
        board: Arc::new(OneIssue),
    };
    let reports = watcher.pass(&mut Default::default()).await.unwrap();
    assert_eq!(reports[0].1.stalled[0].key, "PM-1");
    assert_eq!(attention::sweep(&f.store, now).await.unwrap(), 1);
    for _ in 0..4 {
        f.actor().step(SESSION.into()).await.unwrap();
    }
    {
        let calls = f.parent.calls.lock().unwrap();
        let call = calls
            .iter()
            .find(|c| c.trigger["kind"] == "obligation_due")
            .expect("the report gave the parent no turn");
        let ask = call
            .obligations
            .iter()
            .find(|o| o["id"] == call.trigger["ref"])
            .unwrap();
        assert_eq!(ask["source"]["kind"], "jira_watch");
        let issue = &ask["source"]["issues"][0];
        assert_eq!(issue["key"], "PM-1");
        assert_eq!(issue["priority"], "High");
        assert_eq!(issue["priority_weight"], 0.2);
        assert_eq!(issue["allowance_hours"], 4.);
        assert_eq!(
            ask["source"]["issues"][0]["url"],
            "https://fridica.atlassian.net/browse/PM-1"
        );
        assert!(ask["summary"].as_str().unwrap().contains("PM-1"));
    }
    assert_eq!(
        f.scalar("SELECT text FROM outbox WHERE kind='reply'").await,
        "<@UALICE> is PM-1 still moving?"
    );
}
