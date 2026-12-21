use fridica::{
    config::{loader, Config, LoadContext},
    control::{
        api::target,
        client::{Client, Failure as ClientFailure},
        server::{Access, Capability, Failure, Options, Server},
        Backend, Request, Response, BODY_LIMIT,
    },
    core::{delivery::AdapterFuture, Authority},
};
use serde_json::json;
use std::{
    os::unix::fs::{symlink, PermissionsExt},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::Semaphore,
};
struct Fixture {
    _dir: tempfile::TempDir,
    config: Config,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("project")).unwrap();
        let mut config = loader::parse(
            &format!(
                r#"
[owner]
slack_user="UOWNER"
[slack]
workspace="TTEAM"
channels=["CROOM"]
[machines.local.workspaces]
project="{}"
[state]
path="{}"
"#,
                dir.path().join("project").display(),
                dir.path().join("db").display()
            ),
            &dir.path().join("config.toml"),
            &LoadContext {
                home: dir.path().into(),
                runtime_dir: None,
                uid: users::get_current_uid(),
                protected: vec![],
            },
        )
        .unwrap();
        config.state.control_socket = dir.path().join("private/control.sock");
        Self { _dir: dir, config }
    }
    async fn bind(&self, backend: Arc<dyn Backend>, access: Access, options: Options) -> Server {
        Server::bind(&self.config, backend, access, options)
            .await
            .unwrap()
    }
    fn client(&self, token: Option<String>) -> Client {
        Client::new(&self.config.state.control_socket, token).unwrap()
    }
    async fn raw(&self, header: &str, body: &[u8]) -> String {
        let mut stream = UnixStream::connect(&self.config.state.control_socket)
            .await
            .unwrap();
        stream.write_all(header.as_bytes()).await.unwrap();
        stream.write_all(body).await.unwrap();
        let mut data = vec![];
        tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut data))
            .await
            .unwrap()
            .unwrap();
        String::from_utf8(data).unwrap()
    }
}
#[derive(Default)]
struct Echo {
    calls: AtomicUsize,
}
impl Backend for Echo {
    fn request(&self, r: Request, a: Authority) -> AdapterFuture<'_, Response> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Response::ok(json!({"method":r.method,"target":r.target,"body":r.body,"authority":a}))
        })
    }
}
fn rejected(error: ClientFailure, status: u16) {
    assert!(
        matches!(error,ClientFailure::Rejected{status:s,..} if s==status),
        "{error:?}"
    );
}
#[tokio::test]
async fn owner_peer_capabilities_and_cli_derive_authority_without_exposing_secrets() {
    let f = Fixture::new();
    let echo = Arc::new(Echo::default());
    let server = f
        .bind(echo.clone(), Access::OwnerPeer, Options::default())
        .await;
    assert_eq!(
        std::fs::metadata(&f.config.state.control_socket)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        f.client(None)
            .request("GET", "/status", None)
            .await
            .unwrap()["authority"]["kind"],
        "owner"
    );
    let result = tokio::process::Command::new(env!("CARGO_BIN_EXE_fridica"))
        .args(["status", "--socket"])
        .arg(&f.config.state.control_socket)
        .output()
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()["target"],
        "/status"
    );
    rejected(
        f.client(Some("a".repeat(64)))
            .request("GET", "/status", None)
            .await
            .unwrap_err(),
        401,
    );
    server.close().await.unwrap();
    assert!(!f.config.state.control_socket.exists());
    let readonly = Capability::generate(Authority::DesktopReadOnly).unwrap();
    let owner = Capability::generate(Authority::Owner).unwrap();
    // Only the owner and the read-only desktop hold control capabilities.
    assert!(Capability::generate(Authority::System).is_err());
    let second = Capability::generate(Authority::Owner).unwrap();
    let tokens = [
        readonly.secret().to_string(),
        owner.secret().to_string(),
        second.secret().to_string(),
    ];
    let access = Access::capabilities(&[readonly, owner, second]).unwrap();
    let server = f.bind(echo.clone(), access, Options::default()).await;
    let token_file = f._dir.path().join("capability");
    std::fs::write(&token_file, &tokens[1]).unwrap();
    std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    for mode in [0o600, 0o644] {
        std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(mode)).unwrap();
        let result = tokio::process::Command::new(env!("CARGO_BIN_EXE_fridica"))
            .args(["status", "--socket"])
            .arg(&f.config.state.control_socket)
            .arg("--capability-file")
            .arg(&token_file)
            .output()
            .await
            .unwrap();
        assert_eq!(result.status.success(), mode == 0o600);
        assert!(!String::from_utf8_lossy(&result.stdout).contains(&tokens[1]));
        assert!(!String::from_utf8_lossy(&result.stderr).contains(&tokens[1]));
    }
    rejected(
        f.client(None)
            .request("GET", "/status", None)
            .await
            .unwrap_err(),
        401,
    );
    assert_eq!(
        f.client(Some(tokens[0].clone()))
            .request("GET", "/status", None)
            .await
            .unwrap()["authority"]["kind"],
        "desktop_read_only"
    );
    let before = echo.calls.load(Ordering::SeqCst);
    rejected(
        f.client(Some(tokens[0].clone()))
            .request("POST", "/threads/t/resume", Some(json!({"actor":"owner"})))
            .await
            .unwrap_err(),
        403,
    );
    assert_eq!(echo.calls.load(Ordering::SeqCst), before);
    assert_eq!(
        f.client(Some(tokens[2].clone()))
            .request("POST", "/threads/t/resume", Some(json!({"actor":"owner"})))
            .await
            .unwrap()["authority"]["kind"],
        "owner"
    );
    let result=f.raw(&format!("GET /status HTTP/1.1\r\nHost: fridica\r\nAuthorization: Bearer {}\r\nAuthorization: Bearer {}\r\n\r\n",tokens[1],tokens[2]),b"").await;
    assert!(result.starts_with("HTTP/1.1 401"));
    for token in tokens {
        assert!(!result.contains(&token));
    }
    server.close().await.unwrap();
}
#[tokio::test]
async fn stale_socket_recovery_refuses_unsafe_paths_and_preserves_replacements() {
    let f = Fixture::new();
    let e = Arc::new(Echo::default());
    let path = &f.config.state.control_socket;
    let parent = path.parent().unwrap();
    std::fs::create_dir(parent).unwrap();
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(path, b"do not delete").unwrap();
    assert!(matches!(
        Server::bind(&f.config, e.clone(), Access::OwnerPeer, Options::default()).await,
        Err(Failure::UnsafePath)
    ));
    assert_eq!(std::fs::read(path).unwrap(), b"do not delete");
    std::fs::remove_file(path).unwrap();
    symlink(f._dir.path().join("db"), path).unwrap();
    assert!(matches!(
        Server::bind(&f.config, e.clone(), Access::OwnerPeer, Options::default()).await,
        Err(Failure::UnsafePath)
    ));
    std::fs::remove_file(path).unwrap();
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        Server::bind(&f.config, e.clone(), Access::OwnerPeer, Options::default()).await,
        Err(Failure::UnsafePath)
    ));
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    let legacy = std::os::unix::net::UnixListener::bind(path).unwrap();
    assert!(matches!(
        Server::bind(&f.config, e.clone(), Access::OwnerPeer, Options::default()).await,
        Err(Failure::AlreadyRunning)
    ));
    assert!(path.exists());
    drop(legacy);
    let server = f
        .bind(e.clone(), Access::OwnerPeer, Options::default())
        .await;
    assert!(matches!(
        Server::bind(&f.config, e, Access::OwnerPeer, Options::default()).await,
        Err(Failure::AlreadyRunning)
    ));
    f.client(None)
        .request("GET", "/status", None)
        .await
        .unwrap();
    std::fs::remove_file(path).unwrap();
    std::fs::write(path, b"replacement").unwrap();
    server.close().await.unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"replacement");
}
struct Blocked {
    entered: Semaphore,
    release: Semaphore,
    finished: AtomicUsize,
}
impl Backend for Blocked {
    fn request(&self, _: Request, _: Authority) -> AdapterFuture<'_, Response> {
        Box::pin(async {
            self.entered.add_permits(1);
            self.release.acquire().await.unwrap().forget();
            self.finished.fetch_add(1, Ordering::SeqCst);
            Response::ok(json!({"committed":true}))
        })
    }
}
#[tokio::test]
async fn disconnected_accepted_operation_survives_and_shutdown_drains_it() {
    let f = Fixture::new();
    let b = Arc::new(Blocked {
        entered: Semaphore::new(0),
        release: Semaphore::new(0),
        finished: AtomicUsize::new(0),
    });
    let server = f
        .bind(
            b.clone(),
            Access::OwnerPeer,
            Options {
                operations: 1,
                ..Options::default()
            },
        )
        .await;
    let mut s = UnixStream::connect(&f.config.state.control_socket)
        .await
        .unwrap();
    s.write_all(b"POST /threads/t/close HTTP/1.1\r\nHost: fridica\r\nContent-Length: 2\r\n\r\n{}")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), b.entered.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    drop(s);
    rejected(
        f.client(None)
            .request("GET", "/status", None)
            .await
            .unwrap_err(),
        503,
    );
    let closing = tokio::spawn(server.close());
    tokio::task::yield_now().await;
    assert!(!closing.is_finished());
    b.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(2), closing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(b.finished.load(Ordering::SeqCst), 1);
    assert!(!f.config.state.control_socket.exists());
}
#[tokio::test]
async fn malformed_oversized_and_slow_bodies_never_reach_backend() {
    let f = Fixture::new();
    let e = Arc::new(Echo::default());
    let server = f
        .bind(
            e.clone(),
            Access::OwnerPeer,
            Options {
                body_timeout: Duration::from_millis(100),
                ..Options::default()
            },
        )
        .await;
    for (headers,body,status) in [
        ("POST /status HTTP/1.1\r\nHost: fridica\r\nContent-Length: 2\r\n\r\n".to_string(),b"[]".to_vec(),400),
        ("GET /status HTTP/1.1\r\nHost: fridica\r\nOrigin: http://localhost\r\n\r\n".into(),vec![],400),
        ("POST /status HTTP/1.1\r\nHost: fridica\r\nContent-Length: 20\r\n\r\n".into(),b"{}".to_vec(),408),
        (format!("POST /status HTTP/1.1\r\nHost: fridica\r\nContent-Length: {}\r\n\r\n",BODY_LIMIT+1),vec![b'x';BODY_LIMIT+1],413),
        ("POST /status HTTP/1.1\r\nHost: fridica\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\n".into(),b"{}".to_vec(),400),
    ]{let response=f.raw(&headers,&body).await;assert!(response.starts_with(&format!("HTTP/1.1 {status}")),"{response}");}
    assert_eq!(e.calls.load(Ordering::SeqCst), 0);
    server.close().await.unwrap();
}
#[test]
fn targets_refuse_normalization_and_query_ambiguity() {
    for bad in [
        "/threads/../status",
        "/threads/%2e%2e/status",
        "/threads/.",
        "/threads/%2fstatus",
        "/threads/x\\y",
        "//status",
        "/status#fragment",
        "/status?limit=0",
        "/status?limit=1001",
        "/status?limit=2&limit=3",
        "/status?unknown=1",
        "/status/%00",
        "/status/%ff",
        "/status/%",
    ] {
        assert!(target(bad).is_none(), "{bad}");
    }
    assert_eq!(
        target("/threads/TTEAM%3ACROOM%3A100.1?limit=2").unwrap().0[1],
        "TTEAM:CROOM:100.1"
    );
}

#[test]
fn frozen_python_control_views_preserve_legacy_fields_and_attention_selection() {
    use fridica::{control::views, store::schema};
    use serde_json::Value;
    fn legacy(actual: &Value, expected: &Value, path: &str) {
        match expected {
            Value::Object(fields) => {
                assert!(actual.is_object(), "{path}: {actual}");
                for (k, v) in fields {
                    assert!(actual.get(k).is_some(), "{path}/{k} missing");
                    legacy(&actual[k], v, &format!("{path}/{k}"));
                }
            }
            Value::Array(items) => {
                let a = actual
                    .as_array()
                    .unwrap_or_else(|| panic!("{path}: {actual}"));
                assert_eq!(a.len(), items.len(), "{path}");
                for (i, (a, e)) in a.iter().zip(items).enumerate() {
                    legacy(a, e, &format!("{path}/{i}"));
                }
            }
            _ => assert_eq!(actual, expected, "{path}"),
        }
    }
    let corpus: Value = serde_json::from_str(include_str!("corpus/control.json")).unwrap();
    let mut db = rusqlite::Connection::open_in_memory().unwrap();
    schema::migrate(&mut db).unwrap();
    for seed in corpus["seed"].as_array().unwrap() {
        let params = seed[1].as_array().unwrap().iter().map(|v| match v {
            Value::Null => rusqlite::types::Value::Null,
            Value::String(s) => s.clone().into(),
            Value::Number(n) if n.is_i64() => n.as_i64().unwrap().into(),
            Value::Number(n) => n.as_f64().unwrap().into(),
            _ => panic!("invalid fixture parameter"),
        });
        db.execute(
            seed[0].as_str().unwrap(),
            rusqlite::params_from_iter(params),
        )
        .unwrap();
    }
    fridica::slack::names::record_user(&mut fridica::store::Sqlite(&db), "UASKER", "Alice")
        .unwrap();
    let f = Fixture::new();
    let processes = std::collections::BTreeMap::from([("worker-1".into(), "busy".into())]);
    for case in corpus["cases"].as_array().unwrap() {
        let path = case["target"].as_str().unwrap();
        let (parts, query) = target(path).unwrap();
        let actual = views::get(
            &mut fridica::store::Sqlite(&db),
            &f.config,
            &parts,
            &query,
            &processes,
            false,
        )
        .unwrap()
        .unwrap();
        legacy(&actual, &case["expected"], path);
        if let Some(messages) = actual["messages"].as_array() {
            for message in messages {
                let expected = if message["sender"] == "UASKER" {
                    json!("Alice")
                } else {
                    Value::Null
                };
                assert_eq!(message["sender_name"], expected);
            }
        }
    }
    db.execute("UPDATE jobs SET status='done' WHERE id='job-2'", [])
        .unwrap();
    let (parts, query) = target("/jobs?status=all&limit=4").unwrap();
    let recent = views::get(
        &mut fridica::store::Sqlite(&db),
        &f.config,
        &parts,
        &query,
        &processes,
        false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(recent.as_array().unwrap().len(), 4);
    assert_eq!(recent[3]["id"], "job-2");
}

#[tokio::test]
async fn shutdown_deadline_reports_incomplete_work_and_removes_socket() {
    let f = Fixture::new();
    let b = Arc::new(Blocked {
        entered: Semaphore::new(0),
        release: Semaphore::new(0),
        finished: AtomicUsize::new(0),
    });
    let server = f
        .bind(
            b.clone(),
            Access::OwnerPeer,
            Options {
                shutdown_timeout: Duration::from_millis(30),
                ..Options::default()
            },
        )
        .await;
    let mut stream = UnixStream::connect(&f.config.state.control_socket)
        .await
        .unwrap();
    stream
        .write_all(
            b"POST /threads/t/close HTTP/1.1\r\nHost: fridica\r\nContent-Length: 2\r\n\r\n{}",
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), b.entered.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), server.close())
            .await
            .unwrap(),
        Err(Failure::Task)
    );
    assert_eq!(b.finished.load(Ordering::SeqCst), 0);
    assert!(!f.config.state.control_socket.exists());
}

#[tokio::test]
async fn obligations_cli_sends_bounded_explicit_backfill_or_owner_close_requests() {
    let f = Fixture::new();
    let echo = Arc::new(Echo::default());
    let server = f
        .bind(echo.clone(), Access::OwnerPeer, Options::default())
        .await;
    for (args, target, body) in [
        (vec!["obligations"], "/obligations", json!({})),
        (
            vec![
                "obligations",
                "--backfill",
                "--since",
                "100",
                "--until",
                "200",
            ],
            "/obligations/backfill",
            json!({"since":100.,"until":200.,"apply":false,"client_id":""}),
        ),
        (
            vec![
                "obligations",
                "--backfill",
                "--since",
                "100",
                "--until",
                "200",
                "--apply",
                "--client-id",
                "backfill-1234",
            ],
            "/obligations/backfill",
            json!({"since":100.,"until":200.,"apply":true,"client_id":"backfill-1234"}),
        ),
        (
            vec![
                "obligations",
                "--close",
                "o1",
                "--reason",
                "Already handled",
            ],
            "/obligations/o1/close",
            json!({"reason":"Already handled"}),
        ),
    ] {
        let mut argv = vec![env!("CARGO_BIN_EXE_fridica").to_string()];
        argv.extend(args.into_iter().map(str::to_owned));
        argv.extend([
            "--socket".into(),
            f.config.state.control_socket.to_str().unwrap().into(),
        ]);
        let result = fridica::exec::process::run_once(
            fridica::exec::process::Launch {
                argv,
                cwd: None,
                env: std::collections::BTreeMap::new(),
            },
            vec![],
            Duration::from_secs(5),
            4096,
        )
        .await
        .unwrap();
        assert_eq!(
            result.returncode,
            0,
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let output: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(output["target"], target);
        assert_eq!(output["body"], body);
    }
    let before = echo.calls.load(Ordering::SeqCst);
    for args in [
        vec!["obligations", "--apply"],
        vec!["obligations", "--backfill"],
        vec![
            "obligations",
            "--backfill",
            "--since",
            "NaN",
            "--until",
            "200",
        ],
        vec!["obligations", "--close", "o1"],
    ] {
        let mut argv = vec![env!("CARGO_BIN_EXE_fridica").to_string()];
        argv.extend(args.into_iter().map(str::to_owned));
        argv.extend([
            "--socket".into(),
            f.config.state.control_socket.to_str().unwrap().into(),
        ]);
        let result = fridica::exec::process::run_once(
            fridica::exec::process::Launch {
                argv,
                cwd: None,
                env: std::collections::BTreeMap::new(),
            },
            vec![],
            Duration::from_secs(5),
            4096,
        )
        .await
        .unwrap();
        assert_ne!(result.returncode, 0);
    }
    assert_eq!(echo.calls.load(Ordering::SeqCst), before);
    server.close().await.unwrap();
}

async fn bounded_cli(args: Vec<String>) -> fridica::exec::process::Completed {
    let mut argv = vec![env!("CARGO_BIN_EXE_fridica").into()];
    argv.extend(args);
    fridica::exec::process::run_once(
        fridica::exec::process::Launch {
            argv,
            cwd: None,
            env: std::collections::BTreeMap::new(),
        },
        vec![],
        Duration::from_secs(5),
        32 * 1024,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn frozen_cli_commands_preserve_requests_and_authenticated_identity() {
    let f = Fixture::new();
    let echo = Arc::new(Echo::default());
    let server = f
        .bind(echo.clone(), Access::OwnerPeer, Options::default())
        .await;
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("corpus/control_cli.json")).unwrap();
    for command in corpus["commands"].as_array().unwrap() {
        let name = command.as_str().unwrap();
        let help = bounded_cli(vec![name.into(), "--help".into()]).await;
        // Every frozen command exists now, `dashboard` included.
        assert_eq!(help.returncode, 0, "{name}");
    }
    for case in corpus["cases"].as_array().unwrap() {
        let mut args: Vec<String> = case["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().into())
            .collect();
        args.extend([
            "--socket".into(),
            f.config.state.control_socket.to_str().unwrap().into(),
        ]);
        let output = bounded_cli(args).await;
        assert_eq!(
            output.returncode,
            case["exit"].as_i64().unwrap() as i32,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let actual: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let mut expected = case["request"].clone();
        // The body cannot confer authority. Authentication replaces Python's actor hint.
        expected["body"].as_object_mut().unwrap().remove("actor");
        for key in ["method", "target", "body"] {
            assert_eq!(actual[key], expected[key], "{}: {key}", case["args"]);
        }
        assert_eq!(actual["authority"]["kind"], "owner");
    }
    assert_eq!(echo.calls.load(Ordering::SeqCst), 21);
    assert!(!f.config.state.path.exists());
    server.close().await.unwrap();
}

#[tokio::test]
async fn acknowledging_outbox_progress_never_falls_back_to_retry() {
    let f = Fixture::new();
    let echo = Arc::new(Echo::default());
    let server = f
        .bind(echo.clone(), Access::OwnerPeer, Options::default())
        .await;
    let run = |values: &[&str]| {
        let mut args = vec!["outbox".into()];
        args.extend(values.iter().map(|v| v.to_string()));
        args.extend([
            "--socket".into(),
            f.config.state.control_socket.to_str().unwrap().into(),
        ]);
        bounded_cli(args)
    };
    let flags = [
        "--acknowledge",
        "7",
        "--attempt",
        "2",
        "--reason",
        "Report posted",
    ];
    let output = run(&flags).await;
    assert_eq!(
        output.returncode,
        0,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let request: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(request["method"], "POST");
    assert_eq!(request["target"], "/outbox/7/acknowledge");
    assert_eq!(
        request["body"],
        json!({"attempt":2,"reason":"Report posted"})
    );
    for invalid in [
        &flags[..4],
        &flags[2..],
        &[
            "7",
            "--acknowledge",
            "7",
            "--attempt",
            "2",
            "--reason",
            "Report posted",
        ],
    ] {
        assert_ne!(run(invalid).await.returncode, 0);
    }
    assert_eq!(echo.calls.load(Ordering::SeqCst), 1);
    server.close().await.unwrap();
}

#[tokio::test]
async fn the_driver_command_sets_who_drives_a_thread() {
    let f = Fixture::new();
    let echo = Arc::new(Echo::default());
    let server = f
        .bind(echo.clone(), Access::OwnerPeer, Options::default())
        .await;
    let socket = f.config.state.control_socket.to_str().unwrap().to_owned();
    let run = |values: &[&str]| {
        let mut args: Vec<String> = values.iter().map(|v| (*v).into()).collect();
        args.extend(["--socket".into(), socket.clone()]);
        bounded_cli(args)
    };
    for driver in ["external", "parent"] {
        let out = run(&["threads", "TTEAM:CROOM:100.1", "driver", driver]).await;
        assert_eq!(
            out.returncode,
            0,
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let request: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            (&request["method"], &request["target"], &request["body"]),
            (
                &json!("POST"),
                &json!("/threads/TTEAM:CROOM:100.1/driver"),
                &json!({"driver":driver})
            )
        );
        assert_eq!(request["authority"]["kind"], "owner");
    }
    // A driver needs its value, only `driver` takes one, and only these two.
    for invalid in [
        vec!["threads", "t", "driver"],
        vec!["threads", "t", "pause", "external"],
        vec!["threads", "t", "driver", "robot"],
    ] {
        let out = run(&invalid).await;
        assert_ne!(out.returncode, 0, "{invalid:?}");
        assert!(out.stdout.is_empty());
    }
    assert_eq!(echo.calls.load(Ordering::SeqCst), 2);
    server.close().await.unwrap();
}

struct Reject;
impl Backend for Reject {
    fn request(&self, _: Request, _: Authority) -> AdapterFuture<'_, Response> {
        Box::pin(async { Response::error(409, "operation_conflict") })
    }
}

#[tokio::test]
async fn cli_exit_codes_distinguish_input_unavailable_and_rejected_controls() {
    let f = Fixture::new();
    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("corpus/control_cli.json")).unwrap();
    let code = |kind| {
        corpus["errors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["kind"] == kind)
            .unwrap()["exit"]
            .as_i64()
            .unwrap() as i32
    };
    let args = |values: &[&str]| {
        let mut args: Vec<String> = values.iter().map(|v| (*v).into()).collect();
        args.extend([
            "--socket".into(),
            f.config.state.control_socket.to_str().unwrap().into(),
        ]);
        args
    };
    let missing = bounded_cli(args(&["status"])).await;
    assert_eq!(missing.returncode, code("DaemonUnavailable"));
    assert!(missing.stdout.is_empty());
    let server = f
        .bind(Arc::new(Reject), Access::OwnerPeer, Options::default())
        .await;
    let rejected = bounded_cli(args(&["approvals", "approval-1", "once"])).await;
    assert_eq!(rejected.returncode, code("ControlError"));
    assert!(rejected.stdout.is_empty());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("operation_conflict"));
    for invalid in [
        vec!["threads", "../other", "resume"],
        vec!["outbox", "0"],
        vec!["threads", "t", "unknown"],
    ] {
        let result = bounded_cli(args(&invalid)).await;
        assert_eq!(result.returncode, code("ValueError"));
        assert!(result.stdout.is_empty());
    }
    let bad = f._dir.path().join("bad.toml");
    std::fs::write(&bad, "[owner]\n").unwrap();
    for command in ["status", "start"] {
        let mut argv = vec![
            command.into(),
            "--config".into(),
            bad.to_str().unwrap().into(),
        ];
        if command == "start" {
            argv.push("--observe-only".into());
        }
        assert_eq!(bounded_cli(argv).await.returncode, code("ValueError"));
    }
    assert!(!f.config.state.path.exists());
    server.close().await.unwrap();
}

#[tokio::test]
async fn cli_lost_or_invalid_responses_never_retry_or_print_private_content() {
    for malformed in [false, true] {
        let f = Fixture::new();
        std::fs::create_dir_all(f.config.state.control_socket.parent().unwrap()).unwrap();
        let listener = tokio::net::UnixListener::bind(&f.config.state.control_socket).unwrap();
        std::fs::set_permissions(
            &f.config.state.control_socket,
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 8192];
            assert!(stream.read(&mut request).await.unwrap() > 0);
            if malformed {
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: close\r\n\r\nprivate-secret").await.unwrap();
            }
            drop(stream);
            assert!(
                tokio::time::timeout(Duration::from_millis(200), listener.accept())
                    .await
                    .is_err(),
                "client retried an uncertain mutation"
            );
        });
        let out = bounded_cli(vec![
            "threads".into(),
            "thread".into(),
            "resume".into(),
            "--socket".into(),
            f.config.state.control_socket.to_str().unwrap().into(),
        ])
        .await;
        assert_eq!(out.returncode, 3);
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("private-secret"));
        server.await.unwrap();
    }
}

#[tokio::test]
async fn bind_waits_out_transiently_duplicated_lock_and_listener_descriptors() {
    use std::os::unix::fs::OpenOptionsExt;
    let f = Fixture::new();
    let e = Arc::new(Echo::default());
    let path = f.config.state.control_socket.clone();
    let parent = path.parent().unwrap();
    std::fs::create_dir(parent).unwrap();
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    // What a child forked mid-spawn holds until exec: the lock and a listener.
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path.with_extension("sock.lock"))
        .unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(lock);
        drop(listener);
    });
    let started = std::time::Instant::now();
    let server = f.bind(e, Access::OwnerPeer, Options::default()).await;
    assert!(started.elapsed() >= Duration::from_millis(250));
    release.join().unwrap();
    f.client(None)
        .request("GET", "/status", None)
        .await
        .unwrap();
    server.close().await.unwrap();
    assert!(!path.exists());
}

#[tokio::test]
async fn events_cli_reads_the_feed_from_a_cursor_or_asks_where_it_ends() {
    let f = Fixture::new();
    let server = f
        .bind(
            Arc::new(Echo::default()),
            Access::OwnerPeer,
            Options::default(),
        )
        .await;
    let socket = f.config.state.control_socket.to_str().unwrap().to_string();
    for (args, target) in [
        (vec!["events", "--since", "0"], "/events?after=0&limit=1000"),
        (
            vec!["events", "--since", "41", "--limit", "5"],
            "/events?after=41&limit=5",
        ),
        (vec!["events"], "/events"),
    ] {
        let mut args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        args.extend(["--socket".into(), socket.clone()]);
        let output = bounded_cli(args).await;
        assert_eq!(
            output.returncode,
            0,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // The echo is not a feed answer, so it is shown whole.
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            (result["method"].as_str(), result["target"].as_str()),
            (Some("GET"), Some(target))
        );
    }
    assert_ne!(
        bounded_cli(vec![
            "events".into(),
            "--limit".into(),
            "5000".into(),
            "--socket".into(),
            socket.clone()
        ])
        .await
        .returncode,
        0
    );
    server.close().await.unwrap();
}

#[tokio::test]
async fn instruct_cli_takes_a_channel_and_text_and_always_shows_the_retry_key() {
    let f = Fixture::new();
    let server = f
        .bind(
            Arc::new(Echo::default()),
            Access::OwnerPeer,
            Options::default(),
        )
        .await;
    let socket = f.config.state.control_socket.to_str().unwrap().to_string();
    let run = |args: &[&str]| {
        let mut args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        args.extend(["--socket".into(), socket.clone()]);
        bounded_cli(args)
    };
    for (args, target, generated) in [
        (
            vec!["instruct", "ai-human-plume", "Approve the clone"],
            "/channels/ai-human-plume/instruct",
            true,
        ),
        (
            vec![
                "instruct",
                "#ai-human-plume",
                "Approve the clone",
                "--client-id",
                "retry-12345",
            ],
            "/channels/ai-human-plume/instruct",
            false,
        ),
        (
            vec!["instruct", "TTEAM:CROOM:100.1", "Approve the clone"],
            "/threads/TTEAM:CROOM:100.1/instruct",
            true,
        ),
        (
            vec!["instruct", "#ai-human-plume:100.1", "Approve the clone"],
            "/threads/ai-human-plume:100.1/instruct",
            true,
        ),
    ] {
        let output = run(&args).await;
        assert_eq!(
            output.returncode,
            0,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            (result["method"].as_str(), result["target"].as_str()),
            (Some("POST"), Some(target))
        );
        assert_eq!(result["body"]["text"], "Approve the clone");
        let id = result["body"]["client_id"].as_str().unwrap();
        assert_eq!(result["client_id"], id, "the key used is printed");
        if generated {
            assert!(
                id.starts_with("cli-") && (8..=80).contains(&id.len()),
                "{id}"
            );
        } else {
            assert_eq!(id, "retry-12345");
        }
    }
    assert_ne!(run(&["instruct", "bad/channel", "x"]).await.returncode, 0);
    server.close().await.unwrap();
    // With the daemon gone the response is uncertain: the error names the key to reuse.
    let output = run(&["instruct", "ai-human-plume", "Approve the clone"]).await;
    assert_eq!(output.returncode, 3);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("retry with --client-id cli-"), "{error}");
}

/// Drive real stdio messages with a real socket server but no Slack or model calls.
async fn mcp_session(
    f: &Fixture,
    options: &[&str],
    requests: Vec<serde_json::Value>,
) -> Vec<serde_json::Value> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_fridica"))
        .args(["mcp", "--socket"])
        .arg(&f.config.state.control_socket)
        .args(options)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}});
    let ready = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
    let mut out = Vec::new();
    for msg in [init, ready, list].into_iter().chain(requests) {
        input
            .write_all(format!("{msg}\n").as_bytes())
            .await
            .unwrap();
        if msg.get("id").is_some() {
            let line = tokio::time::timeout(Duration::from_secs(10), output.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let response: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(response["id"], msg["id"], "{line}");
            out.push(response);
        }
    }
    drop(input);
    assert!(tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
    out
}

fn mcp_call(id: u64, name: &str, args: serde_json::Value) -> serde_json::Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":format!("fridica_{name}"),"arguments":args}})
}

#[tokio::test]
async fn mcp_discovers_controls_by_default_and_checks_the_same_catalog_on_dispatch() {
    let f = Fixture::new();
    let echo = Arc::new(Echo::default());
    let server = f
        .bind(echo.clone(), Access::OwnerPeer, Options::default())
        .await;
    let pause = mcp_call(
        3,
        "pause_thread",
        json!({"thread":"#science:123.4","reason":"review"}),
    );
    let replies = mcp_session(
        &f,
        &[],
        vec![
            pause.clone(),
            mcp_call(4, "jobs", json!({"status":"all","limit":3})),
            mcp_call(5, "update_limits", json!({"max_jobs":2})),
            mcp_call(6, "thread", json!({"thread":"../status"})),
            mcp_call(
                7,
                "instruct_thread",
                json!({"thread":"abc","text":"go","client_id":"test-1234","actor":"owner"}),
            ),
            mcp_call(8, "search_archive", json!({"query":"a&limit=10 #1"})),
            mcp_call(9, "status", json!({"socket":"elsewhere"})),
            mcp_call(10, "decide_approval", json!({"decision":"always","id":"a"})),
        ],
    )
    .await;
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 41);
    assert_eq!(
        tools
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        41
    );
    let sent = &replies[2]["result"]["structuredContent"];
    assert_eq!(sent["target"], "/threads/science:123.4/pause");
    assert_eq!(sent["method"], "POST");
    assert_eq!(sent["body"], json!({"reason":"review"}));
    assert_eq!(sent["authority"]["kind"], "owner");
    let jobs = target(
        replies[3]["result"]["structuredContent"]["target"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(jobs.1["limit"], "3");
    assert_eq!(jobs.1["status"], "all");
    assert_eq!(replies[4]["result"]["structuredContent"]["method"], "PATCH");
    for i in [5, 6, 8, 9] {
        assert_eq!(replies[i]["error"]["code"], -32602, "{}", replies[i]);
    }
    let archive = target(
        replies[7]["result"]["structuredContent"]["target"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(archive.1["query"], "a&limit=10 #1");
    assert_eq!(archive.1.len(), 1);
    let readonly = mcp_session(
        &f,
        &["--read-only"],
        vec![pause, mcp_call(4, "status", json!({}))],
    )
    .await;
    let tools = readonly[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 16);
    assert!(tools
        .iter()
        .all(|t| t["annotations"]["readOnlyHint"] == true));
    assert_eq!(readonly[2]["error"]["code"], -32602);
    assert_eq!(
        readonly[3]["result"]["structuredContent"]["target"],
        "/status"
    );
    assert_eq!(echo.calls.load(Ordering::SeqCst), 5);
    server.close().await.unwrap();
}

#[tokio::test]
async fn mcp_cannot_elevate_a_daemon_read_only_capability() {
    let f = Fixture::new();
    let echo = Arc::new(Echo::default());
    let capability = Capability::generate(Authority::DesktopReadOnly).unwrap();
    let file = f._dir.path().join("reader");
    std::fs::write(&file, capability.secret()).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let access = Access::capabilities(std::slice::from_ref(&capability)).unwrap();
    let server = f.bind(echo.clone(), access, Options::default()).await;
    let replies = mcp_session(
        &f,
        &["--capability-file", file.to_str().unwrap()],
        vec![
            mcp_call(3, "status", json!({})),
            mcp_call(4, "stop_worker", json!({"worker":"worker-1"})),
        ],
    )
    .await;
    assert_eq!(
        replies[2]["result"]["structuredContent"]["target"],
        "/status"
    );
    assert_eq!(replies[3]["result"]["isError"], true);
    assert_eq!(replies[3]["result"]["structuredContent"]["status"], 403);
    assert!(!json!(replies).to_string().contains(capability.secret()));
    assert_eq!(echo.calls.load(Ordering::SeqCst), 1);
    server.close().await.unwrap();
}
