use fridica::{
    core::worker::ApprovalDecision,
    workers::{claude, codex, protocol::WorkerSpec, result},
};
use serde_json::{json, Value};
#[test]
fn frozen_worker_results_and_policy_envelopes_match() {
    let corpus: Value = serde_json::from_str(include_str!("corpus/workers.json")).unwrap();
    assert_eq!(result::schema(), corpus["schema"]);
    assert_eq!(result::FORMAT_NOTE, corpus["format_note"]);
    assert_eq!(result::SUMMARIZE_PROMPT, corpus["summarize_prompt"]);
    for (i, case) in corpus["coercions"].as_array().unwrap().iter().enumerate() {
        assert_eq!(
            json!(result::coerce(&case["input"])),
            case["expected"],
            "coercion {i}"
        );
    }
    for (i, case) in corpus["parses"].as_array().unwrap().iter().enumerate() {
        let text = case["text"].as_str().unwrap();
        assert_eq!(json!(result::parse(text)), case["parse"], "parse {i}");
        assert_eq!(result::prose(text), case["prose"], "prose {i}");
        assert_eq!(
            json!(result::fallback(text)),
            case["fallback"],
            "fallback {i}"
        );
    }
    for case in corpus["policies"].as_array().unwrap() {
        let spec: WorkerSpec = serde_json::from_value(case["spec"].clone()).unwrap();
        if spec.backend == "codex" {
            let mut expected: Vec<String> =
                serde_json::from_value(case["expected"]["command"].clone()).unwrap();
            expected.extend(
                serde_json::from_value::<Vec<String>>(
                    corpus["exceptions"]["codex_command_suffix"].clone(),
                )
                .unwrap(),
            );
            assert_eq!(codex::command(&spec), expected);
            assert_eq!(codex::sandbox_mode(&spec), case["expected"]["sandbox_mode"]);
            assert_eq!(
                codex::sandbox_policy(&spec),
                case["expected"]["sandbox_policy"]
            );
        } else {
            let mut expected: Vec<String> =
                serde_json::from_value(case["expected"]["command"].clone()).unwrap();
            let mut actual = claude::command(&spec, "previous-session", "previous-session", "");
            for command in [&mut actual, &mut expected] {
                let i = command.iter().position(|s| s == "--settings").unwrap() + 1;
                let settings: Value = serde_json::from_str(&command[i]).unwrap();
                assert_eq!(settings, case["expected"]["settings"]);
                command[i] = settings.to_string();
            }
            assert_eq!(actual, expected);
        }
    }
    for case in corpus["approvals"].as_array().unwrap() {
        let method = case["method"].as_str().unwrap();
        let kind = case["kind"].as_str().unwrap();
        let decision: ApprovalDecision = serde_json::from_value(case["decision"].clone()).unwrap();
        assert_eq!(
            codex::answer(method, kind, &case["params"], decision),
            case["answer"]
        );
        assert_eq!(
            json!(codex::describe(kind, &case["params"], "123")),
            case["description"]
        );
    }
}
#[test]
fn a_compaction_size_reaches_the_claude_session_and_nothing_else_changes() {
    let corpus: Value = serde_json::from_str(include_str!("corpus/workers.json")).unwrap();
    let case = corpus["policies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["spec"]["backend"] == "claude")
        .unwrap();
    let mut spec: WorkerSpec = serde_json::from_value(case["spec"].clone()).unwrap();
    let plain = claude::command(&spec, "", "s", "");
    spec.compact_tokens = 200_000;
    let capped = claude::command(&spec, "", "s", "");
    let at = plain.iter().position(|s| s == "--settings").unwrap() + 1;
    let mut expected: Value = serde_json::from_str(&plain[at]).unwrap();
    assert!(expected.get("env").is_none());
    expected["env"] = json!({claude::COMPACT_ENV: "200000"});
    assert_eq!(
        serde_json::from_str::<Value>(&capped[at]).unwrap(),
        expected
    );
    assert_eq!(claude::settings(&spec), expected);
    for (i, (a, b)) in plain.iter().zip(&capped).enumerate() {
        assert!(i == at || a == b, "argument {i}");
    }
}
#[test]
fn a_claude_worker_with_mcp_servers_can_look_its_tools_up() {
    let corpus: Value = serde_json::from_str(include_str!("corpus/workers.json")).unwrap();
    let case = corpus["policies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["spec"]["backend"] == "claude")
        .unwrap();
    let mut spec: WorkerSpec = serde_json::from_value(case["spec"].clone()).unwrap();
    spec.mcp_servers.clear();
    let bare = claude::command(&spec, "", "s", "");
    assert!(!bare.iter().any(|a| a.contains(claude::SEARCH_TOOL)));
    spec.mcp_servers = vec![serde_json::from_value(
        json!({"name":"jira","command":"fridica","args":["jira-mcp"],"env_vars":[],"auto_approve":false}),
    )
    .unwrap()];
    let served = claude::command(&spec, "", "s", "");
    for flag in ["--tools", "--allowedTools"] {
        let at = bare.iter().position(|s| s == flag).unwrap() + 1;
        assert_eq!(served[at], format!("{},ToolSearch", bare[at]), "{flag}");
    }
    // A scoped fetch runs without MCP servers, so there is nothing to defer.
    spec.workspace.policy.fetch_repos = vec!["owner/repo".into()];
    assert!(!claude::command(&spec, "", "s", "")
        .iter()
        .any(|a| a.contains(claude::SEARCH_TOOL)));
}
