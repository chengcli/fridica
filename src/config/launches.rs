//! `[launches.<name>]`: long-running commands the owner has registered for the
//! daemon to start outside a worker job. A job can name one, never define one.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

pub type Launches = BTreeMap<String, Launch>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    /// The exact command; the program is an absolute path and no shell is used.
    pub argv: Vec<String>,
    /// SHA-256 of the program file, checked immediately before the start.
    pub sha256: String,
    /// Shown to the parent, so it can tell which launch is meant.
    #[serde(default)]
    pub description: String,
    /// Working directory; the program's own directory when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    /// Seconds the job waits for the command to exit before it reports the
    /// command as still running. The command itself has no time limit.
    #[serde(default = "confirm_seconds")]
    pub confirm_seconds: f64,
}
fn confirm_seconds() -> f64 {
    300.
}

pub fn validate(launches: &Launches, job_timeout: f64) -> Result<()> {
    for (name, launch) in launches {
        ensure!(
            valid_name(name),
            "launch names use 1 to 40 lowercase letters, digits, '-' and '_'"
        );
        ensure!(
            launch.argv.first().is_some_and(|p| p.starts_with('/'))
                && launch.argv.iter().all(|a| !a.contains('\0')),
            "launches.{name}.argv must start with an absolute program path"
        );
        ensure!(
            launch.sha256.len() == 64 && launch.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "launches.{name}.sha256 must be the program's 64-character SHA-256"
        );
        ensure!(
            launch.description.chars().count() <= 400,
            "launches.{name}.description must have at most 400 characters"
        );
        ensure!(
            launch.cwd.as_ref().is_none_or(|p| p.is_absolute()),
            "launches.{name}.cwd must be an absolute path"
        );
        ensure!(
            launch.confirm_seconds.is_finite()
                && launch.confirm_seconds >= 1.
                && launch.confirm_seconds < job_timeout,
            "launches.{name}.confirm_seconds must be at least 1 and below limits.job_timeout"
        );
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}
