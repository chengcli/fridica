use super::Service::{Scholar, Zotero};
use crate::{
    config::{loader, Config, LoadContext},
    workers::{
        launcher::{Launcher, SystemLauncher},
        protocol::WorkerSpec,
    },
};
use std::{ffi::OsStr, os::unix::fs::PermissionsExt, path::Path};

fn config(base: &Path, settings: &str) -> anyhow::Result<Config> {
    for name in ["home", "project", "private"] {
        std::fs::create_dir_all(base.join(name))?;
    }
    loader::parse(
        &format!(
            r#"
[owner]
slack_user = "UOWNER"
[slack]
workspace = "TTEAM"
channels = ["CROOM"]
[machines.local.policy]
mode = "write"
network = ["*"]
gpu_confine = false
[machines.local.workspaces]
project = "project"
[machines.remote]
host = "fixture"
[machines.remote.policy]
mode = "write"
network = ["*"]
gpu_confine = false
[machines.remote.workspaces]
project = "/project"
[state]
path = "private/db"
control_socket = "private/control.sock"
{settings}"#
        ),
        &base.join("config.toml"),
        &LoadContext {
            home: base.join("home"),
            runtime_dir: None,
            uid: users::get_current_uid(),
            protected: vec![],
        },
    )
}

#[test]
fn libraries_are_opt_in_and_require_unrestricted_network() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), "").unwrap();
    let mut policy = cfg.machines.get("local").unwrap().workspaces[0]
        .policy
        .clone();
    for service in [Scholar, Zotero] {
        assert!(!service.available(&cfg, "local", &policy));
    }
    assert!(config(dir.path(), "[scholar]\ntoken='secret'").is_err());
    assert!(config(dir.path(), "[zotero]\ncommand='other'").is_err());
    cfg.scholar.enabled = true;
    cfg.zotero.enabled = true;
    for service in [Scholar, Zotero] {
        assert!(!service.available(&cfg, "missing", &policy));
        assert!(service.available(&cfg, "remote", &policy));
    }
    policy.fetch_repos.push("owner/repo".into());
    for service in [Scholar, Zotero] {
        assert!(!service.available(&cfg, "local", &policy));
    }
    policy.fetch_repos.clear();
    for network in [vec![], vec!["api.crossref.org".into()]] {
        policy.network = network;
        for service in [Scholar, Zotero] {
            assert!(!service.available(&cfg, "local", &policy));
        }
    }
}

#[test]
fn library_writes_require_opt_in_owner_thread_and_writable_policy() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(
        dir.path(),
        "[scholar]\nenabled=true\n[zotero]\nenabled=true",
    )
    .unwrap();
    let mut policy = cfg.machines.get("local").unwrap().workspaces[0]
        .policy
        .clone();
    assert!(Scholar
        .server(&cfg, "local", &policy)
        .unwrap()
        .args
        .is_empty());
    assert_eq!(
        Zotero.server(&cfg, "local", &policy).unwrap().args,
        ["zotero-mcp", "--read-only"]
    );
    cfg.scholar.allow_suggestions = true;
    cfg.scholar.semantic = true;
    cfg.zotero.allow_imports = true;
    for (mode, owner, writable) in [
        ("read-only", true, false),
        ("write", false, false),
        ("write", true, true),
        ("full", false, false),
        ("full", true, true),
    ] {
        policy.mode = mode.into();
        let scholar = Scholar
            .server_for_thread(&cfg, "local", &policy, None, owner)
            .unwrap();
        let zotero = Zotero
            .server_for_thread(&cfg, "local", &policy, None, owner)
            .unwrap();
        for server in [&scholar, &zotero] {
            let rule = super::library_permissions(server).unwrap();
            assert_eq!(rule.contains("read-only"), !writable);
            assert_eq!(rule.contains("only through"), writable);
        }
        assert!(!scholar.auto_approve && !zotero.auto_approve);
        assert_eq!(scholar.command, "fridica-scholar-mcp");
        assert_eq!(
            scholar.env_vars,
            [
                "SCHOLAR_URL",
                "SCHOLAR_AGENT_TOKEN",
                "SCHOLAR_CONTENT_TOKEN"
            ]
        );
        assert!(zotero.env_vars.is_empty());
        if writable {
            assert_eq!(scholar.args, ["--allow-suggestions", "--semantic"]);
            assert_eq!(zotero.args, ["zotero-mcp"]);
        } else {
            assert_eq!(scholar.args, ["--semantic"]);
            assert_eq!(zotero.args, ["zotero-mcp", "--read-only"]);
        }
    }
}

#[test]
fn scholar_credentials_are_target_local_and_scoped_to_requested_tools() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let keys = [
        "SCHOLAR_URL",
        "SCHOLAR_AGENT_TOKEN",
        "SCHOLAR_CONTENT_TOKEN",
        "SCHOLAR_TOKEN",
        "SCHOLAR_DATABASE_URL",
        "SCHOLAR_WORKER_TOKEN",
        "SCHOLAR_CONTENT_GRANTS",
        "SCHOLAR_OPENALEX_API_KEY",
    ];
    for (enabled, semantic) in [(false, false), (true, false), (true, true)] {
        let cfg = config(
            dir.path(),
            &format!("[scholar]\nenabled={enabled}\nsemantic={semantic}"),
        )
        .unwrap();
        let mut launcher = SystemLauncher::from_config(
            &cfg,
            dir.path().join("home"),
            keys.map(|k| (k.into(), "private-local-value".into()))
                .into(),
            dir.path().to_owned(),
        )
        .unwrap();
        for name in ["local", "remote"] {
            let m = cfg.machines.get(name).unwrap();
            let mut spec: WorkerSpec = serde_json::from_value(serde_json::json!({
                "worker_id":"w", "machine":m, "workspace":m.workspaces[0],
                "backend":"claude", "instructions":"", "model":"", "reasoning_effort":"",
                "job_timeout":30, "idle_timeout":30, "excluded_env":[], "slot":0
            }))
            .unwrap();
            spec.mcp_servers
                .extend(Scholar.server(&cfg, name, &spec.workspace.policy));
            let launch = launcher.launch(&spec, vec!["claude".into()]).unwrap();
            let script = launch.argv.join(" ");
            assert!(!script.contains("private-local-value"));
            for key in keys {
                let requested = match key {
                    "SCHOLAR_URL" | "SCHOLAR_AGENT_TOKEN" => enabled,
                    "SCHOLAR_CONTENT_TOKEN" => semantic,
                    _ => false,
                };
                assert_eq!(
                    launch.env.contains_key(OsStr::new(key)),
                    name == "local" && requested,
                    "{key}"
                );
                // The command guard also strips ambient target credentials after activation.
                assert_eq!(script.contains(key), !requested, "{name}: {key}");
            }
            if name == "local" && semantic {
                spec.excluded_env.push("SCHOLAR_AGENT_TOKEN".into());
                launcher
                    .environment
                    .insert("SCHOLAR_CONTENT_TOKEN".into(), "xoxp-private".into());
                let launch = launcher.launch(&spec, vec!["claude".into()]).unwrap();
                assert!(!launch.env.contains_key(OsStr::new("SCHOLAR_AGENT_TOKEN")));
                assert!(!launch.env.contains_key(OsStr::new("SCHOLAR_CONTENT_TOKEN")));
            }
        }
    }
}
