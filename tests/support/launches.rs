use super::*;
use std::os::unix::fs::PermissionsExt;

struct Fixture {
    root: tempfile::TempDir,
    config: Config,
}
/// A configuration with one registered launch, `run`, of the given script.
fn fixture(script: &str, confirm: f64) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().canonicalize().unwrap();
    for name in ["project", "etc", "tools"] {
        fs::create_dir(home.join(name)).unwrap();
    }
    let program = home.join("tools/run.sh");
    fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let source = format!(
        "[owner]\nslack_user=\"U1\"\n[slack]\nworkspace=\"T1\"\nchannels=[\"C1\"]\n\
         [machines.local]\ntransport=\"local\"\nbackends=[\"claude\"]\n\
         [machines.local.workspaces]\nproject=\"{0}/project\"\n\
         [state]\npath=\"{0}/state/state.sqlite3\"\n\
         [launches.run]\nargv=[\"{1}\",\"one arg\"]\nsha256=\"{2}\"\nconfirm_seconds={confirm:?}\n",
        home.display(),
        program.display(),
        digest(&program).unwrap()
    );
    let context = crate::config::loader::LoadContext {
        home: home.clone(),
        runtime_dir: None,
        uid: 1,
        protected: vec![],
    };
    let config =
        crate::config::loader::parse(&source, &home.join("etc/config.toml"), &context).unwrap();
    Fixture { root, config }
}
impl Fixture {
    fn tools(&self) -> PathBuf {
        self.root.path().canonicalize().unwrap().join("tools")
    }
    async fn start(&self, name: &str) -> (String, String, Value) {
        let environment = [
            ("PATH", "/usr/bin:/bin"),
            ("KEPT", "yes"),
            ("SLACK_USER_TOKEN", "xoxp-private"),
            ("SCHOLAR_AGENT_TOKEN", "scholar-private"),
            ("SCHOLAR_TOKEN", "curator-private"),
        ]
        .map(|(k, v)| (k.into(), v.into()))
        .to_vec();
        let result = start(&self.config, name, "job-1", 0., environment, &[])
            .await
            .unwrap()
            .result;
        let details = json!(result.annotations)["registered_launch"].clone();
        (result.status, result.report, details)
    }
    fn record(&self) -> Value {
        serde_json::from_slice(&fs::read(record_path(&self.config, "run")).unwrap()).unwrap()
    }
}
async fn until(what: &str, ready: impl Fn() -> bool) {
    for _ in 0..500 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn only_the_prefix_selects_a_launch_and_extra_text_is_not_a_known_name() {
    assert_eq!(
        requested("Start registered launch nightly\n"),
        Some("nightly")
    );
    assert_eq!(
        requested("Start registered launch nightly --force"),
        Some("nightly --force")
    );
    assert_eq!(requested("Please Start registered launch nightly"), None);
}

#[tokio::test]
async fn a_launcher_that_detaches_its_work_reports_its_exit_and_leaves_the_work_running() {
    let f = fixture(
        "echo \"args:$1 kept:$KEPT slack:$SLACK_USER_TOKEN scholar:$SCHOLAR_AGENT_TOKEN$SCHOLAR_TOKEN\"\n(while [ ! -e stop ]; do sleep 0.05; done; touch finished) >/dev/null 2>&1 &\necho RUNNING",
        20.,
    );
    let (status, report, details) = f.start("run").await;
    assert_eq!(status, "done", "{report}");
    assert!(report.contains("exited with code 0"), "{report}");
    assert!(report.contains("args:one arg kept:yes slack: scholar: RUNNING"));
    assert_eq!(details["state"], "exited");
    // The job is over; the work it left behind still answers.
    assert!(!f.tools().join("finished").exists());
    fs::write(f.tools().join("stop"), "").unwrap();
    until("the detached work", || f.tools().join("finished").exists()).await;
    assert_eq!(f.record()["exit_code"], 0);
}

#[tokio::test]
async fn a_foreground_command_outlives_the_job_in_its_own_session() {
    let f = fixture("while [ ! -e stop ]; do sleep 0.05; done; exit 7", 1.);
    let (status, report, details) = f.start("run").await;
    assert_eq!(status, "done", "{report}");
    assert_eq!(details["state"], "running");
    let pid = details["pid"].as_i64().unwrap() as i32;
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    assert_eq!(rustix::process::getpgid(Some(pid)).unwrap(), pid);
    if Path::new(SETSID).is_file() {
        assert_eq!(rustix::process::getsid(Some(pid)).unwrap(), pid);
    }
    fs::write(f.tools().join("stop"), "").unwrap();
    until("the exit record", || f.record()["exit_code"] == 7).await;
}

#[tokio::test]
async fn a_cancelled_job_does_not_stop_the_command() {
    let f = fixture("touch began; while [ ! -e stop ]; do sleep 0.05; done", 20.);
    let began = f.tools().join("began");
    tokio::select! {
        _ = f.start("run") => panic!("the command ended early"),
        _ = until("the command", || began.exists()) => {}
    }
    assert_eq!(f.record()["state"], "running");
    fs::write(f.tools().join("stop"), "").unwrap();
    until("the exit record", || f.record()["exit_code"] == 0).await;
}

#[tokio::test]
async fn a_name_starts_once_whatever_the_result_and_concurrent_requests_do_not_race() {
    let f = fixture("echo started >> count; exit 3", 20.);
    let results = tokio::join!(f.start("run"), f.start("run"), f.start("run"));
    let states: Vec<_> = [&results.0, &results.1, &results.2]
        .iter()
        .map(|r| r.2["state"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(states.iter().filter(|s| *s == "exited").count(), 1);
    assert_eq!(states.iter().filter(|s| *s == "already_started").count(), 2);
    let (status, report, _) = f.start("run").await;
    assert_eq!(status, "failed");
    assert!(report.contains("at most once"), "{report}");
    let count = fs::read_to_string(f.tools().join("count")).unwrap();
    assert_eq!(count, "started\n");
    assert_eq!(listing(&f.config)[0]["already_started"], true);
}

#[tokio::test]
async fn an_interrupted_claim_blocks_a_second_start() {
    let f = fixture("touch ran", 20.);
    fs::create_dir_all(directory(&f.config)).unwrap();
    // A crash can also leave the claim empty.
    fs::write(record_path(&f.config, "run"), "").unwrap();
    let (status, _, details) = f.start("run").await;
    assert_eq!(
        (status.as_str(), &details["state"]),
        ("failed", &json!("already_started"))
    );
    assert!(!f.tools().join("ran").exists());
}

#[tokio::test]
async fn a_changed_or_unknown_program_never_runs_and_leaves_no_claim() {
    let f = fixture("touch ran", 20.);
    assert_eq!(f.start("other").await.2["state"], "not_registered");
    let program = f.tools().join("run.sh");
    let original = fs::read(&program).unwrap();
    fs::write(&program, "#!/bin/sh\ntouch ran # edited\n").unwrap();
    assert_eq!(f.start("run").await.2["state"], "program_changed");
    fs::write(&program, original).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(f.start("run").await.2["state"], "not_executed");
    assert!(!f.tools().join("ran").exists());
    assert!(!record_path(&f.config, "run").exists());
    // Nothing ran, so the corrected program may still start.
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(f.start("run").await.0, "done");
    assert!(f.tools().join("ran").exists());
}
