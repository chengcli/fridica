use super::*;
fn chunk(index: usize, bytes: &[u8]) -> Frame {
    Frame {
        method: 1,
        headers: vec![
            Header {
                key: "sum".into(),
                value: "2".into(),
            },
            Header {
                key: "seq".into(),
                value: index.to_string(),
            },
            Header {
                key: "message_id".into(),
                value: "m".into(),
            },
        ],
        payload: Some(bytes.into()),
        ..Default::default()
    }
}
#[test]
fn reassembles_out_of_order_duplicates_and_rejects_conflicts() {
    let mut parts = Fragments::default();
    assert_eq!(parts.payload(&chunk(1, b"world")).unwrap(), None);
    assert_eq!(parts.payload(&chunk(1, b"world")).unwrap(), None);
    assert_eq!(
        parts.payload(&chunk(0, b"hello ")).unwrap(),
        Some(b"hello world".to_vec())
    );
    parts.payload(&chunk(0, b"hello")).unwrap();
    assert!(parts.payload(&chunk(0, b"changed")).is_err());
    assert!(parts.payload(&chunk(2, b"bad")).is_err());
}
#[test]
fn ping_wire_fields_match_pbbp2_required_zero_fields() {
    let encoded = Frame::ping(7).encode_to_vec();
    assert_eq!(
        encoded,
        vec![
            8, 0, 16, 0, 24, 7, 32, 0, 42, 12, 10, 4, b't', b'y', b'p', b'e', 18, 4, b'p', b'i',
            b'n', b'g'
        ]
    );
}
#[tokio::test]
async fn websocket_ack_follows_durable_intake_and_duplicate_is_not_a_second_job() {
    use crate::{
        config::{loader, LoadContext},
        core::time::{ReplayClock, SequenceIds},
        daemon::composition::{self, Mode},
        store::Store,
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("project")).unwrap();
    let source = format!(
        r#"[owner]
[lark]
app_id="cli_app"
bot_open_id="ou_bot"
chats=["oc_room"]
[github]
enabled=false
[machines.local.workspaces]
project="{}"
[state]
path="{}"
"#,
        dir.path().join("project").display(),
        dir.path().join("db").display()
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
    let settings = config.lark.clone().unwrap();
    let client = Arc::new(Client::new(settings.clone(), "unused-test-secret".into()).unwrap());
    let store = Store::open(config.state.path.clone()).await.unwrap();
    let runtime = Arc::new(
        composition::start(
            Arc::new(config),
            store.clone(),
            client,
            Arc::new(ReplayClock::new(1700000010.)),
            Arc::new(SequenceIds::default()),
            Mode::ObserveOnly,
        )
        .await
        .unwrap(),
    );
    let (a, b) = tokio::io::duplex(65536);
    let client = tokio_tungstenite::WebSocketStream::from_raw_socket(
        a,
        tokio_tungstenite::tungstenite::protocol::Role::Client,
        None,
    )
    .await;
    let mut server = tokio_tungstenite::WebSocketStream::from_raw_socket(
        b,
        tokio_tungstenite::tungstenite::protocol::Role::Server,
        None,
    )
    .await;
    let frame = Frame {method:1,headers:vec![Header{key:"type".into(),value:"event".into()}],payload:Some(json!({
            "header":{"app_id":"cli_app","event_type":"im.message.receive_v1"},"event":{
                "sender":{"sender_type":"user","sender_id":{"open_id":"ou_human"}},
                "message":{"message_id":"om_root","chat_id":"oc_room","chat_type":"group","message_type":"text",
                    "create_time":"1700000000000","content":"{\"text\":\"<@ou_bot> test\"}"}}}).to_string().into_bytes()),..Default::default()};
    let peer = async {
        for _ in 0..2 {
            server
                .send(WsMessage::Binary(frame.encode_to_vec().into()))
                .await
                .unwrap();
            loop {
                let WsMessage::Binary(bytes) = server.next().await.unwrap().unwrap() else {
                    continue;
                };
                let ack = Frame::decode(bytes).unwrap();
                if ack.method == 0 {
                    continue;
                }
                assert_eq!(
                    serde_json::from_slice::<Value>(&ack.payload.unwrap()).unwrap()["code"],
                    200
                );
                let count: i64 = store
                    .call(|c| Ok(c.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))?))
                    .await
                    .unwrap();
                assert_eq!(
                    count, 1,
                    "ack was sent before durable intake, or duplicate was stored"
                );
                break;
            }
        }
        server.close(None).await.unwrap();
    };
    let receiving = consume(client, 7, Duration::from_secs(120), &settings, &runtime);
    let ((), result) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(peer, receiving)
    })
    .await
    .unwrap();
    assert!(result.is_err());
    runtime.pass().await.unwrap();
    let jobs: i64 = store
        .call(|c| Ok(c.query_row("SELECT count(*) FROM jobs", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(jobs, 0, "observe-only must not delegate");
    runtime.close().await.unwrap();
}
