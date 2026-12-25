//! How worker processes launch: locally or over SSH, confined or not, with the
//! isolation, credential and Python-environment steps each placement needs.
use super::protocol::*;
use crate::{
    config::Config,
    core::{delivery::AdapterFuture, worker::*},
    exec::{
        local::LocalTransport,
        process::{self, Launch},
        ssh::{LaunchOptions, SshTransport},
    },
};
use anyhow::Context;
use serde_json::json;
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Semaphore;

pub trait Launcher: Send + Sync {
    /// Mutating setup, called only after read-only admission succeeds.
    fn prepare(&self, _spec: WorkerSpec) -> AdapterFuture<'_, ()> {
        Box::pin(async {})
    }
    fn validate_config(&self, _config: &Config) -> anyhow::Result<()> {
        Ok(())
    }
    fn admit(
        &self,
        _config: Arc<Config>,
        _spec: WorkerSpec,
    ) -> AdapterFuture<'_, Result<(), WorkerFailure>> {
        Box::pin(async { Ok(()) })
    }

    fn launch(&self, spec: &WorkerSpec, command: Vec<String>) -> Result<Launch, WorkerFailure>;
}
/// Explicit owner environment snapshot; no process-global environment mutation.
pub struct SystemLauncher {
    pub home: PathBuf,
    pub environment: BTreeMap<OsString, OsString>,
    pub ssh_control_directory: PathBuf,
    pub isolation: crate::exec::isolation::Isolation,
    // Independent bounded probe capacity survives dropped admission futures.
    probes: Arc<Semaphore>,
    keyring_names: std::sync::OnceLock<Vec<String>>,
    native_config: Config,
}
impl SystemLauncher {
    /// Best-effort retention after admission, before inputs or backend work
    /// begin. The supervisor holds the slot exclusively through preparation.
    async fn cleanup(&self, spec: &WorkerSpec) {
        if !spec.create_cwd()
            || spec.workspace.policy.mode == "read-only"
            || spec.workspace.path.file_name().and_then(|s| s.to_str())
                != Some(format!("worker{}", spec.slot).as_str())
        {
            return;
        }
        let command = crate::exec::helper::argv(vec![
            include_str!("../exec/cleanup.py").into(),
            json!({"workspace":spec.workspace.path,"slot":spec.slot}).to_string(),
        ]);
        if let Ok(launch) = self.launch(spec, command) {
            let _ = process::run_with_open_stdin(launch, Duration::from_secs(30), 4096).await;
        }
    }
    /// Construct from owner configuration, never from a worker/model payload.
    pub fn from_config(
        config: &Config,
        home: PathBuf,
        environment: BTreeMap<OsString, OsString>,
        ssh_control_directory: PathBuf,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            home,
            environment,
            ssh_control_directory,
            isolation: crate::exec::isolation::Isolation::new(config, &[])?,
            probes: Arc::new(Semaphore::new(1)),
            keyring_names: Default::default(),
            native_config: config.clone(),
        })
    }
}
impl Launcher for SystemLauncher {
    fn prepare(&self, mut spec: WorkerSpec) -> AdapterFuture<'_, ()> {
        spec.mcp_servers.retain(|s| s.name != "scholar");
        Box::pin(async move { self.cleanup(&spec).await })
    }
    fn validate_config(&self, config: &Config) -> anyhow::Result<()> {
        let current = crate::exec::isolation::Isolation::new(config, &[])?;
        if current != self.isolation
            || config.credentials != self.native_config.credentials
            || config.overleaf != self.native_config.overleaf
            || config.slack.channels != self.native_config.slack.channels
            || config.slack.workspace != self.native_config.slack.workspace
            || config.machines != self.native_config.machines
        {
            anyhow::bail!("worker isolation configuration changed; rebuild runtime adapters");
        }
        Ok(())
    }
    fn admit(
        &self,
        config: Arc<Config>,
        mut spec: WorkerSpec,
    ) -> AdapterFuture<'_, Result<(), WorkerFailure>> {
        Box::pin(async move {
            spec.mcp_servers.retain(|s| s.name != "scholar");
            self.validate_config(&config)
                .map_err(|_| failure(Failure::Refusal, "worker_isolation_configuration_changed"))?;
            if crate::github::mcp::target(&config, &spec.machine.name, &spec.workspace.policy)
                .is_some()
            {
                let launch = self.launch(
                    &spec,
                    crate::github::mcp::configured_probe_command(
                        &config,
                        &spec.machine.name,
                        &spec.workspace.policy,
                    ),
                )?;
                if !crate::github::mcp::probe_launch(launch, Duration::from_secs(30)).await {
                    return Err(failure(Failure::Refusal, "worker_github_mcp_unavailable"));
                }
            }
            if !spec.confined() {
                return Ok(());
            }
            // Probe the configured base: slot directories can be absent until
            // launch. The actual slot/settings are checked again by the launch
            // helper, which alone may create directories. No probe is cached.
            let base = config
                .machines
                .get(&spec.machine.name)
                .and_then(|m| m.workspace(&spec.workspace.name))
                .ok_or_else(|| failure(Failure::Refusal, "worker_isolation_target_unknown"))?;
            let permit = self
                .probes
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| failure(Failure::Refusal, "worker_isolation_probe_unavailable"))?;
            let mut probe_environment = self.environment.clone();
            probe_environment.remove(std::ffi::OsStr::new(crate::config::overleaf::NATIVE_ENV));
            let mut probe_excluded = spec.excluded_env.clone();
            probe_excluded.push(crate::config::overleaf::NATIVE_ENV.into());
            let launch = match spec.machine.transport.as_str() {
                "local" => self.isolation.preflight(
                    &LocalTransport {
                        machine: spec.machine.clone(),
                        home: self.home.clone(),
                        excluded_env: probe_excluded.clone(),
                    },
                    &base.path,
                    probe_environment.clone(),
                ),
                "ssh" => {
                    let mut launch = self.isolation.preflight_remote(
                        &SshTransport {
                            machine: spec.machine.clone(),
                            excluded_env: probe_excluded.clone(),
                            control_directory: self.ssh_control_directory.clone(),
                        },
                        &base.path.to_string_lossy(),
                        probe_environment.clone(),
                    );
                    if let Ok(launch) = &mut launch {
                        crate::exec::isolation::read_only_ssh_probe(launch);
                    }
                    launch
                }
                _ => {
                    return Err(failure(
                        Failure::Refusal,
                        "worker_isolation_transport_unsupported",
                    ))
                }
            }
            .map_err(|_| failure(Failure::Refusal, "worker_isolation_launch_refused"))?;
            let launch = crate::exec::python::activate(
                launch,
                &spec.machine.transport,
                &spec.python_env,
                Some(&self.home),
            )
            .map_err(|_| failure(Failure::Refusal, "worker_python_environment_invalid"))?;
            let check = crate::exec::isolation::run_probe_with_permit(
                launch,
                Duration::from_secs(30),
                permit,
            )
            .await;
            use crate::exec::isolation::Check;
            let code = match check {
                Check::Passed => return Ok(()),
                Check::InventoryRefused => "worker_isolation_inventory_refused",
                Check::SettingsRefused => "worker_isolation_settings_refused",
                Check::NamespaceFailed => "worker_isolation_namespace_failed",
                Check::RuntimeOrTransportFailed => "worker_isolation_runtime_or_transport_failed",
                _ => "worker_isolation_probe_failed",
            };
            Err(failure(Failure::Refusal, code))
        })
    }

    fn launch(&self, spec: &WorkerSpec, command: Vec<String>) -> Result<Launch, WorkerFailure> {
        use crate::config::overleaf::NATIVE_ENV;
        use crate::core::secret::SecretStore;
        let native_allowed = crate::overleaf::worker::server(&self.native_config, spec)
            .is_some_and(|expected| spec.mcp_servers.iter().any(|s| s == &expected));
        let mut spec = spec.clone();
        let jira = spec.mcp_servers.iter().find(|s| s.name == "jira");
        let mut strip = crate::config::jira::RETIRED_TOKENS.to_vec();
        let token = crate::config::jira::TOKEN_ENV;
        if !jira.is_some_and(|s| s.env_vars.iter().any(|v| v == token)) {
            strip.push(token);
        }
        // Service and ingestion credentials never belong in a worker. Keep only
        // target-local variables requested by the attached Scholar registration.
        strip.extend([
            "SCHOLAR_TOKEN",
            "SCHOLAR_DATABASE_URL",
            "SCHOLAR_WORKER_TOKEN",
            "SCHOLAR_CONTENT_GRANTS",
            "SCHOLAR_OPENALEX_API_KEY",
        ]);
        let scholar = spec.mcp_servers.iter().find(|s| s.name == "scholar");
        let mut local_scholar = BTreeMap::new();
        for name in [
            "SCHOLAR_URL",
            "SCHOLAR_AGENT_TOKEN",
            "SCHOLAR_CONTENT_TOKEN",
        ] {
            if !scholar.is_some_and(|s| s.env_vars.iter().any(|v| v == name)) {
                strip.push(name);
            } else if spec.machine.transport == "local" {
                let key = std::ffi::OsStr::new(name);
                if let Some(value) = self.environment.get(key) {
                    if process::worker_variable_allowed(key, value, &spec.excluded_env) {
                        local_scholar.insert(key.to_owned(), value.clone());
                    } else {
                        strip.push(name);
                    }
                }
            }
        }
        spec.excluded_env
            .extend(strip.iter().map(|name| (*name).into()));
        if !native_allowed {
            spec.excluded_env.push(NATIVE_ENV.into());
        }
        let mut environment = process::scrubbed_environment(
            self.environment.clone(),
            &spec.excluded_env,
            &BTreeMap::new(),
        );
        if spec.machine.transport == "ssh" {
            let host_only = &self.native_config.credentials.host_only_env;
            for name in host_only {
                environment.remove(std::ffi::OsStr::new(name));
            }
            for server in &mut spec.mcp_servers {
                server.env_vars.retain(|name| !host_only.contains(name));
            }
        }
        crate::secrets::worker_tokens(
            &mut environment,
            &spec.mcp_servers,
            native_allowed,
            |entry| {
                let store = crate::secrets::NativeStore;
                if entry == crate::config::overleaf::NATIVE_ENTRY {
                    return store.get(entry);
                }
                let names = self
                    .keyring_names
                    .get_or_init(|| store.list().unwrap_or_default());
                if names.iter().any(|name| name == entry) {
                    store.get(entry)
                } else {
                    Ok(None)
                }
            },
        )
        .map_err(|_| failure(Failure::Refusal, "worker_mcp_credential_unavailable"))?;
        if native_allowed {
            if let Some(raw) = environment
                .get(std::ffi::OsStr::new(NATIVE_ENV))
                .and_then(|value| value.to_str())
            {
                let raw = crate::overleaf::worker::bind_grant(&self.native_config, &spec, raw)
                    .map_err(|_| failure(Failure::Refusal, "worker_mcp_credential_unavailable"))?;
                environment.insert(NATIVE_ENV.into(), raw.into());
            }
        }
        let native_available =
            native_allowed && environment.contains_key(std::ffi::OsStr::new(NATIVE_ENV));
        if !native_available && !spec.excluded_env.iter().any(|n| n == NATIVE_ENV) {
            spec.excluded_env.push(NATIVE_ENV.into());
        }
        // A profile names its login directory on the execution host (#198).
        // Confinement checks only the default directories, so it refuses here.
        let profile = spec
            .profile
            .as_ref()
            .map(|p| p.environment())
            .unwrap_or_default();
        if spec.confined() && !profile.is_empty() {
            return Err(failure(Failure::Refusal, "worker_profile_unsupported"));
        }
        // This inner command guard also strips target-side ambient credentials after
        // Python activation. Confined/Codex-startup helpers use excluded_env instead.
        let guarded = |command: Vec<String>| {
            let mut words = vec!["/usr/bin/env".into()];
            for name in strip
                .iter()
                .copied()
                .chain((!native_available).then_some(NATIVE_ENV))
            {
                words.extend(["-u".into(), name.into()]);
            }
            words.extend(command);
            words
        };
        let launch = match spec.machine.transport.as_str() {
            "local" => {
                let transport = LocalTransport {
                    machine: spec.machine.clone(),
                    home: self.home.clone(),
                    excluded_env: spec.excluded_env.clone(),
                };
                if spec.confined() {
                    self.isolation.launch(
                        &transport,
                        command,
                        &spec.workspace.path,
                        environment,
                        spec.create_cwd(),
                    )
                } else if command.first().is_some_and(|s| s == "codex")
                    && command.get(1).is_some_and(|s| s == "app-server")
                {
                    self.isolation
                        .mcp_startup(
                            command,
                            Some(&self.home),
                            &spec.workspace.path,
                            &spec.excluded_env,
                            spec.create_cwd(),
                        )
                        .and_then(|command| {
                            transport.launch(
                                command,
                                std::path::Path::new("/"),
                                environment,
                                &profile,
                                None,
                                false,
                            )
                        })
                } else {
                    transport.launch(
                        guarded(command),
                        &spec.workspace.path,
                        environment,
                        &profile,
                        None,
                        spec.create_cwd(),
                    )
                }
            }
            "ssh" => {
                let transport = SshTransport {
                    machine: spec.machine.clone(),
                    excluded_env: spec.excluded_env.clone(),
                    control_directory: self.ssh_control_directory.clone(),
                };
                if spec.confined() {
                    self.isolation.launch_remote(
                        &transport,
                        command,
                        &spec.workspace.path.to_string_lossy(),
                        environment,
                        spec.create_cwd(),
                    )
                } else if command.first().is_some_and(|s| s == "codex")
                    && command.get(1).is_some_and(|s| s == "app-server")
                {
                    self.isolation
                        .mcp_startup(
                            command,
                            None,
                            &spec.workspace.path,
                            &spec.excluded_env,
                            spec.create_cwd(),
                        )
                        .and_then(|command| {
                            transport.launch(
                                command,
                                "/",
                                environment,
                                &profile,
                                LaunchOptions::default(),
                            )
                        })
                } else {
                    transport.launch(
                        guarded(command),
                        &spec.workspace.path.to_string_lossy(),
                        environment,
                        &profile,
                        LaunchOptions {
                            create: spec.create_cwd(),
                            ..LaunchOptions::default()
                        },
                    )
                }
            }
            _ => return Err(failure(Failure::Refusal, "transport_unavailable")),
        };
        launch
            .and_then(|mut launch| {
                if native_available {
                    // Outside the existing startup/isolation helper, after Python activation:
                    // the Rust broker consumes the grant, then execs that same guarded launch.
                    let executable = crate::overleaf::worker::server(&self.native_config, &spec)
                        .expect("authorized native server")
                        .command;
                    let mut prefix = vec![
                        executable,
                        "overleaf-run".into(),
                        "--workspace".into(),
                        spec.workspace.path.to_string_lossy().into_owned(),
                        "--worker".into(),
                        spec.worker_id.clone(),
                        "--channel".into(),
                        spec.native_channel.clone().expect("admitted channel"),
                        "--project".into(),
                        spec.thread_project
                            .clone()
                            .unwrap_or_else(|| "unbound".into()),
                        "--".into(),
                    ];
                    if spec.machine.transport == "local" {
                        prefix.extend(launch.argv);
                        launch.argv = prefix;
                    } else {
                        let script = launch.argv.last_mut().context("missing SSH command")?;
                        prefix.extend(["/bin/sh".into(), "-c".into(), script.clone()]);
                        *script = crate::exec::shell::join(&prefix);
                    }
                }
                let mut launch = crate::exec::python::activate(
                    launch,
                    &spec.machine.transport,
                    &spec.python_env,
                    Some(&self.home),
                )?;
                if spec.machine.transport == "ssh" {
                    let names = spec
                        .mcp_servers
                        .iter()
                        .flat_map(|s| s.env_vars.iter().cloned())
                        .collect::<Vec<_>>();
                    crate::exec::credentials::forward(launch, &spec.excluded_env, &names)
                } else {
                    launch.env.extend(local_scholar);
                    Ok(launch)
                }
            })
            .map_err(|_| failure(Failure::Refusal, "backend_launch_configuration_failed"))
    }
}
