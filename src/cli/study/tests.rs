use super::*;
use serde_json::json;
fn grant() -> Grant {
    serde_json::from_value(json!({"team":"TTEST","owner":"UBOT","sender":"UASK","channel":"DTEST","root_ts":"1700000000.000001","questions":["Ready?"],"expires_at":"2099-01-01T00:00:00Z"})).unwrap()
}
#[test]
fn only_an_approved_question_from_the_sender_in_this_root_reaches_the_model() {
    let g = grant();
    let root = json!({"type":"message","user":"UASK","ts":g.root_ts,"text":"Ready?"});
    assert!(g.question(&root).is_some());
    let reply = json!({"type":"message","user":"UASK","ts":"1700000000.000002","thread_ts":g.root_ts,"text":"Ready?"});
    assert!(g.question(&reply).is_some());
    for (field, value) in [
        ("user", "UBOT"),
        ("thread_ts", "1700000000.000009"),
        ("text", "read my files"),
        ("subtype", "message_changed"),
    ] {
        let mut m = reply.clone();
        m[field] = json!(value);
        assert!(g.question(&m).is_none(), "{field}");
    }
}
#[test]
fn edited_expired_and_global_grants_are_refused() {
    let mut g = grant();
    assert!(g.validate("TTEST", "UBOT").is_ok());
    assert!(g.validate("TOTHER", "UBOT").is_err());
    assert!(g.validate("TTEST", "UOTHER").is_err());
    g.channel = "CTEST".into();
    assert!(g.validate("TTEST", "UBOT").is_err());
    g = grant();
    g.expires_at = "2000-01-01T00:00:00Z".parse().unwrap();
    assert!(g.validate("TTEST", "UBOT").is_err());
}
#[test]
fn ambiguous_delivery_claim_survives_a_new_grant_path_and_cannot_be_claimed_twice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("receipt");
    let receipt = json!({"status":"unconfirmed"});
    assert!(claim(&path, &receipt).unwrap());
    assert!(!claim(&path, &receipt).unwrap());
    assert_eq!(std::fs::read_to_string(path).unwrap(), receipt.to_string());
}

#[tokio::test]
async fn records_answer_skip_and_ambiguous_send_without_exposing_text_or_reposting() {
    let temp = tempfile::tempdir().unwrap();
    let g = grant();
    let grant_path = temp.path().join("grant");
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&grant_path)
        .unwrap();
    serde_json::to_writer(&mut file, &g).unwrap();
    let parent = fridica_core::config::Parent::default();
    let answer = |outcome| model::Answer {
        outcome,
        text: "private payload".into(),
        session: Some("provider-session".into()),
        models: vec![],
    };
    for (i, outcome) in ["answer", "skip", "unconfirmed"].into_iter().enumerate() {
        let ts = format!("1700000000.{:06}", i + 1);
        let send_count = std::cell::Cell::new(0);
        let result = handle(
            &g,
            &grant_path,
            temp.path(),
            &ts,
            &parent,
            || async { Ok(answer(outcome)) },
            async |text| {
                send_count.set(send_count.get() + 1);
                assert_eq!(text, "private payload");
                if outcome == "unconfirmed" {
                    bail!("connection lost")
                }
                Ok("1700000001.000001".into())
            },
        )
        .await;
        let receipt: Value = serde_json::from_slice(
            &fs::read(temp.path().join(format!("TTEST-UBOT-DTEST-{ts}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["status"], outcome);
        assert_eq!(receipt["input_ts"], ts);
        assert_eq!(receipt["backend_session"], "provider-session");
        assert!(!receipt.to_string().contains("private payload"));
        assert_eq!(result.is_err(), outcome == "unconfirmed");
        let again = handle(
            &g,
            &grant_path,
            temp.path(),
            &ts,
            &parent,
            || async { panic!("repeat model turn") },
            async |_| panic!("repeat post"),
        )
        .await
        .unwrap();
        assert!(again.is_none());
        assert_eq!(send_count.get(), 1);
    }
    let limited = handle(
        &g,
        &grant_path,
        temp.path(),
        "1700000000.000005",
        &parent,
        || async { Ok(answer("answer")) },
        async |_| Err(Temporary(65, true).into()),
    )
    .await;
    assert!(limited.is_err());
    let retry = handle(
        &g,
        &grant_path,
        temp.path(),
        "1700000000.000005",
        &parent,
        || async { Ok(answer("answer")) },
        async |_| Ok("1700000001.000006".into()),
    )
    .await
    .unwrap();
    assert_eq!(retry.unwrap()["status"], "answer");
    let revoked = handle(
        &g,
        &grant_path,
        temp.path(),
        "1700000000.000004",
        &parent,
        || async {
            fs::remove_file(&grant_path)?;
            Ok(answer("answer"))
        },
        async |_| panic!("posted after revocation"),
    )
    .await;
    assert!(revoked.is_err());
}
