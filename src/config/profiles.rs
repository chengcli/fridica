//! Host-local CLI login profiles a machine's workers may use, in order (#198).
//! A profile names a backend and, optionally, the directory holding that CLI's
//! login on the execution host. Fridica passes only the directory's path; the
//! login itself stays with the execution user. No profiles: unchanged launches.
use super::registry::{self, Machine};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Profiles {
    /// The machine lets a task move to a profile of another backend it lists.
    #[serde(default)]
    pub switch_backend: bool,
    /// The workspaces whose tasks may move backend; the machine's
    /// `switch_backend` alone allows none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub switch_workspaces: Vec<String>,
    pub list: Vec<Profile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub backend: String,
    /// `CLAUDE_CONFIG_DIR` or `CODEX_HOME` on the execution host; none keeps
    /// the CLI's own default (or an operator wrapper's choice).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// The quota pool a usage limit exhausts: explicit names are shared
    /// across machines, otherwise `machine.profile`.
    #[serde(default)]
    pub pool: String,
}
impl Profile {
    /// The variables a launch on this profile sets on the execution host.
    pub fn environment(&self) -> BTreeMap<String, String> {
        let name = if self.backend == "codex" {
            "CODEX_HOME"
        } else {
            "CLAUDE_CONFIG_DIR"
        };
        self.home
            .iter()
            .map(|home| (name.into(), home.clone()))
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    backend: String,
    #[serde(default)]
    home: Option<String>,
    #[serde(default)]
    pool: Option<String>,
}

/// `profiles` and `switch_backend` of `[machines.NAME]`, and the workspaces
/// that set `switch_backend` for their tasks.
pub fn parse(
    machine: &Machine,
    entries: Option<serde_json::Value>,
    switch_backend: bool,
    switch_workspaces: Vec<String>,
) -> Result<Option<Profiles>> {
    let Some(entries) = entries else {
        if switch_backend || !switch_workspaces.is_empty() {
            bail!("switch_backend needs profiles");
        }
        return Ok(None);
    };
    if !switch_backend && !switch_workspaces.is_empty() {
        bail!("workspace switch_backend needs the machine's switch_backend");
    }
    let entries: Vec<Entry> = serde_json::from_value(entries)
        .context("profiles must list {name, backend, home, pool}")?;
    if entries.is_empty() {
        bail!("profiles must list at least one profile");
    }
    let mut names = HashSet::new();
    let mut list = vec![];
    for e in entries {
        if !registry::name(&e.name) || !names.insert(e.name.clone()) {
            bail!("profile names must be unique lowercase letters, digits, - or _");
        }
        if !machine.backends.contains(&e.backend) {
            bail!(
                "profile {} uses a backend the machine does not list",
                e.name
            );
        }
        if let Some(home) = &e.home {
            if !home.starts_with('/')
                || home.split('/').any(|s| s == "..")
                || home.chars().any(char::is_control)
            {
                bail!("profile home must be an absolute path");
            }
        }
        let pool = match e.pool {
            Some(pool) if registry::name(&pool) => pool,
            Some(_) => bail!("profile pool must be lowercase letters, digits, - or _"),
            None => format!("{}.{}", machine.name, e.name),
        };
        list.push(Profile {
            name: e.name,
            backend: e.backend,
            home: e.home,
            pool,
        });
    }
    Ok(Some(Profiles {
        switch_backend,
        switch_workspaces,
        list,
    }))
}
