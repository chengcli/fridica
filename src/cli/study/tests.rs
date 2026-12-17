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

fn write_grant(dir: &Path, g: &Grant) -> PathBuf {
    let path = dir.join("grant");
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    serde_json::to_writer(&mut file, g).unwrap();
    path
}
fn answer(outcome: &'static str, reason: Option<&'static str>) -> model::Answer {
    model::Answer {
        outcome,
        reason,
        text: if reason.is_some() {
            ""
        } else {
            "private payload"
        }
        .into(),
        session: Some("provider-session".into()),
        models: vec![],
    }
}
fn receipt(dir: &Path, ts: &str) -> Value {
    serde_json::from_slice(&fs::read(dir.join(format!("TTEST-UBOT-DTEST-{ts}.json"))).unwrap())
        .unwrap()
}

#[test]
fn skips_invalid_answers_and_refused_text_are_blocked() {
    let deny = crate::core::egress::DenyList::parse("Alice Example\n").unwrap();
    let claude = |output: Value| {
        let envelope = json!({"is_error":false,"session_id":"s-1","structured_output":output});
        model::interpret("claude", envelope.to_string().as_bytes(), &deny)
    };
    let ok = claude(json!({"outcome":"answer","text":" Usually early. "}));
    assert_eq!(
        (ok.outcome, ok.reason, ok.text.as_str()),
        ("answer", None, "Usually early.")
    );
    for (output, reason) in [
        (json!({"outcome":"skip","text":"no"}), "skip"),
        (json!({"outcome":"answer","text":"  "}), "invalid"),
        (
            json!({"outcome":"answer","text":"x".repeat(2001)}),
            "invalid",
        ),
        (json!({"outcome":"maybe","text":"hi"}), "invalid"),
        (
            json!({"outcome":"answer","text":"Ask Alice Example."}),
            "refused",
        ),
    ] {
        let blocked = claude(output);
        assert_eq!((blocked.outcome, blocked.reason), ("blocked", Some(reason)));
        assert!(blocked.text.is_empty());
        assert_eq!(blocked.session.as_deref(), Some("s-1"));
    }
    let garbage = model::interpret("claude", b"not json", &deny);
    assert_eq!(garbage.reason, Some("invalid"));
    let unfinished = model::interpret(
        "codex",
        b"{\"type\":\"thread.started\",\"thread_id\":\"t-1\"}\n",
        &deny,
    );
    assert_eq!(
        (unfinished.reason, unfinished.session.as_deref()),
        (Some("invalid"), Some("t-1"))
    );
}

#[tokio::test]
async fn records_answer_blocked_and_ambiguous_send_without_exposing_text_or_reposting() {
    let temp = tempfile::tempdir().unwrap();
    let g = grant();
    let grant_path = write_grant(temp.path(), &g);
    let parent = fridica_core::config::Parent::default();
    for (i, (outcome, reason)) in [
        ("answer", None),
        ("blocked", Some("skip")),
        ("unconfirmed", None),
    ]
    .into_iter()
    .enumerate()
    {
        let ts = format!("1700000000.{:06}", i + 1);
        let send_count = std::cell::Cell::new(0);
        let result = handle(
            &g,
            &grant_path,
            temp.path(),
            &ts,
            &parent,
            || async {
                Ok(answer(
                    if reason.is_some() {
                        "blocked"
                    } else {
                        "answer"
                    },
                    reason,
                ))
            },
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
        let receipt = receipt(temp.path(), &ts);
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
        assert_eq!(send_count.get(), usize::from(outcome != "blocked"));
        if outcome == "blocked" {
            assert_eq!(receipt["reason"], "skip");
            assert!(receipt.get("reply_ts").is_none());
        }
    }
    let limited = handle(
        &g,
        &grant_path,
        temp.path(),
        "1700000000.000005",
        &parent,
        || async { Ok(answer("answer", None)) },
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
        || async { Ok(answer("answer", None)) },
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
            Ok(answer("blocked", Some("skip")))
        },
        async |_| panic!("posted after revocation"),
    )
    .await;
    assert!(revoked.is_err());
    assert!(!temp
        .path()
        .join("TTEST-UBOT-DTEST-1700000000.000004.json")
        .exists());
}

/// Records each Web API call and answers like Slack for the granted thread.
#[derive(Default)]
struct FakeSlack(std::cell::RefCell<Vec<(String, bool, Value)>>);
impl slack::Transport for FakeSlack {
    async fn call(&self, method: &str, get: bool, params: Value) -> Result<Value> {
        self.0
            .borrow_mut()
            .push((method.into(), get, params.clone()));
        Ok(match method {
            "conversations.replies" => {
                let root = "1700000000.000001";
                let ask = |ts: &str, text: &str| json!({"type":"message","user":"UASK","ts":ts,"thread_ts":root,"text":text});
                json!({"ok":true,"has_more":false,"messages":[
                    {"type":"message","user":"UASK","ts":root,"text":"Ready?"},
                    ask("1700000000.000002", "Skip me?"),
                    ask("1700000000.000003", "Refuse me?"),
                    ask("1700000000.000004", "Garbled?"),
                    {"type":"message","user":"UOTHER","ts":"1700000000.000005","thread_ts":root,"text":"Ready?"},
                ]})
            }
            "chat.postMessage" => {
                json!({"ok":true,"ts":"1700000001.000001","channel":params["channel"],
                "message":{"thread_ts":params["thread_ts"],"user":"UBOT"}})
            }
            _ => panic!("unexpected Slack method {method}"),
        })
    }
}

#[tokio::test]
async fn the_watcher_reads_only_its_thread_attributes_replies_and_sends_nothing_when_blocked() {
    let temp = tempfile::tempdir().unwrap();
    let mut g = grant();
    g.questions = ["Ready?", "Skip me?", "Refuse me?", "Garbled?"]
        .map(String::from)
        .into();
    let grant_path = write_grant(temp.path(), &g);
    let parent = fridica_core::config::Parent::default();
    let api = slack::Slack(FakeSlack::default());
    let asked = std::cell::RefCell::new(vec![]);
    let model = async |question: &str| {
        asked.borrow_mut().push(question.to_owned());
        Ok(match question {
            "Ready?" => answer("answer", None),
            "Skip me?" => answer("blocked", Some("skip")),
            "Refuse me?" => answer("blocked", Some("refused")),
            _ => answer("blocked", Some("invalid")),
        })
    };
    // A second pass is what the running watcher does next; it repeats nothing.
    for _ in 0..2 {
        poll(&parent, &g, &grant_path, temp.path(), &api, &model)
            .await
            .unwrap();
    }
    assert_eq!(
        *asked.borrow(),
        ["Ready?", "Skip me?", "Refuse me?", "Garbled?"]
    );
    let calls = api.0 .0.borrow();
    let (reads, posts): (Vec<_>, Vec<_>) = calls
        .iter()
        .partition(|(m, ..)| m == "conversations.replies");
    assert_eq!(reads.len(), 2);
    for (_, get, params) in &reads {
        assert!(get);
        assert_eq!(
            (params["channel"].as_str(), params["ts"].as_str()),
            (Some("DTEST"), Some("1700000000.000001"))
        );
    }
    assert_eq!(posts.len(), 1, "{posts:?}");
    let (method, get, body) = posts[0];
    assert_eq!((method.as_str(), *get), ("chat.postMessage", false));
    assert_eq!(
        (body["channel"].as_str(), body["thread_ts"].as_str()),
        (Some("DTEST"), Some("1700000000.000001"))
    );
    assert_eq!(
        body["text"],
        format!("{}\nprivate payload", slack::ATTRIBUTION)
    );
    assert_eq!(
        receipt(temp.path(), "1700000000.000001")["status"],
        "answer"
    );
    for (ts, reason) in [
        ("000002", "skip"),
        ("000003", "refused"),
        ("000004", "invalid"),
    ] {
        let receipt = receipt(temp.path(), &format!("1700000000.{ts}"));
        assert_eq!(
            (receipt["status"].as_str(), receipt["reason"].as_str()),
            (Some("blocked"), Some(reason))
        );
    }
    assert!(!temp
        .path()
        .join("TTEST-UBOT-DTEST-1700000000.000005.json")
        .exists());
}

#[test]
fn lark_study_grant_is_scoped_to_one_human_sender_and_native_thread() {
    let mut g = grant();
    g.team = "cli_app".into();
    g.owner = "ou_admin".into();
    g.sender = "ou_sender".into();
    g.channel = "oc_private".into();
    g.root_ts = "om_root".into();
    assert!(g.validate("cli_app", "ou_admin").is_ok());
    assert!(g.validate("cli_other", "ou_admin").is_err());
    let m = json!({"type":"message","user":"ou_sender","ts":"om_question","thread_ts":"om_root","text":"Ready?"});
    assert!(g.question(&m).is_some());
    let mut changed = m.clone();
    changed["edited"] = json!(true);
    assert!(g.question(&changed).is_none());
    g.sender = "ou_admin".into();
    assert!(g.validate("cli_app", "ou_admin").is_err());
}
