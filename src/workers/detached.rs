//! Runs that outlive the job, and the daemon, that started them.
//!
//! A worker writes a script in its folder; a reserved job names it. The daemon
//! starts that script in the worker's own confinement under a small owner
//! process (`detached.py`), and the job waits for it without a model. A job
//! that is interrupted, for example by a daemon restart, leaves the run alone:
//! the same brief attaches to it again and never starts it twice.
use super::protocol::{failure, WorkerSpec};
use crate::{
    config::Config,
    core::worker::{Failure, Outcome, WorkerFailure},
    exec::{
        local,
        process::{self, Launch},
    },
};
use anyhow::{Context, Result};
use fs2::FileExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::sync::Mutex;

const PREFIX: &str = "Start detached run";
const SCRIPT_LIMIT: usize = 1024 * 1024;
const TAIL: usize = 1500;
/// Inside the sandbox, so a link the worker planted cannot redirect the output
/// to a file the worker itself could not write.
const WRAPPER: &str = r#"exec >"$1" 2>&1; export DETACHED_PROGRESS="$2"; exec /bin/bash -- "$3""#;
/// One daemon owns the state directory, so this serializes every start.
static START: Mutex<()> = Mutex::const_new(());

/// Short waits first, so a quick run ends quickly; then every five seconds.
struct Pause(Duration);
impl Pause {
    fn new() -> Self {
        Self(Duration::from_millis(50))
    }
    async fn wait(&mut self) {
        tokio::time::sleep(self.0).await;
        self.0 = (self.0 * 2).min(Duration::from_secs(5));
    }
}

/// The script a job asks to run. Any brief with the prefix is this operation,
/// so a mistake is refused here and never becomes work for a model.
pub(crate) fn requested(brief: &str) -> Option<&str> {
    brief.trim().strip_prefix(PREFIX).map(str::trim)
}

/// One script with one content in one folder.
pub(crate) struct Run {
    script: String,
    key: String,
    folder: PathBuf,
    records: PathBuf,
}
impl Run {
    pub(crate) async fn new(
        config: &Config,
        spec: &WorkerSpec,
        script: &str,
    ) -> Result<Self, WorkerFailure> {
        let refuse = |code| failure(Failure::Refusal, code);
        if !crate::config::detached::available(config, &spec.machine.name, &spec.workspace.policy) {
            return Err(refuse("detached_runs_unavailable"));
        }
        let relative = Path::new(script);
        if script.is_empty()
            || !relative
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(refuse("detached_script_path_invalid"));
        }
        let folder = spec.workspace.path.clone();
        let (path, root) = (folder.join(relative), folder.clone());
        let content =
            tokio::task::spawn_blocking(move || local::read_file(&path, &[root], SCRIPT_LIMIT))
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| refuse("detached_script_unreadable"))?;
        let mut hash = Sha256::new();
        for part in [folder.as_os_str().as_encoded_bytes(), script.as_bytes()] {
            hash.update(part);
            hash.update(b"\0");
        }
        hash.update(&content);
        Ok(Self {
            script: script.into(),
            key: format!("{:x}", hash.finalize())[..16].into(),
            folder,
            // Beside the database, so confined workers can neither read nor change it.
            records: config.state.path.with_file_name("detached"),
        })
    }
    /// Notes the script appends here are posted while the job waits.
    pub(crate) fn progress_file(&self) -> String {
        format!("detached-{}.md", self.key)
    }
    fn log_file(&self) -> String {
        format!("detached-{}.log", self.key)
    }
    fn lock(&self) -> PathBuf {
        self.records.join(format!("{}.lock", self.key))
    }
    fn record(&self) -> PathBuf {
        self.records.join(format!("{}.json", self.key))
    }
    fn state(&self) -> Value {
        fs::read(self.record())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Start the run unless it already exists, then wait for its end. Runs
    /// take turns: one owns the machine's GPUs until it is over.
    pub(crate) async fn finish(
        &self,
        config: &Config,
        job: &str,
        launch: impl Fn(Vec<String>) -> Result<Launch, WorkerFailure>,
    ) -> Result<Outcome, WorkerFailure> {
        let storage = |_| failure(Failure::Execution, "detached_record_failed");
        let mut pause = Pause::new();
        loop {
            let start = START.lock().await;
            if self.lock().exists() {
                break;
            }
            if !active(&self.records) {
                let text = |name: String| self.folder.join(name).to_string_lossy().into_owned();
                let launch = launch(vec![
                    "/bin/bash".into(),
                    "-c".into(),
                    WRAPPER.into(),
                    "detached-run".into(),
                    text(self.log_file()),
                    text(self.progress_file()),
                    text(self.script.clone()),
                ])?;
                self.start(config.detached.max_hours * 3600., job, launch)
                    .map_err(storage)?;
                break;
            }
            drop(start);
            pause.wait().await;
        }
        // The lock is released only after the last record is written.
        let mut pause = Pause::new();
        while held(&self.lock()) {
            pause.wait().await;
        }
        self.report().map_err(storage)
    }

    fn start(&self, limit: f64, job: &str, launch: Launch) -> Result<()> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.records)?;
        // Claimed durably before the start: after a crash here the run may or
        // may not have begun, and it must not begin a second time.
        let lock = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.lock())?;
        File::open(&self.records)?.sync_all()?;
        FileExt::lock_exclusive(&lock)?;
        let request = json!({"record":self.record(),"limit":limit,"state":{
            "script":self.script,"folder":self.folder,"job":job}});
        let mut argv = crate::exec::helper::argv(vec![
            include_str!("detached.py").into(),
            request.to_string(),
        ]);
        argv.extend(launch.argv);
        let mut command = tokio::process::Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .current_dir(launch.cwd.context("working directory")?)
            .env_clear()
            .envs(launch.env)
            .stdin(Stdio::from(lock))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);
        match command.spawn() {
            // Reaped here while the daemon lives, and by init afterwards.
            Ok(mut owner) => {
                tokio::spawn(async move { owner.wait().await });
                Ok(())
            }
            Err(error) => {
                // The operating system refused it, so nothing ran: allow a retry.
                fs::remove_file(self.lock())?;
                Err(error.into())
            }
        }
    }

    /// End the run because its job was stopped. The held lock proves that the
    /// recorded process is still the run's owner.
    pub(crate) async fn stop(&self, grace: Duration) {
        let _ = tokio::time::timeout(grace, async {
            while held(&self.lock()) {
                let pid = self.state()["pid"].as_i64().and_then(|p| p.try_into().ok());
                if let Some(pid) = pid.and_then(rustix::process::Pid::from_raw) {
                    let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await;
    }

    fn report(&self) -> Result<Outcome> {
        let state = self.state();
        let code = state["exit_code"].as_i64();
        let end = match (state["state"].as_str(), code) {
            (Some("exited"), Some(0)) => "finished with exit code 0".into(),
            (Some("exited"), Some(code)) => format!("failed with exit code {code}"),
            (Some("timed_out"), _) => "was ended at the time limit".into(),
            (Some("stopped"), _) => "was stopped on request".into(),
            (Some("not_started"), _) => "could not be started".into(),
            _ => "ended without recording a result, as after a power loss".into(),
        };
        let done = state["state"] == "exited" && code == Some(0);
        let hours = state["seconds"]
            .as_f64()
            .map(|s| format!(" after {:.2} h", s / 3600.))
            .unwrap_or_default();
        let output = local::read_tail(
            &self.folder.join(self.log_file()),
            std::slice::from_ref(&self.folder),
            16 * 1024,
        )
        .map(|bytes| process::diagnostic(&bytes, TAIL, &[]))
        .unwrap_or_default();
        let report = format!(
            "The detached run {end}{hours}. End of its output: {}",
            if output.is_empty() { "(none)" } else { &output }
        );
        let summary = format!(
            "{report}\nScript {}, full output {} in this worker's folder. It will not start again unless the script changes or gets a new name.",
            self.script,
            self.log_file()
        );
        Ok(Outcome {
            result: serde_json::from_value(
                json!({"status":if done {"done"} else {"failed"},"summary":summary,
                "report":report,"annotations":{"detached_run":state}}),
            )?,
            backend_session_id: String::new(),
        })
    }
}

/// Whether the run's owner process is alive, whichever daemon started it.
fn held(lock: &Path) -> bool {
    File::open(lock).is_ok_and(|file| FileExt::try_lock_shared(&file).is_err())
}
fn active(records: &Path) -> bool {
    fs::read_dir(records).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "lock") && held(&e.path()))
    })
}

#[cfg(test)]
#[path = "../../tests/support/detached.rs"]
mod tests;
