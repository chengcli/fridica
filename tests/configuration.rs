use fridica::config::{self, loader, LoadContext};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn context(root: &Path) -> LoadContext {
    LoadContext {
        home: root.join("home"),
        runtime_dir: None,
        uid: 123,
        protected: vec![],
    }
}
fn setup(root: &Path) {
    for name in ["project", "etc", "home"] {
        std::fs::create_dir_all(root.join(name)).unwrap();
    }
    std::fs::write(root.join("etc/contract-custom.md"), "Fixture contract\n").unwrap();
}
fn normalize(v: &mut Value, root: &Path, home: &Path) {
    match v {
        Value::Object(m) => {
            m.remove("attention");
            m.remove("fingerprint");
            for v in m.values_mut() {
                normalize(v, root, home);
            }
        }
        Value::Array(a) => {
            for v in a {
                normalize(v, root, home);
            }
        }
        Value::String(s) => {
            *s = s
                .replace(home.to_str().unwrap(), "__HOME__")
                .replace(root.to_str().unwrap(), "__ROOT__");
        }
        // Python numeric equality does not distinguish a resource's 128 from 128.0.
        Value::Number(n) => {
            *n = serde_json::Number::from_f64(n.as_f64().unwrap()).unwrap();
        }
        _ => {}
    }
}
#[test]
fn frozen_configuration_resolution_and_validation_match() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("corpus/config.json")).unwrap();
    let directory = tempfile::Builder::new()
        .prefix("fc-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().canonicalize().unwrap();
    setup(&root);
    let context = context(&root);
    for case in cases {
        let source = case["source"]
            .as_str()
            .unwrap()
            .replace("__ROOT__", root.to_str().unwrap());
        let path = root.join("etc/config.toml");
        std::fs::write(&path, &source).unwrap();
        let actual = config::load(&path, &context);
        if case["error"] == true {
            assert!(actual.is_err(), "accepted invalid fixture {}", case["id"]);
            continue;
        }
        let actual = actual.unwrap_or_else(|e| panic!("{}: {e:#}", case["id"]));
        assert_eq!(
            actual.fingerprint,
            format!("{:x}", Sha256::digest(source.as_bytes()))
        );
        let mut actual = serde_json::to_value(actual).unwrap();
        let mut expected = case["expected"].clone();
        normalize(&mut actual, &root, &context.home);
        normalize(&mut expected, &root, &context.home);
        assert_eq!(actual, expected, "fixture {}", case["id"]);
    }
}
fn basic(root: &Path) -> String {
    format!("[owner]\nslack_user='UOWNER'\n[slack]\nworkspace='TTEAM'\nchannels=['CROOM']\n[machines.local.workspaces]\nproject='{}'\n[state]\npath='{}'\n",root.join("project").display(),root.join("db").display())
}

#[test]
fn jira_story_points_inherit_defaults_for_missing_tables_and_individual_fields() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("project")).unwrap();
    let parse = |extra: &str| {
        let source = format!("{}\n[jira]\nenabled = true\n{extra}", basic(root));
        loader::parse(&source, &root.join("config.toml"), &context(root))
            .map(|config| config.jira.story_points)
    };
    let defaults = parse("").unwrap();
    assert_eq!(defaults.site, "https://fridica.atlassian.net");
    assert_eq!(defaults.project, "CANOE");
    assert_eq!(defaults.estimate, "customfield_10016");
    assert_eq!(defaults.actual, "Actual Story Points");
    assert_eq!(parse("[jira.story_points]").unwrap(), defaults);

    let mut expected = defaults;
    expected.actual = "customfield_10123".into();
    assert_eq!(
        parse("[jira.story_points]\nactual='customfield_10123'").unwrap(),
        expected
    );
    assert!(parse("[jira.story_points]\nactual='customfield_10016'").is_err());
    assert!(parse("[jira.story_points]\nestimate='summary'").is_err());
    assert!(parse("[jira.story_points]\nproject='bad key'").is_err());
    assert!(parse("[jira.story_points]\nunknown=true").is_err());
}

#[test]
fn workers_settings_default_to_the_parents_and_bound_the_compaction_size() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    setup(&root);
    let source = basic(&root);
    let parse = |section: &str| {
        let source = format!("{source}\n{section}");
        loader::parse(&source, &root.join("config.toml"), &context(&root))
    };
    let workers = parse("").unwrap().workers;
    assert_eq!(
        (workers.model.as_str(), workers.compact_tokens),
        ("", 0),
        "nothing changes without the section"
    );
    for bad in [
        "compact_tokens=99999",
        "compact_tokens=1000001",
        "compact_tokens=-1",
        "reasoning_effort='extreme'",
        "tokens=1",
    ] {
        assert!(parse(&format!("[workers]\n{bad}")).is_err(), "{bad}");
    }
    let workers = parse("[workers]\nmodel='sonnet'\ncompact_tokens=200000")
        .unwrap()
        .workers;
    assert_eq!(
        (workers.model.as_str(), workers.compact_tokens),
        ("sonnet", 200_000)
    );
}

#[test]
fn detached_runs_are_off_by_default_and_need_a_confined_local_workspace() {
    use fridica::config::detached::available;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    setup(&root);
    let source = basic(&root);
    let parse = |section: &str| {
        let source = format!("{source}\n{section}");
        loader::parse(&source, &root.join("config.toml"), &context(&root))
    };
    assert!(!parse("").unwrap().detached.enabled());
    for bad in ["max_hours=-1", "max_hours=nan", "max_hours=1e9", "hours=1"] {
        assert!(parse(&format!("[detached]\n{bad}")).is_err(), "{bad}");
    }
    let config = parse("[detached]\nmax_hours=24").unwrap();
    let machine = &config.machines.machines[0];
    let mut policy = machine.workspaces[0].policy.clone();
    policy.mode = "write".into();
    policy.gpu_confine = Some(true);
    assert!(available(&config, &machine.name, &policy));
    assert!(!available(&config, "elsewhere", &policy));
    assert!(!available(&parse("").unwrap(), &machine.name, &policy));
    policy.gpu_confine = Some(false);
    assert!(!available(&config, &machine.name, &policy));
}

#[test]
fn registered_launches_need_an_exact_program_and_hash() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    setup(&root);
    let source = basic(&root);
    let parse = |section: &str| {
        let source = format!("{source}\n{section}");
        loader::parse(&source, &root.join("config.toml"), &context(&root))
    };
    let hash = "a".repeat(64);
    assert!(parse("").unwrap().launches.is_empty());
    let good = format!("[launches.nightly]\nargv=['/opt/start', '--all']\nsha256='{hash}'");
    let launches = parse(&good).unwrap().launches;
    assert_eq!(launches["nightly"].argv, ["/opt/start", "--all"]);
    assert_eq!(launches["nightly"].confirm_seconds, 300.);
    for (old, new) in [
        ("nightly", "'../nightly'"),
        ("'/opt/start'", "'start'"),
        ("['/opt/start', '--all']", "[]"),
        (hash.as_str(), "abc"),
    ] {
        assert!(parse(&good.replace(old, new)).is_err(), "{new}");
    }
    for extra in [
        "shell=true",
        "cwd='relative'",
        "confirm_seconds=0",
        "confirm_seconds=1e9",
    ] {
        assert!(parse(&format!("{good}\n{extra}")).is_err(), "{extra}");
    }
    assert!(parse("[launches.nightly]\nargv=['/opt/start']").is_err());
}

#[test]
fn ruling_account_ids_are_optional_as_a_pair_and_validated() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("project")).unwrap();
    let parse = |extra: &str| {
        let source = format!("{}\n[jira]\nenabled = true\n{extra}", basic(root));
        loader::parse(&source, &root.join("config.toml"), &context(root))
            .map(|config| config.jira.watch.rulings)
    };
    assert!(parse("").unwrap().is_none());
    let section = "[jira.watch.rulings]\npi_account_id='123:abcd-22'";
    assert!(parse(section).is_err());
    assert!(parse(&format!("{section}\nsuggestion_account_id='Display Name'")).is_err());
    assert_eq!(
        parse(&format!("{section}\nsuggestion_account_id='bot'"))
            .unwrap()
            .unwrap()
            .pi_account_id,
        "123:abcd-22"
    );
}

#[test]
fn jira_bot_table_requires_distinct_site_scoped_custom_fields() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("project")).unwrap();
    let source = format!("{}\n[jira]\nenabled = true\n", basic(root));
    let parse = |s: &str| loader::parse(s, &root.join("config.toml"), &context(root));
    assert!(parse(&source).unwrap().jira.bot_table.is_none());
    let configured = format!(
        "{source}
[jira.bot_table]
site='https://example.atlassian.net'
project='OPS'
bot='customfield_10101'
pull_request='customfield_10102'
progress='customfield_10103'
reported_at='customfield_10104'"
    );
    let mapped = format!(
        "{configured}
[jira.story_points]
site='https://example.atlassian.net'
project='OPS'
estimate='customfield_10201'
actual='customfield_10202'"
    );
    assert_eq!(
        parse(&mapped).unwrap().jira.story_points.actual,
        "customfield_10202"
    );
    for invalid in ["customfield_10201", "customfield_10101", "summary"] {
        assert!(parse(&mapped.replace("customfield_10202", invalid)).is_err());
    }
    let fields = parse(&configured).unwrap().jira.bot_table.unwrap();
    assert_eq!(fields.reported_at, "customfield_10104");
    for (old, invalid) in [
        ("customfield_10104", "customfield_10101"),
        ("customfield_10103", "assignee"),
        ("example.atlassian.net", "example.atlassian.net/other"),
    ] {
        assert!(parse(&configured.replace(old, invalid)).is_err());
    }
}
#[test]
fn v6_attention_defaults_and_legacy_overrides_do_not_mutate_configuration() {
    let dir = tempfile::Builder::new()
        .prefix("fc-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = dir.path();
    setup(root);
    let context = context(root);
    let path = root.join("etc/config.toml");
    let source = format!(
        "{}\n[limits]\nmax_wait_replies=9\nmax_no_progress=2\n",
        basic(root)
    );
    std::fs::write(&path, &source).unwrap();
    let config = config::load(&path, &context).unwrap();
    assert_eq!(
        (
            config.attention.streak_signal,
            config.attention.max_echo_replies_per_hour,
            config.attention.max_replies_per_hour
        ),
        (2, 10, 20)
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    let explicit = format!("{source}\n[attention]\nstreak_signal=7\nmention_grace=60\n");
    assert_eq!(
        loader::parse(&explicit, &path, &context)
            .unwrap()
            .attention
            .streak_signal,
        7
    );
    for invalid in [
        "mention_grace=0",
        "max_replies_per_hour=0",
        "streak_signal=true",
        "surprise=3",
    ] {
        assert!(loader::parse(
            &format!("{source}\n[attention]\n{invalid}"),
            &path,
            &context
        )
        .is_err());
    }
}
#[test]
fn paths_protect_state_control_rules_and_executables_including_unicode_aliases() {
    let dir = tempfile::Builder::new()
        .prefix("fc-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = dir.path();
    setup(root);
    let mut context = context(root);
    let path = root.join("etc/config.toml");
    let source = basic(root);
    context.protected.push(root.join("project/fridica"));
    assert!(loader::parse(&source, &path, &context)
        .unwrap_err()
        .to_string()
        .contains("inside writable"));
    context.protected.clear();
    let socket = format!(
        "{source}control_socket='{}'\n",
        root.join("project/control.sock").display()
    );
    assert!(loader::parse(&socket, &path, &context)
        .unwrap_err()
        .to_string()
        .contains("control_socket must be outside"));
    assert!(loader::parse(&source, &root.join("project/config.toml"), &context).is_err());
    std::fs::create_dir(root.join("Straße")).unwrap();
    let folded = source
        .replace(
            root.join("project").to_str().unwrap(),
            root.join("Straße").to_str().unwrap(),
        )
        .replace(
            root.join("db").to_str().unwrap(),
            root.join("STRASSE/db").to_str().unwrap(),
        );
    assert!(loader::parse(&folded, &path, &context)
        .unwrap_err()
        .to_string()
        .contains("state.path must be outside"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("project"), root.join("alias")).unwrap();
        let symlinked = source.replace(
            root.join("db").to_str().unwrap(),
            root.join("alias/db").to_str().unwrap(),
        );
        assert!(loader::parse(&symlinked, &path, &context).is_err());
    }
    let readonly = source.replace(
        &format!("project='{}'", root.join("project").display()),
        &format!(
            "project={{path='{}',policy={{mode='read-only'}}}}",
            root.join("project").display()
        ),
    );
    assert!(loader::parse(&readonly, &root.join("project/config.toml"), &context).is_ok());
}
#[test]
fn long_socket_paths_fall_back_and_token_validation_never_discloses_values() {
    let dir = tempfile::Builder::new()
        .prefix("fc-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = dir.path();
    setup(root);
    let context = context(root);
    let path = root.join("etc/config.toml");
    let source = basic(root).replace(
        root.join("db").to_str().unwrap(),
        root.join("x".repeat(110)).join("db").to_str().unwrap(),
    );
    let config = loader::parse(&source, &path, &context).unwrap();
    assert!(config.state.control_socket.starts_with("/tmp/fridica-123"));
    assert!(config.state.control_socket.as_os_str().len() <= 100);
    let error = config
        .validate_tokens(|name| {
            Some(
                if name == "SLACK_APP_TOKEN" {
                    "xapp-test"
                } else {
                    "secret-wrong-user-token"
                }
                .into(),
            )
        })
        .unwrap_err();
    assert!(error.to_string().contains("SLACK_USER_TOKEN"));
    assert!(!error.to_string().contains("secret-wrong"));
    config
        .validate_tokens(|name| {
            Some(
                if name == "SLACK_APP_TOKEN" {
                    "xapp-test"
                } else {
                    "xoxp-test"
                }
                .into(),
            )
        })
        .unwrap();
    let source = format!(
        "{source}control_socket='{}'",
        root.join("x".repeat(110)).display()
    );
    assert!(loader::parse(&source, &path, &context).is_err());
}
#[test]
fn paths_resolve_symlinks_before_parent_components() {
    let dir = tempfile::Builder::new()
        .prefix("fc-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = dir.path();
    setup(root);
    #[cfg(unix)]
    {
        std::fs::create_dir_all(root.join("real/deep")).unwrap();
        std::os::unix::fs::symlink(root.join("real/deep"), root.join("link")).unwrap();
        assert_eq!(
            loader::resolve_path(Path::new("link/../new/db"), root, &root.join("home")).unwrap(),
            root.canonicalize().unwrap().join("real/new/db")
        );
    }
    assert_eq!(
        loader::resolve_path(Path::new("~/new"), root, &root.join("home")).unwrap(),
        root.canonicalize().unwrap().join("home/new")
    );
    assert!(loader::resolve_path(&PathBuf::from(""), root, &root.join("home")).is_err());
}

#[test]
fn offline_cli_defaults_to_the_home_configuration_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = &dir.path().canonicalize().unwrap();
    setup(root);
    let default = root.join("home/.config/fridica/config.toml");
    std::fs::create_dir_all(default.parent().unwrap()).unwrap();
    std::fs::write(&default, basic(root)).unwrap();
    // Doctor's probes fail without backends (so it exits 1), but its report
    // still carries the loaded configuration.
    let check = |explicit: bool| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_fridica"));
        command
            .args(["doctor", "--local-slack", "--json", "--timeout", "1"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root.join("home"));
        if explicit {
            command.arg("--config").arg(&default);
        }
        let output = command.output().unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            report["configuration"]["fingerprint"].is_string(),
            "{report}"
        );
        report["configuration"]["fingerprint"].clone()
    };
    assert_eq!(check(false), check(true));
}
#[test]
fn offline_cli_checks_configuration_without_creating_state_or_reading_tokens() {
    let dir = tempfile::Builder::new()
        .prefix("fc-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = dir.path();
    setup(root);
    let path = root.join("etc/config.toml");
    std::fs::write(&path, basic(root)).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fridica"))
        .args([
            "doctor",
            "--local-slack",
            "--json",
            "--timeout",
            "1",
            "--config",
        ])
        .arg(&path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    let configuration = &result["configuration"];
    assert_eq!(configuration["machines"], serde_json::json!(["local"]));
    assert_eq!(configuration["default_machine"], "local");
    assert_eq!(configuration["attention"]["max_replies_per_hour"], 20);
    // Without tokens the token checks fail, but nothing was created or read.
    assert!(!root.join("db").exists());
    assert!(!root.join("control.sock").exists());
}

#[test]
fn named_user_home_paths_keep_python_expansion_semantics() {
    use users::os::unix::UserExt;
    let user = users::get_user_by_uid(users::get_current_uid()).unwrap();
    let path = PathBuf::from(format!(
        "~{}/fridica-test-nonexistent",
        user.name().to_str().unwrap()
    ));
    let actual = loader::resolve_path(&path, Path::new("/tmp"), Path::new("/not-used")).unwrap();
    let expected = loader::resolve_path(
        &user.home_dir().join("fridica-test-nonexistent"),
        Path::new("/tmp"),
        Path::new("/not-used"),
    )
    .unwrap();
    assert_eq!(actual, expected);
    assert!(loader::resolve_path(
        Path::new("~fridica-nonexistent-test-account-98765/x"),
        Path::new("/tmp"),
        Path::new("/not-used")
    )
    .is_err());
}

#[test]
fn path_comparison_covers_every_python_casefold_mapping() {
    let folds: Vec<Value> = serde_json::from_str(include_str!("corpus/path_folds.json")).unwrap();
    for row in folds {
        let input = row["input"].as_str().unwrap();
        assert_eq!(
            loader::casefold_path(Path::new(input)),
            PathBuf::from(row["expected"].as_str().unwrap()),
            "{input:?}"
        );
    }
    assert_eq!(
        loader::casefold_path(Path::new("/École/STRASSE")),
        loader::casefold_path(Path::new("/e\u{301}cole/Straße"))
    );
}

fn remote_machine() -> &'static str {
    "\n[machines.remote]\ntransport='ssh'\nhost='owner@target'\n[machines.remote.resources]\ngpus=[0]\n[machines.remote.policy]\ngpu_confine=true\n[machines.remote.workspaces]\nproject='~/project'\n"
}

#[test]
fn removed_isolation_settings_are_rejected_by_name_and_an_empty_table_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let root = &dir.path().canonicalize().unwrap();
    setup(root);
    let path = root.join("etc/config.toml");
    let base = format!("{}{}", basic(root), remote_machine());
    // Each former setting is refused by name; its value never reaches the error.
    for (fragment, key) in [
        (
            "[isolation]\nmcp_inventory_complete=true",
            "mcp_inventory_complete",
        ),
        (
            "[isolation]\nsettings_files=['~/private-secret.toml']",
            "settings_files",
        ),
        ("[isolation]\nmcp_aliases=['private-secret']", "mcp_aliases"),
        (
            "[isolation]\nmcp_urls=['http://private-secret/']",
            "mcp_urls",
        ),
        (
            "[isolation.remote.remote]\nhost='owner@target'\nmcp_inventory_complete=true",
            "remote",
        ),
        (
            "[isolation]\nprivate_files=['/private-secret']",
            "private_files",
        ),
    ] {
        let error =
            loader::parse(&format!("{base}\n{fragment}\n"), &path, &context(root)).unwrap_err();
        let error = format!("{error:#}");
        assert!(
            error.contains(&format!("isolation {key} was removed")),
            "{error}"
        );
        assert!(!error.contains("private-secret"), "{error}");
    }
    assert!(loader::parse(
        &format!("{base}\n[isolation]\nunknown=true\n"),
        &path,
        &context(root)
    )
    .is_err());
    // An empty table, which an older configuration may leave behind, is fine
    // and changes nothing.
    let parsed = loader::parse(&format!("{base}\n[isolation]\n"), &path, &context(root)).unwrap();
    assert!(parsed.isolation.is_empty());
    assert!(serde_json::to_value(&parsed)
        .unwrap()
        .get("isolation")
        .is_none());
    assert!(!root.join("db").exists());
}

#[test]
fn doctor_names_a_removed_isolation_setting_without_its_value() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    let path = root.join("etc/config.toml");
    std::fs::write(
        &path,
        format!(
            "{}{}\n[isolation]\nmcp_aliases=['private-secret']\n",
            basic(root),
            remote_machine()
        ),
    )
    .unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fridica"))
        .args([
            "doctor",
            "--local-slack",
            "--json",
            "--timeout",
            "1",
            "--config",
        ])
        .arg(&path)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let report: Value = serde_json::from_str(&text).unwrap();
    assert!(report.get("configuration").is_none(), "{text}");
    let detail = report["checks"][1]["detail"].as_str().unwrap();
    assert!(
        detail.contains("isolation mcp_aliases was removed"),
        "{detail}"
    );
    assert!(!text.contains("private-secret") && !text.contains("owner@target"));
    assert!(!root.join("db").exists());
    assert!(!root.join("home/.codex").exists());
}

#[test]
fn editor_preserves_comments_validates_and_refuses_external_edits() {
    use config::editor::Prepared;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path());
    let path = dir.path().join("etc/config.toml");
    let source = format!("# owner config\n{}\n[parent] # parent settings\nmodel = 'old' # keep inline\n# workload\n[limits]\nmax_jobs = 3 # capacity\n", basic(dir.path()));
    std::fs::write(&path, &source).unwrap();
    let ctx = context(dir.path());
    let current = config::load(&path, &ctx).unwrap();
    for (section, patch) in [
        ("limits", json!({"max_jobs":0})),
        ("limits", json!({"max_jobs":true})),
        ("limits", json!({"max_jobs":1.5})),
        ("limits", json!({"max_wait_replies":3})),
        ("parent", json!({"model":null})),
        ("parent", json!({"backend":"bogus"})),
        // Implicit machine backends must not change through a parent control.
        ("parent", json!({"backend":"codex"})),
        ("parent", json!({"timeout":1})),
        ("owner", json!({"profile":"new"})),
    ] {
        assert!(
            Prepared::new(&current, section, &patch, &ctx).is_err(),
            "{patch}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }
    let edit = Prepared::new(
        &current,
        "parent",
        &json!({"model":"new", "triage_model":"fast"}),
        &ctx,
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    edit.commit().unwrap();
    let changed = std::fs::read_to_string(&path).unwrap();
    for comment in [
        "# owner config",
        "# parent settings",
        "# keep inline",
        "# workload",
        "# capacity",
    ] {
        assert!(changed.contains(comment), "lost {comment}: {changed}");
    }
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let current = config::load(&path, &ctx).unwrap();
    assert_eq!(current.parent.model, "new");
    assert_eq!(current.parent.triage_model, "fast");
    let edit = Prepared::new(&current, "limits", &json!({"max_jobs":2}), &ctx).unwrap();
    std::fs::write(&path, format!("{changed}\n# concurrent owner edit\n")).unwrap();
    assert!(edit.commit().is_err());
    assert!(Prepared::new(&current, "limits", &json!({"max_jobs":2}), &ctx).is_err());
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .ends_with("# concurrent owner edit\n"));
    assert!(
        !std::fs::read_dir(path.parent().unwrap()).unwrap().any(|p| p
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".fridica-config-"))
    );
}

#[tokio::test]
async fn configuration_journal_recovers_both_sides_of_rename_and_blocks_conflicts() {
    use config::editor::Prepared;
    use fridica::store::configuration::pending;
    use fridica::{store::Store, threads::configuration as journal};
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path());
    let path = dir.path().join("etc/config.toml");
    std::fs::write(&path, basic(dir.path())).unwrap();
    let ctx = context(dir.path());
    let current = config::load(&path, &ctx).unwrap();
    let store = Store::open(dir.path().join("db")).await.unwrap();
    // Commit file, lose runtime acknowledgement, then restart with the new file.
    let edit = Prepared::new(&current, "limits", &json!({"max_jobs":2}), &ctx).unwrap();
    journal::replace(&store, edit, 10.).await.unwrap();
    assert!(pending(&store).await.unwrap().is_some());
    assert!(journal::recover_startup(&store, &current, 11.)
        .await
        .is_err());
    let updated = config::load(&path, &ctx).unwrap();
    journal::recover_startup(&store, &updated, 12.)
        .await
        .unwrap();
    journal::recover_startup(&store, &updated, 13.)
        .await
        .unwrap();
    assert!(pending(&store).await.unwrap().is_none());
    // Crash after intent but before rename. Startup records not_applied.
    let edit = Prepared::new(&updated, "limits", &json!({"max_jobs":1}), &ctx).unwrap();
    let intent = journal::Intent {
        path: updated.path.clone(),
        before: updated.fingerprint.clone(),
        after: edit.config.fingerprint,
    };
    let payload = serde_json::to_string(&intent).unwrap();
    let id = store.call(move |c| { c.execute("INSERT INTO replay_events(kind,time,payload_json,complete) VALUES('configuration_edit',14,?,0)", [payload])?; Ok(c.last_insert_rowid()) }).await.unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}\n# unexpected edit\n")).unwrap();
    let external = config::load(&path, &ctx).unwrap();
    assert!(journal::recover_startup(&store, &external, 15.)
        .await
        .is_err());
    assert_eq!(pending(&store).await.unwrap().unwrap().0, id);
    std::fs::write(&path, text).unwrap();
    journal::recover_startup(&store, &updated, 16.)
        .await
        .unwrap();
    let outcomes: Vec<String> = store.call(|c| Ok(c.prepare("SELECT json_extract(payload_json,'$.outcome') FROM replay_events WHERE kind='configuration_result' ORDER BY seq")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)).await.unwrap();
    assert_eq!(outcomes, ["applied", "not_applied"]);
}
#[test]
fn an_egress_deny_list_must_be_private_and_valid() {
    use std::os::unix::fs::PermissionsExt;
    let cases: Vec<Value> = serde_json::from_str(include_str!("corpus/config.json")).unwrap();
    let directory = tempfile::Builder::new()
        .prefix("fe-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().canonicalize().unwrap();
    setup(&root);
    let context = context(&root);
    let base = cases.iter().find(|c| c["error"] != true).unwrap()["source"]
        .as_str()
        .unwrap()
        .replace("__ROOT__", root.to_str().unwrap());
    let deny = root.join("etc/deny.txt");
    let path = root.join("etc/config.toml");
    let load = |list: &str, mode: u32| {
        std::fs::write(&deny, list).unwrap();
        std::fs::set_permissions(&deny, std::fs::Permissions::from_mode(mode)).unwrap();
        std::fs::write(
            &path,
            format!("{base}\n[egress]\ndeny_list = \"{}\"\n", deny.display()),
        )
        .unwrap();
        config::load(&path, &context)
    };
    assert_eq!(
        load("Private Name\n", 0o600).unwrap().egress.deny_list,
        Some(deny.clone())
    );
    assert!(load("Private Name\n", 0o644).is_err(), "readable by others");
    assert!(load("(unclosed\n", 0o600).is_err(), "invalid pattern");
    std::fs::write(&path, format!("{base}\n[egress]\nunknown = 1\n")).unwrap();
    assert!(config::load(&path, &context).is_err());
}

#[test]
fn migrate_defaults_to_the_configured_database() {
    use fridica::store::schema;
    let dir = tempfile::tempdir().unwrap();
    let root = &dir.path().canonicalize().unwrap();
    setup(root);
    let config = root.join("etc/config.toml");
    std::fs::write(&config, basic(root)).unwrap();
    let mut c = rusqlite::Connection::open(root.join("db")).unwrap();
    schema::migrate(&mut c).unwrap();
    drop(c);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fridica"))
        .args(["migrate", "--dry-run", "--config"])
        .arg(&config)
        .env("HOME", root.join("home"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["from"], schema::VERSION);
    assert_eq!(plan["to"], schema::VERSION);
    // An explicit database that is not the configured one is still refused.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fridica"))
        .args(["migrate", "--dry-run", "--config"])
        .arg(&config)
        .arg("--database")
        .arg(root.join("other.db"))
        .env("HOME", root.join("home"))
        .output()
        .unwrap();
    assert!(!output.status.success());
}

#[test]
fn daemon_resolves_typed_keyring_references_without_exporting_values() {
    use fridica::core::secret::SecretStore;

    struct FixtureStore;
    impl SecretStore for FixtureStore {
        fn get(&self, name: &str) -> anyhow::Result<Option<Vec<u8>>> {
            Ok(match name {
                "fridica/test/app" | "fridica/slack/app-token" => Some(b"xapp-synthetic".to_vec()),
                "fridica/test/user" | "fridica/slack/user-token" => {
                    Some(b"xoxp-synthetic".to_vec())
                }
                _ => None,
            })
        }
        fn set(&self, _: &str, _: &[u8]) -> anyhow::Result<()> {
            unreachable!()
        }
        fn delete(&self, _: &str) -> anyhow::Result<()> {
            unreachable!()
        }
        fn list(&self) -> anyhow::Result<Vec<String>> {
            unreachable!()
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    let path = root.join("etc/config.toml");
    std::fs::write(&path, basic(root)).unwrap();
    let defaults = config::load(&path, &context(root)).unwrap();
    fridica::daemon::Credentials::from_store(&defaults, |_| None, &FixtureStore).unwrap();
    let source = basic(root).replace(
        "[slack]",
        "[slack]\napp_token='keyring://test/app'\nuser_token='keyring://test/user'",
    );
    std::fs::write(&path, &source).unwrap();
    let config = config::load(&path, &context(root)).unwrap();
    let draft = config::setup::Draft::open(path.clone()).unwrap();
    assert_eq!(draft.user_token_ref().unwrap(), config.slack.user_token);
    fridica::daemon::Credentials::from_store(&config, |_| None, &FixtureStore).unwrap();
    assert!(!serde_json::to_string(&config)
        .unwrap()
        .contains("synthetic"));
    let err = fridica::daemon::Credentials::from_store(
        &config,
        |_| Some("invalid-private-value".into()),
        &FixtureStore,
    )
    .err()
    .unwrap();
    assert!(!err.to_string().contains("private-value"));
    std::fs::write(
        &path,
        source.replace("keyring://test/user", "literal-private-value"),
    )
    .unwrap();
    let err = config::load(&path, &context(root)).unwrap_err();
    assert!(!err.to_string().contains("private-value"));
}

#[test]
fn secret_commands_read_environment_tokens() {
    for (binary, args, variable) in [
        (
            env!("CARGO_BIN_EXE_fridica"),
            vec!["secret", "get", "slack/app-token"],
            "SLACK_APP_TOKEN",
        ),
        (
            env!("CARGO_BIN_EXE_fridica-secret"),
            vec!["fridica/slack/user-token"],
            "SLACK_USER_TOKEN",
        ),
        (
            env!("CARGO_BIN_EXE_fridica"),
            vec!["secret", "get", "example/token", "--env", "EXAMPLE_TOKEN"],
            "EXAMPLE_TOKEN",
        ),
    ] {
        let output = std::process::Command::new(binary)
            .args(args)
            .env(variable, "synthetic-token")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"synthetic-token");
    }
}

#[test]
#[ignore = "requires an unlocked user credential store"]
fn native_store_round_trip() -> anyhow::Result<()> {
    use fridica::core::secret::{NativeStore, SecretStore};
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    setup(root);
    let path = root.join("etc/config.toml");
    let prefix = format!("fridica/test/{}", uuid::Uuid::new_v4());
    let app = format!("{prefix}/app");
    let user = format!("{prefix}/user");
    let source = basic(root).replace(
        "[slack]",
        &format!("[slack]\napp_token='keyring://{app}'\nuser_token='keyring://{user}'"),
    );
    std::fs::write(&path, format!("{source}\n[github]\nenabled=false\n"))?;
    let config = config::load(&path, &context(root))?;
    NativeStore.set(&app, b"xapp-synthetic")?;
    let result = (|| -> anyhow::Result<()> {
        NativeStore.set(&user, b"xoxp-synthetic")?;
        NativeStore.set(&user, b"xoxp-rotated")?;
        anyhow::ensure!(NativeStore.list()?.contains(&user), "entry missing");
        // Same loader used by start, with both Slack environment variables absent.
        fridica::daemon::Credentials::read(&config, |_| None)?;
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_fridica-secret"))
            .arg(&user)
            .output()?;
        anyhow::ensure!(
            output.status.success() && output.stdout == b"xoxp-rotated",
            "provider read mismatch"
        );
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_fridica"))
            .args([
                "doctor",
                "--local-slack",
                "--json",
                "--timeout",
                "1",
                "--config",
            ])
            .arg(&path)
            .env_remove("SLACK_APP_TOKEN")
            .env_remove("SLACK_USER_TOKEN")
            .env("PATH", root.join("empty-path"))
            .output()?;
        let report: Value = serde_json::from_slice(&output.stdout)?;
        for (name, key) in [("Slack app token", &app), ("Slack user token", &user)] {
            anyhow::ensure!(
                report["checks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|check| check["name"] == name
                        && check["status"] == "PASS"
                        && check["detail"]
                            .as_str()
                            .is_some_and(|detail| detail.contains(key.as_str()))),
                "doctor failed {name}"
            );
        }
        anyhow::ensure!(!String::from_utf8_lossy(&output.stdout).contains("xoxp-rotated"));
        Ok(())
    })();
    let user_deleted = NativeStore.delete(&user);
    NativeStore.delete(&app)?;
    result?;
    user_deleted?;
    anyhow::ensure!(NativeStore.get(&user)?.is_none());
    Ok(())
}

#[test]
fn host_only_credential_settings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    let source = basic(root);
    let parse = |names: &str| {
        let source = format!("{source}\n[credentials]\nhost_only_env = {names}\n");
        loader::parse(&source, &root.join("config.toml"), &context(root))
    };
    let config =
        serde_json::to_value(parse("['MY_SERVICE_API_KEY', 'GH_TOKEN']").unwrap()).unwrap();
    assert_eq!(
        config["credentials"]["host_only_env"],
        serde_json::json!(["MY_SERVICE_API_KEY", "GH_TOKEN"])
    );
    assert!(serde_json::to_value(parse("[]").unwrap())
        .unwrap()
        .get("credentials")
        .is_none());
    for invalid in ["KEY=private-fixture", "PATH", "OVERLEAF_NATIVE_SESSION"] {
        let err = parse(&format!("['{invalid}']")).unwrap_err().to_string();
        assert!(err.contains("credentials.host_only_env"), "{err}");
        assert!(!err.contains("private-fixture"));
    }
}
