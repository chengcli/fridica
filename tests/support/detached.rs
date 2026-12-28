use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture {
    _root: tempfile::TempDir,
    home: PathBuf,
    config: Config,
    launches: AtomicUsize,
}
fn fixture(hours: f64) -> Fixture {
    // Not /tmp, which the sandbox hides.
    let root = tempfile::tempdir_in("/var/tmp").unwrap();
    let home = root.path().canonicalize().unwrap();
    for name in ["project", "etc", "state"] {
        fs::create_dir(home.join(name)).unwrap();
    }
    let source = format!(
        "[owner]\nslack_user=\"U1\"\n[slack]\nworkspace=\"T1\"\nchannels=[\"C1\"]\n\
         [machines.local]\ntransport=\"local\"\nbackends=[\"claude\"]\nresources={{gpus=[0]}}\n\
         [machines.local.workspaces]\nproject=\"{0}/project\"\n\
         [state]\npath=\"{0}/state/state.sqlite3\"\n[detached]\nmax_hours={hours:?}\n",
        home.display(),
    );
    let context = crate::config::loader::LoadContext {
        home: home.clone(),
        runtime_dir: None,
        uid: 1,
        protected: vec![],
    };
    let config =
        crate::config::loader::parse(&source, &home.join("etc/config.toml"), &context).unwrap();
    Fixture {
        _root: root,
        home,
        config,
        launches: AtomicUsize::new(0),
    }
}
impl Fixture {
    fn folder(&self) -> PathBuf {
        self.home.join("project")
    }
    fn write(&self, name: &str, script: &str) {
        fs::write(self.folder().join(name), script).unwrap();
    }
    fn spec(&self) -> WorkerSpec {
        let machine = self.config.machines.get("local").unwrap().clone();
        WorkerSpec {
            python_env: String::new(),
            mcp_servers: vec![],
            native_channel: None,
            thread_project: None,
            worker_id: "worker-1".into(),
            workspace: machine.workspaces[0].clone(),
            machine,
            backend: "claude".into(),
            instructions: String::new(),
            model: String::new(),
            reasoning_effort: String::new(),
            compact_tokens: 0,
            defer_tools: false,
            job_timeout: 60.,
            idle_timeout: 60.,
            excluded_env: vec![],
            slot: 0,
            profile: None,
        }
    }
    async fn prepared(&self, name: &str) -> Result<Run, WorkerFailure> {
        Run::new(&self.config, &self.spec(), name).await
    }
    async fn finish(&self, run: &Run) -> (String, String, Value) {
        let result = run
            .finish(&self.config, "job-1", |argv| {
                self.launches.fetch_add(1, Ordering::SeqCst);
                Ok(Launch {
                    argv,
                    cwd: Some(self.folder()),
                    env: [("PATH".into(), "/usr/bin:/bin".into())].into(),
                })
            })
            .await
            .unwrap()
            .result;
        let details = json!(result.annotations)["detached_run"].clone();
        (result.status, result.report, details)
    }
    async fn run(&self, name: &str) -> (String, String, Value) {
        let run = self.prepared(name).await.unwrap();
        self.finish(&run).await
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
fn only_the_prefix_selects_a_run() {
    assert_eq!(requested("Start detached run a/run.sh\n"), Some("a/run.sh"));
    assert_eq!(requested("Please Start detached run a.sh"), None);
}

#[tokio::test]
async fn a_run_reports_its_exit_output_and_progress_file() {
    let f = fixture(1.);
    f.write(
        "run.sh",
        "pwd\necho note >> \"$DETACHED_PROGRESS\"\necho finished >&2\n",
    );
    let run = f.prepared("run.sh").await.unwrap();
    let (status, report, details) = f.finish(&run).await;
    assert_eq!(status, "done", "{report}");
    assert!(report.contains("exit code 0") && report.contains("finished"));
    assert_eq!(details["exit_code"], 0);
    let notes = fs::read_to_string(f.folder().join(run.progress_file())).unwrap();
    assert_eq!(notes, "note\n");
    f.write("bad.sh", "exit 7");
    let (status, report, _) = f.run("bad.sh").await;
    assert_eq!(status, "failed");
    assert!(report.contains("exit code 7"), "{report}");
}

#[tokio::test]
async fn an_interrupted_job_leaves_the_run_and_the_same_brief_attaches_once() {
    let f = fixture(1.);
    f.write(
        "run.sh",
        "echo started >> count\nwhile [ ! -e go ]; do sleep 0.05; done\n",
    );
    let count = f.folder().join("count");
    let run = f.prepared("run.sh").await.unwrap();
    tokio::select! {
        _ = f.finish(&run) => panic!("the run ended early"),
        _ = until("the run", || count.exists()) => {}
    }
    assert!(held(&run.lock()));
    let again = f.prepared("run.sh").await.unwrap();
    let go = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fs::write(f.folder().join("go"), "").unwrap();
    };
    let (first, second, ()) = tokio::join!(f.finish(&run), f.finish(&again), go);
    assert_eq!((first.0.as_str(), second.0.as_str()), ("done", "done"));
    // Later requests return the recorded result.
    assert_eq!(f.run("run.sh").await.0, "done");
    assert_eq!(fs::read_to_string(&count).unwrap(), "started\n");
    assert_eq!(f.launches.load(Ordering::SeqCst), 1);
    // A changed script is a new run.
    f.write("run.sh", "echo started >> count\n");
    assert_eq!(f.run("run.sh").await.0, "done");
    assert_eq!(fs::read_to_string(&count).unwrap(), "started\nstarted\n");
}

#[tokio::test]
async fn a_stop_and_the_time_limit_end_the_whole_run() {
    let script = "(sleep 1; touch late) &\ntouch began; wait";
    let f = fixture(1.);
    f.write("run.sh", script);
    let run = f.prepared("run.sh").await.unwrap();
    let stop = async {
        until("the run", || f.folder().join("began").exists()).await;
        run.stop(Duration::from_secs(10)).await;
    };
    let ((status, report, _), ()) = tokio::join!(f.finish(&run), stop);
    assert_eq!(status, "failed");
    assert!(report.contains("stopped on request"), "{report}");
    let g = fixture(0.0001);
    g.write("run.sh", script);
    let (status, report, _) = g.run("run.sh").await;
    assert_eq!(status, "failed");
    assert!(report.contains("time limit"), "{report}");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    for f in [&f, &g] {
        assert!(!f.folder().join("late").exists());
    }
}

#[tokio::test]
async fn runs_take_turns() {
    let f = fixture(1.);
    let script = |n| format!("echo b{n} >> order; sleep 0.3; echo e{n} >> order");
    f.write("one.sh", &script(1));
    f.write("two.sh", &script(2));
    let (one, two) = tokio::join!(f.run("one.sh"), f.run("two.sh"));
    assert_eq!((one.0.as_str(), two.0.as_str()), ("done", "done"));
    let order = fs::read_to_string(f.folder().join("order")).unwrap();
    assert!(
        ["b1\ne1\nb2\ne2\n", "b2\ne2\nb1\ne1\n"].contains(&order.as_str()),
        "{order}"
    );
}

#[tokio::test]
async fn a_claim_without_an_owner_is_reported_and_never_starts_again() {
    let f = fixture(1.);
    f.write("run.sh", "touch ran");
    let run = f.prepared("run.sh").await.unwrap();
    fs::create_dir_all(&run.records).unwrap();
    fs::write(run.lock(), "").unwrap();
    let (status, report, _) = f.finish(&run).await;
    assert_eq!(status, "failed");
    assert!(report.contains("without recording"), "{report}");
    assert!(!f.folder().join("ran").exists());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_run_keeps_the_workers_confinement() {
    use crate::workers::launcher::{Launcher, SystemLauncher};
    let f = fixture(1.);
    let launcher = SystemLauncher::from_config(
        &f.config,
        f.home.clone(),
        [
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("SLACK_USER_TOKEN".into(), "xoxp-private".into()),
        ]
        .into(),
        f.home.join("ssh"),
    )
    .unwrap();
    f.write(
        "run.sh",
        "pwd > where\n(echo x > ../outside) 2>/dev/null && echo ESCAPED\n\
         ls ../state/detached 2>/dev/null && echo SEES-RECORDS\n\
         echo \"token:$SLACK_USER_TOKEN\"\necho note > \"$DETACHED_PROGRESS\"\n\
         (setsid sleep 60 &)\nexit 3\n",
    );
    // The worker cannot turn the output file into a write elsewhere.
    let victim = f.home.join("victim");
    fs::write(&victim, "kept").unwrap();
    let linked = f.prepared("run.sh").await.unwrap();
    let log = f.folder().join(linked.log_file());
    std::os::unix::fs::symlink(&victim, &log).unwrap();
    let launch = |argv| launcher.launch(&f.spec(), argv);
    let result = linked
        .finish(&f.config, "job", launch)
        .await
        .unwrap()
        .result;
    assert_eq!(result.status, "failed");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "kept");
    fs::remove_file(&log).unwrap();
    fs::rename(f.folder().join("run.sh"), f.folder().join("again.sh")).unwrap();
    let run = f.prepared("again.sh").await.unwrap();
    let result = run.finish(&f.config, "job", launch).await.unwrap().result;
    assert!(result.report.contains("exit code 3"), "{}", result.report);
    let output = fs::read_to_string(f.folder().join(run.log_file())).unwrap();
    assert_eq!(output, "token:\n");
    let place = fs::read_to_string(f.folder().join("where")).unwrap();
    assert_eq!(place.trim(), f.folder().to_str().unwrap());
    assert!(!f.home.join("outside").exists());
    assert!(f.folder().join(run.progress_file()).exists());
}

#[tokio::test]
async fn scripts_outside_the_folder_and_unconfined_or_disabled_places_are_refused() {
    let f = fixture(1.);
    fs::write(f.home.join("outside.sh"), "true").unwrap();
    std::os::unix::fs::symlink(f.home.join("outside.sh"), f.folder().join("link.sh")).unwrap();
    f.write("run.sh", "true");
    let code = |r: Result<Run, WorkerFailure>| r.err().unwrap().code;
    for path in ["", "../outside.sh", "/etc/passwd", "./run.sh/.."] {
        let found = code(f.prepared(path).await);
        assert_eq!(found, "detached_script_path_invalid", "{path}");
    }
    for path in ["link.sh", "missing.sh", "run.sh now"] {
        let found = code(f.prepared(path).await);
        assert_eq!(found, "detached_script_unreadable", "{path}");
    }
    for mode in ["full", "read-only"] {
        let mut spec = f.spec();
        spec.workspace.policy.mode = mode.into();
        let found = code(Run::new(&f.config, &spec, "run.sh").await);
        assert_eq!(found, "detached_runs_unavailable");
    }
    let mut spec = f.spec();
    spec.workspace.policy.gpu_confine = Some(false);
    let found = code(Run::new(&f.config, &spec, "run.sh").await);
    assert_eq!(found, "detached_runs_unavailable");
    let off = fixture(0.);
    off.write("run.sh", "true");
    assert_eq!(
        code(off.prepared("run.sh").await),
        "detached_runs_unavailable"
    );
}
