//! Candidate daemon composition. Active CLI execution requires an owner
//! deployment record and fresh read-only startup diagnostics.
pub mod composition;
mod jira;
pub mod lark;
pub mod log;
pub mod probe;
use crate::{
    config::Config,
    control::{
        api::Api,
        server::{Access, Options, Server},
        Backend,
    },
    core::{
        delivery::AdapterFuture,
        parent::{Parent, ParentFailure, ParentRequest},
        time::{RandomIds, SystemClock},
        worker::{Failure as WorkerFailureKind, WorkerFailure, WorkerRecord},
    },
    slack::socket,
    store::{Shared, Store},
    threads::service::{self, Failure, Lifecycle},
    workers::protocol::{Factory, Worker, WorkerSpec},
};
use anyhow::{bail, Result};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::watch;

/// Owner/capability authority comes from trusted construction, never model or
/// HTTP request data. The service owns this object throughout cancellation.
pub struct ControlServer {
    config: Arc<Config>,
    backend: Arc<dyn Backend>,
    access: Option<Access>,
    options: Options,
    server: Option<Server>,
}
impl ControlServer {
    pub fn new(
        config: Arc<Config>,
        backend: Arc<dyn Backend>,
        access: Access,
        options: Options,
    ) -> Self {
        Self {
            config,
            backend,
            access: Some(access),
            options,
            server: None,
        }
    }
}
impl Lifecycle for ControlServer {
    fn start(&mut self) -> AdapterFuture<'_, Result<Option<PathBuf>, Failure>> {
        Box::pin(async move {
            let access = self.access.take().ok_or(Failure::HostService)?;
            self.server = Some(
                Server::bind(
                    &self.config,
                    self.backend.clone(),
                    access,
                    self.options.clone(),
                )
                .await
                .map_err(|_| Failure::HostService)?,
            );
            Ok(Some(self.config.state.control_socket.clone()))
        })
    }
    fn stop(&mut self) -> AdapterFuture<'_, Result<(), Failure>> {
        Box::pin(async move {
            if let Some(server) = self.server.take() {
                server.close().await.map_err(|_| Failure::HostService)?;
            }
            Ok(())
        })
    }
    fn failed(&self) -> AdapterFuture<'_, ()> {
        Box::pin(async move {
            if let Some(server) = &self.server {
                server.wait_stopped().await;
            }
        })
    }
}

/// Private, non-Debug credential holder. Reading credentials precedes opening
/// the state database, and errors identify settings without exposing values.
pub enum Credentials {
    Slack { app: String, user: String },
    Lark { secret: String },
}
impl Credentials {
    pub fn read(config: &Config, env: impl Fn(&str) -> Option<String>) -> Result<Self> {
        Self::from_store(config, env, &crate::secrets::NativeStore)
    }

    pub fn from_store(
        config: &Config,
        env: impl Fn(&str) -> Option<String>,
        store: &dyn fridica_core::secret::SecretStore,
    ) -> Result<Self> {
        if let Some(lark) = &config.lark {
            let secret = crate::lark::secret_from_store(lark, env, store)?;
            return Ok(Self::Lark { secret });
        }
        let read = |name: &str,
                    reference: Option<&fridica_core::secret::KeyringRef>,
                    prefix: &str|
         -> Result<String> {
            let value = env(name);
            let token = crate::secrets::resolve(
                store,
                name,
                value.as_deref().map(std::ffi::OsStr::new),
                reference,
            )?;
            if !token.starts_with(prefix)
                || token.len() <= prefix.len()
                || !token.bytes().all(|b| b.is_ascii_graphic())
            {
                bail!("{name} must contain a valid Slack {prefix} token");
            }
            Ok(token)
        };
        Ok(Self::Slack {
            app: read(
                &config.slack.app_token_env,
                config.slack.app_token.as_ref(),
                "xapp-",
            )?,
            user: read(
                &config.slack.user_token_env,
                config.slack.user_token.as_ref(),
                "xoxp-",
            )?,
        })
    }
}

// In addition to Runtime's observe-only gates, the observer has no model or
// worker launch adapter. A regression cannot accidentally start a CLI backend.
struct Disabled;
impl Parent for Disabled {
    fn decide(&self, _: ParentRequest) -> AdapterFuture<'_, Result<Value, ParentFailure>> {
        Box::pin(async {
            Err(ParentFailure {
                code: "observe_only".into(),
            })
        })
    }
}
impl Factory for Disabled {
    fn instructions(&self, _: &Config, _: &WorkerRecord) -> Result<String> {
        bail!("observe-only worker execution is disabled")
    }
    fn create(&self, _: WorkerSpec) -> Result<Arc<dyn Worker>, WorkerFailure> {
        Err(WorkerFailure {
            kind: WorkerFailureKind::Refusal,
            code: "observe_only".into(),
            backend_session_id: String::new(),
        })
    }
}

/// Operates only on a fresh/v6 database; Store rejects legacy schemas and holds
/// the database lock. This does not migrate or launch an active worker runtime.
pub async fn observe(
    config: Config,
    credentials: Credentials,
    stop: watch::Receiver<bool>,
) -> Result<()> {
    run(
        config,
        credentials,
        stop,
        None,
        crate::config::LoadContext::current()?,
    )
    .await
}

/// Active host wiring for the candidate; the CLI validates deployment authority.
/// Each invocation reruns preparation before database recovery or service I/O.
pub async fn active(
    config: Config,
    context: crate::config::LoadContext,
    environment: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
    credentials: Credentials,
    stop: watch::Receiver<bool>,
) -> Result<()> {
    log::line(
        "INFO",
        "fridica",
        "checking machines, backends and credentials",
    );
    let report = crate::doctor::readiness::check(
        &config,
        &context,
        environment.clone(),
        Duration::from_secs(30),
        stop.clone(),
    )
    .await?;
    if report.cancelled {
        return Ok(());
    }
    if !report.startup_checks_passed {
        bail!("active startup readiness checks did not pass");
    }
    let diagnostics = crate::doctor::checks::run(
        &config.path,
        &context,
        environment.clone(),
        Duration::from_secs(30),
        stop.clone(),
    )
    .await?;
    if diagnostics.cancelled {
        return Ok(());
    }
    if !diagnostics.passed() {
        let failures = diagnostics
            .checks
            .iter()
            .filter(|c| c.status == crate::doctor::checks::Status::Fail)
            .map(|c| c.text())
            .collect::<Vec<_>>()
            .join("\n");
        bail!("active startup doctor checks did not pass\n{failures}");
    }
    if crate::config::load(&config.path, &context)?.fingerprint != config.fingerprint {
        bail!("configuration changed during active startup checks; restart validation");
    }
    // Private housekeeping is provisioned only after read-only checks succeed.
    use std::os::unix::fs::PermissionsExt;
    let temporary = tempfile::Builder::new()
        .prefix("fridica-parent-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let ssh = crate::exec::ssh::control_directory(context.runtime_dir.as_deref(), context.uid)?;
    if *stop.borrow() {
        return Ok(());
    }
    let result = run(
        config,
        credentials,
        stop,
        Some(composition::Host {
            home: context.home.clone(),
            environment,
            ssh_control_directory: ssh,
            parent_temporary_root: temporary.path().to_owned(),
        }),
        context,
    )
    .await;
    drop(temporary);
    result
}

async fn run(
    config: Config,
    credentials: Credentials,
    stop: watch::Receiver<bool>,
    host: Option<composition::Host>,
    context: crate::config::LoadContext,
) -> Result<()> {
    if *stop.borrow() {
        return Ok(());
    }
    let (app, user) = match credentials {
        Credentials::Lark { secret } => return lark::run(config, secret, stop, host).await,
        Credentials::Slack { app, user } => (app, user),
    };
    let config = Arc::new(config);
    let store = Store::open(config.state.path.clone()).await?;
    let shared: Shared = Arc::new(store.clone());
    let (finished, following) = watch::channel(false);
    let clock = Arc::new(SystemClock);
    let web = Arc::new(crate::slack::web::SlackClient::from(
        crate::slack::web::client(
            &config,
            shared.clone(),
            clock.clone(),
            user,
            Duration::from_secs(30),
        )?,
    ));
    let follower = tokio::spawn(log::follow(
        shared.clone(),
        config.slack.clone(),
        Some(web.clone()),
        following,
    ));
    let (watch_stop, watching) = watch::channel(false);
    let mut watcher = None;
    let mode = if let Some(mut host) = host {
        jira::provision(&config, &mut host.environment).await;
        // The board watcher is housekeeping: without it the daemon still runs.
        let variable = |name: &str| host.environment.get(std::ffi::OsStr::new(name)).cloned();
        let email = variable(fridica_agent::jira::EMAIL_ENV)
            .and_then(|v| v.into_string().ok())
            .unwrap_or_default();
        match crate::watch::system(
            config.clone(),
            shared.clone(),
            clock.clone(),
            variable(crate::config::jira::TOKEN_ENV),
            email,
        )
        .await
        {
            Ok(Some(found)) => watcher = Some(tokio::spawn(found.run(watching))),
            Ok(None) => {}
            Err(_) => log::line(
                "WARNING",
                "watch",
                "The Jira board watcher is off: the Jira credential could not be read.",
            ),
        }
        composition::Mode::Active(Box::new(composition::Execution::system(
            &config,
            shared,
            clock.clone(),
            host,
        )?))
    } else {
        composition::Mode::ObserveOnly
    };
    let runtime = composition::start(config.clone(), store, web, clock, Arc::new(RandomIds), mode)
        .await?
        .with_configuration_context(context);
    let service =
        runtime.slack_service(app, socket::Options::default(), service::Options::default())?;
    let controls = ControlServer::new(
        config,
        Arc::new(Api::new(service.runtime())),
        Access::OwnerPeer,
        Options::default(),
    );
    let result = service.run_with_lifecycle(stop, controls).await;
    watch_stop.send_replace(true);
    if let Some(watcher) = watcher {
        watcher.abort();
        let _ = watcher.await;
    }
    // Let the log print the final shutdown events before returning.
    finished.send_replace(true);
    let _ = follower.await;
    result?;
    Ok(())
}
