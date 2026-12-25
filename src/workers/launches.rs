//! Start a command the owner registered in `[launches]`, outside any worker.
//!
//! A worker job cannot do this: its sandbox ends every process it started when
//! the job ends. Here the daemon itself runs one exact, configured command.
//! A job supplies only the name, and each name starts at most once.
use crate::{
    config::{launches::Launch, Config},
    core::worker::Outcome,
    exec::process,
};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

const PREFIX: &str = "Start registered launch";
const SETSID: &str = "/usr/bin/setsid";
const TAIL: usize = 1500;

/// The launch a job asks for. Any brief with the prefix is this operation, so
/// a misspelt name is refused here and never becomes work for a model.
pub(crate) fn requested(brief: &str) -> Option<&str> {
    brief.trim().strip_prefix(PREFIX).map(str::trim)
}

/// Beside the database, so confined workers can neither read nor change it.
fn directory(config: &Config) -> PathBuf {
    config.state.path.with_file_name("launches")
}
fn record_path(config: &Config, name: &str) -> PathBuf {
    directory(config).join(format!("{name}.json"))
}

/// What the parent sees: names it may use, never the commands.
pub(crate) fn listing(config: &Config) -> Vec<Value> {
    config
        .launches
        .iter()
        .map(|(name, launch)| {
            json!({"name":name,"description":launch.description,
                "already_started":fs::symlink_metadata(record_path(config, name)).is_ok()})
        })
        .collect()
}

fn outcome(status: &str, report: String, details: Value) -> Result<Outcome> {
    Ok(Outcome {
        result: serde_json::from_value(json!({"status":status,"summary":report,"report":report,
            "annotations":{"registered_launch":details}}))?,
        backend_session_id: String::new(),
    })
}

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn replace(path: &Path, record: &Value) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("record directory")?)?;
    file.write_all(record.to_string().as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// The end of the command's output, on one line and without tokens.
fn tail(path: &Path) -> String {
    let read = || -> Result<Vec<u8>> {
        let mut file = File::open(path)?;
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(16384)))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    read()
        .map(|bytes| process::diagnostic(&bytes, TAIL, &[]))
        .unwrap_or_default()
}

fn utc(time: f64) -> String {
    chrono::DateTime::from_timestamp(time as i64, 0)
        .map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}

pub(crate) async fn start(
    config: &Config,
    name: &str,
    job: &str,
    now: f64,
    inherited: Vec<(OsString, OsString)>,
    excluded: &[String],
) -> Result<Outcome> {
    let Some(launch) = config.launches.get(name) else {
        return outcome(
            "failed",
            "Nothing started: no launch with that name is registered in the owner's configuration."
                .into(),
            json!({"state":"not_registered"}),
        );
    };
    let program = Path::new(&launch.argv[0]);
    match digest(program) {
        Ok(actual) if actual.eq_ignore_ascii_case(&launch.sha256) => {}
        found => {
            let found = found.unwrap_or_else(|_| "unreadable".into());
            return outcome(
                "failed",
                format!("Nothing started: the program of launch {name} does not match its registered SHA-256 {} (found: {found}).", launch.sha256),
                json!({"name":name,"state":"program_changed"}),
            );
        }
    }
    let directory = directory(config);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    let (path, log) = (
        record_path(config, name),
        directory.join(format!("{name}.log")),
    );
    let mut record = json!({"name":name,"job":job,"argv":launch.argv,"sha256":launch.sha256,
        "requested_at":utc(now),"state":"starting","log":log});
    // Claimed durably before the start: after a crash here the command may or
    // may not have run, and it must not be started a second time.
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
    {
        Ok(mut file) => {
            file.write_all(record.to_string().as_bytes())?;
            file.sync_all()?;
            File::open(&directory)?.sync_all()?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let old: Value = fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            return outcome(
                "failed",
                format!(
                    "Nothing started: launch {name} was already requested at {} and runs at most once. Recorded state: {}.",
                    old["requested_at"].as_str().unwrap_or("an unknown time"),
                    old["state"].as_str().unwrap_or("unknown")
                ),
                json!({"name":name,"state":"already_started","record":old}),
            );
        }
        Err(e) => return Err(e.into()),
    }
    let spawned = spawn(launch, &log, inherited, excluded);
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            // The operating system refused it, so nothing ran: allow a retry.
            fs::remove_file(&path)?;
            return outcome(
                "failed",
                format!("Nothing started: launch {name} could not be executed ({error:#})."),
                json!({"name":name,"state":"not_executed"}),
            );
        }
    };
    let pid = child.id();
    record["pid"] = json!(pid);
    record["state"] = json!("running");
    // The command is already running: a failed update must not hide that.
    let _ = replace(&path, &record);
    // This task owns the child, so an interrupted job neither stops the
    // command nor loses its exit status.
    let (sender, exit) = tokio::sync::oneshot::channel();
    let recorded = (path, record);
    tokio::spawn(async move {
        let code = child.wait().await.ok().map(process::returncode);
        let (path, mut record) = recorded;
        record["state"] = json!("exited");
        record["exit_code"] = json!(code);
        let _ = replace(&path, &record);
        let _ = sender.send(code);
    });
    let wait = Duration::from_secs_f64(launch.confirm_seconds);
    let (status, state, text) = match tokio::time::timeout(wait, exit).await {
        Err(_) => (
            "done",
            "running",
            format!(
                "still running after {} s, detached from this job",
                launch.confirm_seconds
            ),
        ),
        Ok(Ok(Some(0))) => ("done", "exited", "exited with code 0".to_owned()),
        Ok(code) => (
            "failed",
            "exited",
            match code.ok().flatten() {
                Some(code) => format!("exited with code {code}; it is not known from this alone whether it left anything running"),
                None => "ended with an unknown exit status".into(),
            },
        ),
    };
    let output = tail(&log);
    outcome(
        status,
        format!(
            "Launch {name} was started at {} (process {}) and {text}. Program SHA-256 {}. End of its output: {}",
            utc(now),
            pid.unwrap_or_default(),
            launch.sha256,
            if output.is_empty() { "(none)" } else { &output }
        ),
        json!({"name":name,"state":state,"pid":pid,"started_at":utc(now),"log":log}),
    )
}

fn spawn(
    launch: &Launch,
    log: &Path,
    inherited: Vec<(OsString, OsString)>,
    excluded: &[String],
) -> Result<tokio::process::Child> {
    let output = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(log)?;
    let program = Path::new(&launch.argv[0]);
    // A session of its own: closing the daemon's terminal, or a signal to the
    // daemon's process group, does not reach the command. Without setsid(1)
    // (macOS) it still gets its own process group.
    let own_session = Path::new(SETSID).is_file();
    let mut command = if own_session {
        // setsid reports a failed exec only as an exit code, so check first.
        rustix::fs::access(program, rustix::fs::Access::EXEC_OK)
            .context("the program is not executable")?;
        let mut command = tokio::process::Command::new(SETSID);
        command.arg(program);
        command
    } else {
        let mut command = tokio::process::Command::new(program);
        command.process_group(0);
        command
    };
    command
        .args(&launch.argv[1..])
        .current_dir(
            launch
                .cwd
                .as_deref()
                .or(program.parent())
                .context("working directory")?,
        )
        .env_clear()
        .envs(process::scrubbed_environment(
            inherited,
            excluded,
            &BTreeMap::new(),
        ))
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .kill_on_drop(false);
    Ok(command.spawn()?)
}

#[cfg(test)]
#[path = "../../tests/support/launches.rs"]
mod tests;
