use fridica::{
    config::{self, Config, LoadContext},
    core::{
        delivery::*,
        parent::*,
        time::{ReplayClock, SequenceIds},
        worker::*,
    },
    lark::{ingress, Settings},
    store::Store,
    threads::runtime::{Adapters, Runtime},
    workers::protocol::*,
};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

fn source(root: &Path) -> String {
    format!(
        r#"[owner]
profile="Lark test bot"
[lark]
app_id="cli_app"
bot_open_id="ou_bot"
chats=["oc_room"]
app_secret_env="CUSTOM_LARK_SECRET"
[parent]
backend="codex"
[github]
enabled=false
[machines.local]
backends=["codex"]
[machines.local.workspaces]
project="{}"
[state]
path="{}"
"#,
        root.join("project").display(),
        root.join("db").display()
    )
}
fn parse(root: &Path, source: &str) -> anyhow::Result<Config> {
    config::loader::parse(
        source,
        &root.join("config.toml"),
        &LoadContext {
            home: root.into(),
            runtime_dir: None,
            uid: 1,
            protected: vec![],
        },
    )
}
fn fixture() -> (tempfile::TempDir, Config) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("project")).unwrap();
    let text = source(dir.path());
    std::fs::write(dir.path().join("config.toml"), &text).unwrap();
    let config = parse(dir.path(), &text).unwrap();
    (dir, config)
}
fn event(message: &str, root: &str, time: &str) -> Value {
    json!({"schema":"2.0","header":{"app_id":"cli_app","event_type":"im.message.receive_v1","event_id":format!("event_{message}")},
        "event":{"sender":{"sender_type":"user","sender_id":{"open_id":"ou_human"}},"message":{
            "message_id":message,"root_id":root,"chat_id":"oc_room","chat_type":"group","create_time":time,
            "message_type":"text","content":json!({"text":"@_user_1 run the project tests"}).to_string(),
            "mentions":[{"key":"@_user_1","id":{"open_id":"ou_bot"}}]}}})
}
#[test]
fn configuration_selects_lark_without_slack_credentials_and_rejects_ambiguous_scope() {
    let (dir, config) = fixture();
    assert_eq!(config.owner.slack_user, "ou_bot");
    assert_eq!(config.slack.workspace, "cli_app");
    assert!(!config.slack.general_messages);
    assert_eq!(
        config.secret_env(),
        ["CUSTOM_LARK_SECRET", "LARK_APP_SECRET"]
    );
    for text in [
        source(dir.path()) + "\n[slack]\n",
        source(dir.path()).replace("chats=[\"oc_room\"]", "chats=[]"),
        source(dir.path()).replace("[owner]", "[owner]\nslack_user='UOWNER'"),
        source(dir.path()).replace("[parent]", "delegate_chats=['oc_elsewhere']\n[parent]"),
    ] {
        assert!(parse(dir.path(), &text).is_err());
    }
    let env = std::collections::BTreeMap::from([
        ("CUSTOM_LARK_SECRET".into(), "private-custom".into()),
        ("LARK_APP_SECRET".into(), "private-default".into()),
        ("PATH".into(), "/bin".into()),
    ]);
    let clean = fridica::exec::process::scrubbed_environment(
        env,
        &config.secret_env().map(str::to_owned),
        &Default::default(),
    );
    assert_eq!(clean.len(), 1);
    assert!(clean.contains_key(std::ffi::OsStr::new("PATH")));
    let enabled = parse(
        dir.path(),
        &source(dir.path()).replace(
            "[lark]",
            "[lark]\nhistory_enabled=true\ngeneral_messages=true",
        ),
    )
    .unwrap();
    assert!(enabled.slack.general_messages);
    assert!(enabled.lark.unwrap().history_enabled);
}

#[tokio::test]
async fn old_lark_history_stays_context_while_recent_and_live_messages_enter_intake() {
    use fridica::core::store::Store as _;
    let (_dir, config) = fixture();
    let settings = config.lark.clone().unwrap();
    let store = Store::open(config.state.path.clone()).await.unwrap();
    let runtime = Runtime::start(
        store.clone(),
        Arc::new(config),
        Adapters {
            parent: Arc::new(Coordinator::default()),
            delivery: Arc::new(Sink::default()),
            workers: Arc::new(FactoryImpl(Arc::new(Agent::default()))),
            job_io: Arc::new(NoJobIo),
            machine_load: None,
        },
        Arc::new(ReplayClock::new(1700259200.)),
        Arc::new(SequenceIds::default()),
        false,
    )
    .await
    .unwrap();
    for (id, time, private, history, queued) in [
        ("om_old_dm", "1700000000000", true, true, false),
        ("om_old_mention", "1700000000000", false, true, false),
        ("om_cutoff_dm", "1700172800000", true, true, true),
        ("om_live_dm", "1700000000000", true, false, true),
    ] {
        let mut payload = event(id, "", time);
        if private {
            payload["event"]["message"]["chat_type"] = json!("p2p");
            payload["event"]["message"]["mentions"] = json!([]);
            payload["event"]["message"]["content"] =
                json!(json!({"text":"run the report"}).to_string());
        }
        let mut message = ingress::normalize(&settings, &payload).unwrap().unwrap();
        let session = message.session_id();
        let result = if history {
            message.source = "lark_history".into();
            runtime.intake_history(message.clone(), 1700172800.).await
        } else {
            runtime.intake(message.clone()).await
        };
        assert_eq!(result.unwrap().is_some(), queued, "{id}");
        let messages = store
            .transact(move |u| u.thread_messages(&session, 10))
            .await
            .unwrap();
        assert_eq!(
            messages.len(),
            1,
            "history must remain available as context"
        );
        assert_eq!(messages[0].text, message.text);
        assert!(runtime
            .intake_history(message, 1700172800.)
            .await
            .unwrap()
            .is_none());
    }
    runtime.close().await.unwrap();
}

#[tokio::test]
async fn only_configured_human_admin_can_issue_owner_instructions() {
    let (dir, _) = fixture();
    let text = source(dir.path()).replace("[lark]", "[lark]\nadmin_open_id='ou_human'");
    let config = parse(dir.path(), &text).unwrap();
    assert_eq!(config.administrator(), "ou_human");
    assert_eq!(config.owner.slack_user, "ou_bot");
    assert!(parse(
        dir.path(),
        &text.replace("admin_open_id='ou_human'", "admin_open_id='ou_bot'")
    )
    .is_err());
    let settings = config.lark.clone().unwrap();
    let parent = Arc::new(Coordinator::default());
    parent
        .replies
        .lock()
        .unwrap()
        .push_back(json!({"reply":{"text":"Owner instruction accepted.","status":"complete"}}));
    let sink = Arc::new(Sink::default());
    let runtime = Runtime::start(
        Store::open(config.state.path.clone()).await.unwrap(),
        Arc::new(config),
        Adapters {
            parent: parent.clone(),
            delivery: sink,
            workers: Arc::new(FactoryImpl(Arc::new(Agent::default()))),
            job_io: Arc::new(NoJobIo),
            machine_load: None,
        },
        Arc::new(ReplayClock::new(1700000001.)),
        Arc::new(SequenceIds::default()),
        false,
    )
    .await
    .unwrap()
    .with_configuration_editor(
        {
            let parent = parent.clone();
            Arc::new(move |_| Ok(parent.clone()))
        },
        LoadContext {
            home: dir.path().into(),
            runtime_dir: None,
            uid: 1,
            protected: vec![],
        },
    );
    std::fs::write(dir.path().join("config.toml"), &text).unwrap();
    let changed = runtime
        .update_configuration(
            "limits",
            json!({"max_jobs":2}),
            fridica::core::Authority::Owner,
        )
        .await
        .unwrap();
    assert_eq!(changed.limits.max_jobs, 2);
    let mut payload = event("om_root", "", "1700000000000");
    payload["event"]["message"]["content"] =
        json!(json!({"text":"@_user_1 !f Report status"}).to_string());
    payload["event"]["sender"]["sender_id"]["open_id"] = json!("ou_other");
    assert!(runtime
        .intake(ingress::normalize(&settings, &payload).unwrap().unwrap())
        .await
        .unwrap()
        .is_none());
    payload["event"]["sender"]["sender_id"]["open_id"] = json!("ou_human");
    let message = ingress::normalize(&settings, &payload).unwrap().unwrap();
    assert!(runtime
        .intake_history(message.clone(), 1699990000.)
        .await
        .unwrap()
        .is_none());
    assert!(runtime.intake(message.clone()).await.unwrap().is_some());
    assert!(runtime.intake(message).await.unwrap().is_none());
    runtime.pass().await.unwrap();
    assert_eq!(parent.calls.lock().unwrap().len(), 1);
    assert_eq!(
        parent.calls.lock().unwrap()[0].trigger["kind"],
        "owner_instruction"
    );
    // Replayed administrator commands must never acquire live owner authority.
    payload["event"]["message"]["message_id"] = json!("om_historical_command");
    let mut replay = ingress::normalize(&settings, &payload).unwrap().unwrap();
    replay.source = "lark_history".into();
    assert!(runtime
        .intake_history(replay, 1699990000.)
        .await
        .unwrap()
        .is_none());
    runtime.pass().await.unwrap();
    assert_eq!(parent.calls.lock().unwrap().len(), 1);
    runtime.close().await.unwrap();
}
#[test]
fn normalizes_mentions_roots_and_time_without_admitting_bots_or_other_apps() {
    let (_dir, config) = fixture();
    let settings = config.lark.unwrap();
    let original = event("om_reply", "om_root", "1700000000123");
    let message = ingress::normalize(&settings, &original).unwrap().unwrap();
    assert_eq!(message.session_id(), "cli_app:oc_room:om_root");
    assert_eq!(message.text, "<@ou_bot> run the project tests");
    assert!(message.ts.parse::<f64>().unwrap() >= 1700000000.123);
    assert_ne!(
        message.ts,
        ingress::timestamp("1700000000123", "om_other").unwrap()
    );
    let mut wrong = original.clone();
    wrong["header"]["app_id"] = json!("cli_other");
    assert!(ingress::normalize(&settings, &wrong).is_err());
    let mut bot = original.clone();
    bot["event"]["sender"]["sender_type"] = json!("app");
    assert!(ingress::normalize(&settings, &bot).unwrap().is_none());
    let mut outside = original.clone();
    outside["event"]["message"]["chat_id"] = json!("oc_outside");
    assert!(ingress::normalize(&settings, &outside).unwrap().is_none());
    let mut file = original.clone();
    file["event"]["message"]["message_type"] = json!("file");
    assert!(ingress::normalize(&settings, &file).unwrap().is_none());
    let mut dm = original;
    dm["event"]["message"]["chat_type"] = json!("p2p");
    dm["event"]["message"]["mentions"] = json!([]);
    assert!(ingress::normalize(&settings, &dm)
        .unwrap()
        .unwrap()
        .text
        .starts_with("<@ou_bot>"));
}

#[test]
fn rich_text_and_files_preserve_text_mentions_and_scoped_resource_references() {
    let (_, config) = fixture();
    let settings = config.lark.unwrap();
    let mut payload = event("om_file", "om_root", "1700000000123");
    payload["event"]["message"]["message_type"] = json!("file");
    payload["event"]["message"]["content"] =
        json!(json!({"file_key":"file_v3_a-b","file_name":"report.txt"}).to_string());
    let file = ingress::normalize(&settings, &payload).unwrap().unwrap();
    assert_eq!(file.attachments[0]["name"], "report.txt");
    assert_eq!(
        file.attachments[0]["url"],
        "lark-resource:oc_room:om_file:file:file_v3_a-b"
    );
    payload["event"]["message"]["message_type"] = json!("post");
    payload["event"]["message"]["content"] = json!(json!({"title":"Review","content":[[{"tag":"at","user_id":"ou_bot"},{"tag":"text","text":" check "},{"tag":"a","text":"source","href":"https://example.com"}],[{"tag":"img","image_key":"img_v3_a"}]]}).to_string());
    let post = ingress::normalize(&settings, &payload).unwrap().unwrap();
    assert!(post.text.contains("<@ou_bot>"));
    assert!(post.text.contains("https://example.com"));
    assert_eq!(post.attachments[0]["mimetype"], "image/png");
}

#[test]
fn setup_updates_lark_human_and_chat_scope_without_adding_a_slack_section() {
    let (dir, _) = fixture();
    let path = dir.path().join("config.toml");
    fridica::config::setup::Draft::open(path.clone())
        .unwrap()
        .apply(fridica::config::setup::Identity {
            owner: Some("ou_admin".into()),
            workspace: None,
            channels: vec!["oc_second".into()],
        })
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let config = parse(dir.path(), &text).unwrap();
    assert_eq!(config.administrator(), "ou_admin");
    assert_eq!(config.lark.unwrap().chats, vec!["oc_second"]);
    assert!(!text.contains("[slack]"));
}
#[derive(Default)]
struct Coordinator {
    replies: Mutex<VecDeque<Value>>,
    calls: Mutex<Vec<ParentRequest>>,
}
impl Parent for Coordinator {
    fn decide(&self, request: ParentRequest) -> AdapterFuture<'_, Result<Value, ParentFailure>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(request);
            Ok(self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected parent call"))
        })
    }
}
#[derive(Default)]
struct Sink(Mutex<Vec<ClaimedPost>>);
impl Delivery for Sink {
    fn send(&self, claim: ClaimedPost) -> AdapterFuture<'_, DeliveryOutcome> {
        Box::pin(async move {
            assert_eq!(claim.post.thread_ts.as_deref(), Some("om_root"));
            let reference = format!("1700000001.{}", claim.id);
            self.0.lock().unwrap().push(claim);
            DeliveryOutcome::Sent { reference }
        })
    }
}
#[derive(Default)]
struct Agent(Mutex<Vec<RunRequest>>, std::sync::atomic::AtomicBool);
impl Worker for Agent {
    fn alive(&self) -> bool {
        !self.1.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn busy(&self) -> bool {
        false
    }
    fn run(
        &self,
        request: RunRequest,
        _: WorkerRecord,
        _: Job,
        _: Arc<dyn ApprovalHandler>,
    ) -> AdapterFuture<'_, Result<Outcome, WorkerFailure>> {
        Box::pin(async move {
            self.0.lock().unwrap().push(request);
            Ok(Outcome {
                result: serde_json::from_value(
                    json!({"status":"done","summary":"Tests passed","report":"Tests passed."}),
                )
                .unwrap(),
                backend_session_id: "backend-lark".into(),
            })
        })
    }
    fn interrupt(&self) -> AdapterFuture<'_, Result<(), WorkerFailure>> {
        Box::pin(async { Ok(()) })
    }
    fn close(&self) -> AdapterFuture<'_, Result<(), WorkerFailure>> {
        Box::pin(async {
            self.1.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
    }
}
struct FactoryImpl(Arc<Agent>);
impl Factory for FactoryImpl {
    fn instructions(&self, _: &Config, _: &WorkerRecord) -> anyhow::Result<String> {
        Ok("Test worker".into())
    }
    fn create(&self, _: WorkerSpec) -> Result<Arc<dyn Worker>, WorkerFailure> {
        Ok(self.0.clone())
    }
}
fn delegation(worker: &str) -> Value {
    json!({"reply":{"text":"Running tests.","status":"complete"},"delegations":[{"brief":"Run project tests","machine":"local","workspace":"project","worker_id":worker}]})
}
#[tokio::test]
async fn lark_event_executes_job_reports_and_resumes_same_worker_after_followup() {
    let (_dir, config) = fixture();
    let settings: Settings = config.lark.clone().unwrap();
    let store = Store::open(config.state.path.clone()).await.unwrap();
    let parent = Arc::new(Coordinator::default());
    parent.replies.lock().unwrap().push_back(delegation(""));
    let sink = Arc::new(Sink::default());
    let agent = Arc::new(Agent::default());
    let clock = Arc::new(ReplayClock::new(1700000010.));
    let runtime = Runtime::start(
        store.clone(),
        Arc::new(config),
        Adapters {
            parent: parent.clone(),
            delivery: sink.clone(),
            workers: Arc::new(FactoryImpl(agent.clone())),
            job_io: Arc::new(NoJobIo),
            machine_load: None,
        },
        clock,
        Arc::new(SequenceIds::default()),
        false,
    )
    .await
    .unwrap();
    let first = ingress::normalize(&settings, &event("om_root", "", "1700000000000"))
        .unwrap()
        .unwrap();
    assert!(runtime.intake(first.clone()).await.unwrap().is_some());
    assert!(runtime.intake(first).await.unwrap().is_none());
    for expected in 1..=2 {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                runtime.pass().await.unwrap();
                let reports = sink
                    .0
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|p| p.post.text == "Tests passed.")
                    .count();
                if reports == expected {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if expected == 1 {
            let worker: String = store
                .call(|c| Ok(c.query_row("SELECT id FROM workers", [], |r| r.get(0))?))
                .await
                .unwrap();
            parent
                .replies
                .lock()
                .unwrap()
                .push_back(delegation(&worker));
            let second =
                ingress::normalize(&settings, &event("om_followup", "om_root", "1700000002000"))
                    .unwrap()
                    .unwrap();
            runtime.intake(second).await.unwrap();
        }
    }
    assert_eq!(parent.calls.lock().unwrap().len(), 2);
    {
        let calls = agent.0.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].resume.is_empty());
        assert_eq!(calls[1].resume, "backend-lark");
    }
    let workers: i64 = store
        .call(|c| Ok(c.query_row("SELECT count(*) FROM workers", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(workers, 1);
    runtime.close().await.unwrap();
}

#[tokio::test]
async fn native_references_supply_linked_thread_state_without_crossing_chats() {
    struct LinkSink;
    impl Delivery for LinkSink {
        fn send(&self, claim: ClaimedPost) -> AdapterFuture<'_, DeliveryOutcome> {
            Box::pin(async move {
                DeliveryOutcome::Sent {
                    reference: format!("1700000010.{}", claim.id),
                }
            })
        }
    }
    let (_dir, config) = fixture();
    let settings = config.lark.clone().unwrap();
    let parent = Arc::new(Coordinator::default());
    parent.replies.lock().unwrap().extend([
        json!({"reply":{"text":"Done","status":"complete"},"summary":"Tests passed for release candidate"}),
        json!({"reply":{"text":"Related task found","status":"complete"}}),
    ]);
    let runtime = Runtime::start(
        Store::open(config.state.path.clone()).await.unwrap(),
        Arc::new(config),
        Adapters {
            parent: parent.clone(),
            delivery: Arc::new(LinkSink),
            workers: Arc::new(FactoryImpl(Arc::new(Agent::default()))),
            job_io: Arc::new(NoJobIo),
            machine_load: None,
        },
        Arc::new(ReplayClock::new(1700000010.)),
        Arc::new(SequenceIds::default()),
        false,
    )
    .await
    .unwrap();
    for (id, text) in [
        ("om_first", "@_user_1 verify release"),
        (
            "om_second",
            "@_user_1 summarize lark:oc_room:om_first and lark:oc_room:om_detail and lark:oc_other:om_unrelated",
        ),
    ] {
        if id=="om_second" {
            for (message,root) in [("om_detail","om_first"),("om_unrelated","")] {
                let mut history=event(message,root,"1699900000000");
                history["event"]["message"]["content"]=json!(json!({"text":"historical context"}).to_string());
                let mut message=ingress::normalize(&settings,&history).unwrap().unwrap();
                message.source="lark_history".into();
                runtime.intake_history(message,1699990000.).await.unwrap();
            }
        }
        let mut payload = event(id, "", "1700000000000");
        payload["event"]["message"]["content"] = json!(json!({"text":text}).to_string());
        runtime
            .intake(ingress::normalize(&settings, &payload).unwrap().unwrap())
            .await
            .unwrap();
        runtime.pass().await.unwrap();
    }
    let calls = parent.calls.lock().unwrap().clone();
    let links = calls[1].session["linked_threads"].as_array().unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["thread"], "om_first");
    assert_eq!(links[0]["summary"], "Tests passed for release candidate");
    runtime.close().await.unwrap();
}

#[test]
fn only_configured_peer_bots_can_enter_as_generated_messages() {
    let (_dir, config) = fixture();
    let mut value = serde_json::to_value(config.lark.unwrap()).unwrap();
    value["peers"] = json!([{"app_id":"cli_peer","open_id":"ou_peer"}]);
    let settings: Settings = serde_json::from_value(value).unwrap();
    let mut payload = event("om_peer", "om_root", "1700000000000");
    payload["event"]["sender"]["sender_type"] = json!("app");
    payload["event"]["sender"]["sender_id"]["open_id"] = json!("ou_peer");
    let m = ingress::normalize(&settings, &payload).unwrap().unwrap();
    assert_eq!(m.meta.as_ref().unwrap()["owner"], "ou_peer");
    assert_eq!(m.source, "lark_peer");
    payload["event"]["sender"]["sender_id"]["open_id"] = json!("ou_unknown");
    assert!(ingress::normalize(&settings, &payload).unwrap().is_none());
    payload["event"]["sender"]["sender_id"]["open_id"] = json!("ou_peer");
    payload["event"]["message"]["mentions"] = json!([]);
    assert!(ingress::normalize(&settings, &payload).unwrap().is_none());
}
