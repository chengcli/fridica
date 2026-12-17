use super::{
    tests::{auth, server},
    *,
};
use std::sync::Arc;

#[tokio::test]
async fn catchup_continues_after_chat_failure_and_retries_its_watermark() {
    use crate::{
        config::{loader, LoadContext},
        core::{
            store::{Store as _, Watermark},
            time::{ReplayClock, SequenceIds},
        },
        daemon::composition::{self, Mode},
        store::Store,
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("project")).unwrap();
    let source = format!(
        "[owner]\n[lark]\napp_id='cli_app'\nbot_open_id='ou_bot'\nchats=['oc_failed','oc_room']\n[github]\nenabled=false\n[machines.local.workspaces]\nproject='{}'\n[state]\npath='{}'\n",
        dir.path().join("project").display(), dir.path().join("db").display()
    );
    let config = loader::parse(
        &source,
        &dir.path().join("config.toml"),
        &LoadContext {
            home: dir.path().into(),
            runtime_dir: None,
            uid: 1,
            protected: vec![],
        },
    )
    .unwrap();
    let denied = (200, json!({"code":99991672,"msg":"no permission"}));
    let mode = (200, json!({"code":0,"data":{"chat_mode":"group"}}));
    let empty = (200, json!({"code":0,"data":{"has_more":false,"items":[]}}));
    let mut replies = auth();
    replies.extend([
        denied.clone(), // Optional name refresh.
        denied.clone(), // First chat's history mode probe fails.
        mode.clone(),
        (
            200,
            json!({"code":0,"data":{"has_more":false,"items":[{
                "message_id":"om_missed","chat_id":"oc_room","msg_type":"text",
                "create_time":"1700000000000",
                "sender":{"id":"ou_human","id_type":"open_id","sender_type":"user"},
                "body":{"content":"{\"text\":\"<@ou_bot> run the report\"}"}
            }]}}),
        ),
        // A later pass can recover the failed chat from its old watermark.
        denied,
        mode.clone(),
        empty.clone(),
        mode,
        empty.clone(),
        empty,
    ]);
    let (origin, calls, task) = server(replies).await;
    let mut client = Client::new(config.lark.clone().unwrap(), "test-secret".into()).unwrap();
    client.origin = origin;
    client.validate().await.unwrap();
    let client = Arc::new(client);
    let store = Store::open(config.state.path.clone()).await.unwrap();
    store
        .transact(|u| {
            for channel in ["oc_failed", "oc_room"] {
                u.keep_watermark(&Watermark {
                    workspace: "cli_app".into(),
                    channel: channel.into(),
                    mark: 1699740800.,
                    pinned: false,
                    truncated_passes: 0,
                })?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let runtime = composition::start(
        Arc::new(config),
        store.clone(),
        client.clone(),
        Arc::new(ReplayClock::new(1700000010.)),
        Arc::new(SequenceIds::default()),
        Mode::ObserveOnly,
    )
    .await
    .unwrap();
    let first = crate::lark::catchup::run(&client, &runtime, 1700000010.).await;
    assert!(first.is_err(), "partial failure must still be reported");
    let marks = store
        .transact(|u| {
            Ok((
                u.catchup_mark("cli_app", "oc_failed")?,
                u.catchup_mark("cli_app", "oc_room")?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(marks, (Some(1699740800.), Some(1700000010.)));
    let messages = store
        .transact(|u| u.thread_messages("cli_app:oc_room:om_missed", 10))
        .await
        .unwrap();
    assert_eq!(
        messages.len(),
        1,
        "healthy chat must recover its missed message"
    );
    crate::lark::catchup::run(&client, &runtime, 1700000010.)
        .await
        .unwrap();
    let mark = store
        .transact(|u| u.catchup_mark("cli_app", "oc_failed"))
        .await
        .unwrap();
    assert_eq!(mark, Some(1700000010.));
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();
    assert!(calls
        .lock()
        .unwrap()
        .iter()
        .any(|(request, _)| request.contains("container_id=oc_failed")
            && request.contains("start_time=1699740740")));
    runtime.close().await.unwrap();
}
