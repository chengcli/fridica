//! Which host-local login profile a queued job runs on (#198).
//!
//! Only a job that has not been claimed is placed, so no attempt is ever
//! replayed to change login or backend: an attempt counts as started once its
//! `worker_call` intent, which records the profile in its spec, is written.
//! A same-session retry of a started attempt stays on the login its session
//! began on, and waits for it. A new job prefers that login too, then takes
//! the machine's profiles in order: the worker's backend first, others only
//! where the operator set `switch_backend`. Every choice stays within the
//! machine's configured backends and the job's own workspace and tools.
use crate::config::{profiles::Profile, Config};
use anyhow::Result;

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
pub(crate) fn choose(
    config: &Config,
    machine: &str,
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
    let candidates: Vec<&Profile> = match bound {
        Some(bound) if pinned => vec![bound],
        _ => bound
            .into_iter()
            .chain(
                profiles
                    .list
                    .iter()
                    .filter(|p| p.backend == backend || (profiles.switch_backend && !pinned)),
            )
            .filter(|p| usable(p))
            .collect(),
    };
    let mut until = f64::INFINITY;
    let mut pools = vec![];
    for p in candidates {
        match crate::threads::quota::pool_waiting(config, &p.pool, now)? {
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
            choose(&config, "m", "claude", bound, pinned, confined, 10.).unwrap()
        };
        assert_eq!(choose(Some(&b), false, false), Choice::Run(b.clone()));
        crate::threads::quota::exhaust_pool(&config, "m.b", 50.).unwrap();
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
            super::choose(&config, "other", "claude", None, false, false, 10.).unwrap(),
            Choice::Unconfigured
        );
    }
}
