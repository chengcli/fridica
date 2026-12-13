//! Host lifecycle for Lark. The SQLite runtime remains the sole owner of jobs
//! and outgoing messages; reconnects only replace the event transport.
use crate::lark::{self, client::Client};
use crate::{
    config::Config,
    control::{
        api::Api,
        server::{Access, Options},
    },
    core::{
        store::{RuntimeStart, Store as _},
        time::{Clock, RandomIds, SystemClock},
    },
    daemon::{composition, ControlServer},
    store::{Shared, Store},
    threads::service::Lifecycle,
};
use anyhow::{Context, Result};
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;

pub async fn run(
    config: Config,
    secret: String,
    mut stop: watch::Receiver<bool>,
    host: Option<composition::Host>,
) -> Result<()> {
    let client = Arc::new(Client::new(
        config.lark.clone().context("missing Lark settings")?,
        secret,
    )?);
    tokio::select! {
        _ = crate::slack::socket::stopped(&mut stop) => return Ok(()),
        result = client.validate() => result?,
    }
    let config = Arc::new(config);
    let store = Store::open(config.state.path.clone()).await?;
    let shared: Shared = Arc::new(store.clone());
    let clock = Arc::new(SystemClock);
    let mode = match host {
        Some(host) => composition::Mode::Active(Box::new(composition::Execution::system(
            &config,
            shared.clone(),
            clock.clone(),
            host,
        )?)),
        None => composition::Mode::ObserveOnly,
    };
    let runtime = Arc::new(
        composition::start(
            config.clone(),
            store,
            client.clone(),
            clock.clone(),
            Arc::new(RandomIds),
            mode,
        )
        .await?,
    );
    let started = clock.now();
    let start = RuntimeStart {
        pid: std::process::id(),
        started_at: started,
        observe_only: runtime.observe_only(),
        config_fingerprint: config.fingerprint.clone(),
    };
    shared
        .transact(move |u| {
            u.start_runtime(&start)?;
            u.record("lark_start", started, "{}", true)?;
            Ok(())
        })
        .await?;
    let mut controls = ControlServer::new(
        config,
        Arc::new(Api::new(runtime.clone())),
        Access::OwnerPeer,
        Options::default(),
    );
    let result: Result<()> = async {
        if let Some(path) = controls.start().await? {
            shared
                .transact(move |u| u.advertise_control(&path.to_string_lossy()))
                .await?;
        }
        let receiving = async {
            let mut delay = 1;
            loop {
                // Do not log transport URLs (the discovery URL includes tokens)
                // or external error bodies. The durable event only names failure.
                let _ = lark::receive(&client, &runtime).await;
                let now = clock.now();
                shared
                    .transact(move |u| {
                        u.keep_socket_status("reconnecting")?;
                        u.note("lark_reconnecting", "{}", now)
                    })
                    .await?;
                eprintln!("WARN lark: connection lost; reconnecting in {delay}s");
                tokio::time::sleep(Duration::from_secs(delay)).await;
                delay = (delay * 2).min(60);
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };
        let working = async {
            loop {
                runtime.pass().await?;
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };
        let heartbeat = async {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let now = clock.now();
                shared.transact(move |u| u.heartbeat(now)).await?;
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        };
        let history = async {
            if !runtime
                .config()
                .lark
                .as_ref()
                .is_some_and(|s| s.history_enabled)
            {
                std::future::pending::<()>().await;
            }
            loop {
                if lark::catchup::run(&client, &runtime, started)
                    .await
                    .is_err()
                {
                    eprintln!(
                        "WARN lark: history refresh incomplete; failed chats will retry from their saved watermarks"
                    );
                }
                tokio::time::sleep(Duration::from_secs(300)).await;
            }
        };
        tokio::select! {
            _ = crate::slack::socket::stopped(&mut stop) => Ok(()),
            _ = controls.failed() => anyhow::bail!("Lark control server stopped"),
            result = receiving => result,
            result = working => result,
            result = heartbeat => result,
            _ = history => Ok(()),
        }
    }
    .await;
    // Stop controls before closing workers, even after partial startup/failure.
    let controls_closed = controls.stop().await;
    let workers_closed = runtime.close().await;
    let now = clock.now();
    let stopped = shared
        .transact(move |u| {
            u.advertise_control("")?;
            u.stop_runtime(now)
        })
        .await;
    result?;
    controls_closed?;
    workers_closed?;
    stopped?;
    Ok(())
}
