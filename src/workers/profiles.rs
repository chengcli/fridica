//! Which host-local login profile a queued job runs on (#198).
//!
//! Only a job that has not been claimed is placed, so no attempt is ever
//! replayed to change login or backend: an attempt counts as started once its
//! `worker_call` intent, which records the profile in its spec, is written.
//! A same-session retry of a started attempt stays on the login its session
//! began on, and waits for it. A new job prefers that login too, then takes
//! the machine's profiles in order: the worker's backend first, others only
//! for a task whose workspace sets `switch_backend` on a machine that does.
//! Every choice stays within the machine's configured backends and the job's
//! own workspace and tools.
//!
//! A usage limit exhausts the profile's quota pool in a file beside the state
//! database (or in `state.parent_quota_dir`), so it outlives a restart. A
//! sibling lock serializes daemons sharing that directory.
use crate::config::{profiles::Profile, Config};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
struct Cooldown {
    until: f64,
}
fn pool_path(config: &Config, pool: &str) -> PathBuf {
    if let Some(dir) = &config.state.parent_quota_dir {
        return dir.join(format!("worker-{pool}.cooldown"));
    }
    let mut name = config.state.path.as_os_str().to_owned();
    name.push(format!(".worker-{pool}.cooldown"));
    PathBuf::from(name)
}
fn read(path: &Path) -> Result<Option<f64>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice::<Cooldown>(&bytes)?.until)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}
/// Until when a profile's quota pool is exhausted, if it is now.
pub(crate) fn pool_waiting(config: &Config, pool: &str, now: f64) -> Result<Option<f64>> {
    Ok(read(&pool_path(config, pool))?.filter(|until| *until > now))
}
/// A usage limit exhausts the pool until `until`; never shortens a cooldown.
pub(crate) fn exhaust_pool(config: &Config, pool: &str, until: f64) -> Result<()> {
    let path = pool_path(config, pool);
    let lock = crate::store::private_file(&path.with_extension("cooldown.lock"))?;
    fs2::FileExt::lock_exclusive(&lock)?;
    let until = read(&path)?.map_or(until, |prior| prior.max(until));
    let directory = path.parent().context("cooldown directory")?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut temp, &Cooldown { until })?;
    temp.as_file().sync_all()?;
    temp.persist(&path)?;
    fs::File::open(directory)?.sync_all()?;
    Ok(())
}

#[derive(Debug, PartialEq)]
pub(crate) enum Choice {
    /// The machine lists no profiles: launch exactly as before.
    Unconfigured,
    Run(Profile),
    /// Every eligible profile's quota pool is exhausted until `until`.
    Wait {
        until: f64,
        pools: Vec<String>,
    },
    /// No listed profile can serve this job at all.
    Unavailable,
}

/// `bound`: the profile the worker's resumable session began on, if known.
/// `pinned`: the job continues a started attempt and must keep its login.
#[allow(clippy::too_many_arguments)]
pub(crate) fn choose(
    config: &Config,
    machine: &str,
    workspace: &str,
    backend: &str,
    bound: Option<&Profile>,
    pinned: bool,
    confined: bool,
    now: f64,
) -> Result<Choice> {
    let Some(profiles) = config.profiles.get(machine) else {
        return Ok(Choice::Unconfigured);
    };
    // Confinement checks the default login directories only.
    let usable = |p: &Profile| !(confined && p.home.is_some());
    let switch = profiles.switch_backend
        && profiles.switch_workspaces.iter().any(|w| w == workspace)
        && !pinned;
    let candidates: Vec<&Profile> = match bound {
        Some(bound) if pinned => vec![bound],
        // A new job keeps the session's login only on its own backend; another
        // backend is reached through the list and its opt-in alone.
        _ => bound
            .filter(|b| b.backend == backend)
            .into_iter()
            .chain(
                profiles
                    .list
                    .iter()
                    .filter(|p| p.backend == backend || switch),
            )
            .filter(|p| usable(p))
            .collect(),
    };
    let mut until = f64::INFINITY;
    let mut pools = vec![];
    for p in candidates {
        match pool_waiting(config, &p.pool, now)? {
            None => return Ok(Choice::Run(p.clone())),
            Some(t) => {
                until = until.min(t);
                if !pools.contains(&p.pool) {
                    pools.push(p.pool.clone());
                }
            }
        }
    }
    Ok(if pools.is_empty() {
        Choice::Unavailable
    } else {
        Choice::Wait { until, pools }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::profiles::Profiles;

    fn profile(name: &str, backend: &str) -> Profile {
        Profile {
            name: name.into(),
            backend: backend.into(),
            home: Some(format!("/logins/{name}")),
            pool: format!("m.{name}"),
        }
    }
    fn config(dir: &std::path::Path, switch_backend: bool) -> Config {
        let source = "[owner]\nslack_user=\"U1\"\n[slack]\nworkspace=\"T1\"\nchannels=[\"C1\"]\n[parent]\n[machines.m]\nhost=\"m\"\nbackends=[\"claude\",\"codex\"]\n[machines.m.workspaces]\nw=\"/w\"\n";
        let context = crate::config::LoadContext {
            home: dir.into(),
            runtime_dir: None,
            uid: 1,
            protected: vec![],
        };
        let mut config =
            crate::config::loader::parse(source, &dir.join("config.toml"), &context).unwrap();
        config.state.path = dir.join("state.sqlite3");
        config.profiles.insert(
            "m".into(),
            Profiles {
                switch_backend,
                switch_workspaces: vec!["w".into()],
                list: vec![
                    profile("a", "claude"),
                    profile("b", "claude"),
                    profile("x", "codex"),
                ],
            },
        );
        config
    }

    #[test]
    fn a_retry_keeps_its_login_and_a_confined_job_keeps_default_logins() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path(), true);
        let (a, b) = (profile("a", "claude"), profile("b", "claude"));
        let choose = |bound, pinned, confined| {
            choose(&config, "m", "w", "claude", bound, pinned, confined, 10.).unwrap()
        };
        assert_eq!(choose(Some(&b), false, false), Choice::Run(b.clone()));
        exhaust_pool(&config, "m.b", 50.).unwrap();
        assert_eq!(choose(Some(&b), false, false), Choice::Run(a.clone()));
        assert_eq!(
            choose(Some(&b), true, false),
            Choice::Wait {
                until: 50.,
                pools: vec!["m.b".into()]
            }
        );
        assert_eq!(choose(None, false, true), Choice::Unavailable);
        assert_eq!(choose(None, false, false), Choice::Run(a));
        assert_eq!(
            super::choose(&config, "other", "w", "claude", None, false, false, 10.).unwrap(),
            Choice::Unconfigured
        );
    }

    #[test]
    fn only_a_task_whose_workspace_opts_in_moves_backend() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path(), true);
        exhaust_pool(&config, "m.a", 50.).unwrap();
        exhaust_pool(&config, "m.b", 60.).unwrap();
        let choose = |workspace, pinned| {
            super::choose(&config, "m", workspace, "claude", None, pinned, false, 10.).unwrap()
        };
        assert_eq!(choose("w", false), Choice::Run(profile("x", "codex")));
        let waits = Choice::Wait {
            until: 50.,
            pools: vec!["m.a".into(), "m.b".into()],
        };
        assert_eq!(choose("other", false), waits, "machine-wide alone");
        assert_eq!(choose("w", true), waits, "a started attempt never moves");
    }

    #[test]
    fn a_worker_that_moved_backend_returns_unless_its_retry_continues() {
        let dir = tempfile::tempdir().unwrap();
        let (a, x) = (profile("a", "claude"), profile("x", "codex"));
        for switch_backend in [false, true] {
            let config = config(dir.path(), switch_backend);
            for workspace in ["w", "other"] {
                assert_eq!(
                    super::choose(
                        &config,
                        "m",
                        workspace,
                        "claude",
                        Some(&x),
                        false,
                        false,
                        10.
                    )
                    .unwrap(),
                    Choice::Run(a.clone()),
                    "switch_backend={switch_backend} workspace={workspace}"
                );
            }
        }
        // A same-session retry still keeps the login its session began on.
        let config = config(dir.path(), false);
        assert_eq!(
            super::choose(&config, "m", "other", "claude", Some(&x), true, false, 10.).unwrap(),
            Choice::Run(x)
        );
    }
}
