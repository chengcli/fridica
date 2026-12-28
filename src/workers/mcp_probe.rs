//! Launch an MCP server's diagnostic command with the worker's environment.
use crate::{
    config::{
        registry::{Machine, Workspace},
        Config,
    },
    exec::process::{Launch, Process, OUTPUT_LIMIT},
    research::Service,
    workers::launcher::{Launcher, SystemLauncher},
};
use std::{
    collections::BTreeMap, ffi::OsString, os::unix::fs::PermissionsExt, path::Path, time::Duration,
};

pub(crate) fn launch(
    config: &Config,
    home: &Path,
    environment: BTreeMap<OsString, OsString>,
    machine: &Machine,
    workspace: &Workspace,
    server: fridica_agent::McpServer,
    shared_control: Option<&Path>,
) -> anyhow::Result<(Launch, Option<tempfile::TempDir>)> {
    let mut command = vec![server.command.clone()];
    command.extend(server.args.iter().cloned());
    // These two servers speak MCP directly and have no diagnostic subcommand.
    if !matches!(server.name.as_str(), "scholar" | "zotero") {
        command.push("--probe".into());
    }
    let owned;
    let directory = match shared_control {
        Some(path) => {
            owned = None;
            path
        }
        None => {
            let temp = tempfile::Builder::new()
                .prefix("fridica-mcp-")
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir_in("/tmp")?;
            owned = Some(temp);
            owned.as_ref().unwrap().path()
        }
    };
    let launcher =
        SystemLauncher::from_config(config, home.to_owned(), environment, directory.to_owned())?;
    let spec = crate::workers::protocol::WorkerSpec {
        python_env: config
            .python_envs
            .get(&machine.name)
            .cloned()
            .unwrap_or_default(),
        mcp_servers: vec![server],
        native_channel: None,
        thread_project: None,
        worker_id: String::new(),
        machine: machine.clone(),
        workspace: workspace.clone(),
        backend: "codex".into(),
        instructions: String::new(),
        model: String::new(),
        reasoning_effort: String::new(),
        compact_tokens: 0,
        defer_tools: false,
        job_timeout: 30.,
        idle_timeout: 30.,
        excluded_env: config.secret_env().iter().map(|s| s.to_string()).collect(),
        slot: 0,
        profile: None,
    };
    let mut launch = launcher
        .launch(&spec, command)
        .map_err(|_| anyhow::anyhow!("MCP probe launch refused"))?;
    if machine.transport == "ssh" {
        if shared_control.is_some() {
            crate::exec::isolation::shared_ssh_probe(&mut launch);
        } else {
            crate::exec::isolation::read_only_ssh_probe(&mut launch);
        }
    }
    Ok((launch, owned))
}

/// Use the registered stdio command as-is, including its worker policy. Never
/// include the response, stderr, or transport errors in a doctor report.
pub(crate) async fn library(launch: Launch, service: Service, timeout: Duration) -> bool {
    use rmcp::{
        model::{CallToolRequestParams, CallToolResponse, ClientConfig},
        ServiceExt,
    };
    use tokio::io::AsyncReadExt;

    let Ok(mut process) = Process::start(&launch) else {
        return false;
    };
    let stdout = process.stdout().unwrap().take(OUTPUT_LIMIT as u64);
    let stdin = process.stdin().unwrap();
    let check = async {
        let client = ClientConfig::default().serve((stdout, stdin)).await?;
        let tools = client.list_all_tools().await?;
        let has = |name: &str| tools.iter().any(|t| t.name == name);
        Ok::<_, anyhow::Error>(match service {
            // The bridge advertises tools only after checking the library.
            Service::Zotero => has("zotero_search_items"),
            Service::Scholar if has("scholar_search") => {
                // Authenticate without requesting existing library records.
                let mut call = CallToolRequestParams::new("scholar_search");
                call.arguments = serde_json::json!({
                    "limit": 1, "author_ids": [uuid::Uuid::new_v4()]
                })
                .as_object()
                .cloned();
                matches!(client.call_tool_once(call).await?, CallToolResponse::Complete(result)
                    if result.is_error != Some(true)
                        && result.structured_content.as_ref().is_some_and(|v| v["papers"].is_array()))
            }
            _ => false,
        })
    };
    // A noisy provider can block on its stderr pipe before replying to MCP.
    // Discard diagnostics without collecting or disclosing their contents.
    let mut stderr = process.stderr().unwrap();
    let run = async {
        tokio::pin!(check);
        let mut sink = tokio::io::sink();
        tokio::select! {
            result = &mut check => result,
            _ = tokio::io::copy(&mut stderr, &mut sink) => check.await,
        }
    };
    let passed = matches!(tokio::time::timeout(timeout, run).await, Ok(Ok(true)));
    process.terminate(Duration::from_millis(250)).await.is_ok() && passed
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn probe(service: Service, tool: &str, auth: &str) -> bool {
        let server = r#"
import json, sys, uuid
tool, auth = sys.argv[1:]
if auth == 'noisy':
    sys.stderr.write('x' * 1024 * 1024)
    sys.stderr.flush()
for line in sys.stdin:
    req = json.loads(line)
    if 'id' not in req:
        continue
    if req['method'] == 'initialize':
        result = {'protocolVersion': '2025-11-25', 'capabilities': {'tools': {}},
                  'serverInfo': {'name': 'test', 'version': '1'}}
    elif req['method'] == 'tools/list':
        result = {'tools': [{'name': tool, 'inputSchema': {'type': 'object'}}] if tool else []}
    else:
        assert req['method'] == 'tools/call' and req['params']['name'] == 'scholar_search'
        args = req['params']['arguments']
        author, = args['author_ids']
        assert args['limit'] == 1 and uuid.UUID(author).version == 4
        result = {'content': [], 'structuredContent': {'papers': []}, 'isError': auth != 'ok'}
    print(json.dumps({'jsonrpc':'2.0', 'id':req['id'], 'result':result}), flush=True)
"#;
        let launch = Launch {
            argv: crate::exec::helper::argv(vec![server.into(), tool.into(), auth.into()]),
            cwd: None,
            env: BTreeMap::new(),
        };
        library(launch, service, Duration::from_secs(5)).await
    }

    #[tokio::test]
    async fn noisy_library_diagnostics_do_not_block_discovery() {
        assert!(probe(Service::Zotero, "zotero_search_items", "noisy").await);
    }

    #[tokio::test]
    async fn scholar_requires_authenticated_search() {
        assert!(probe(Service::Scholar, "scholar_search", "ok").await);
        assert!(!probe(Service::Scholar, "scholar_search", "denied").await);
        assert!(!probe(Service::Scholar, "scholar_paper", "ok").await);
    }

    #[tokio::test]
    async fn zotero_accepts_read_only_but_rejects_disconnected_catalog() {
        assert!(probe(Service::Zotero, "zotero_search_items", "ok").await);
        assert!(!probe(Service::Zotero, "", "ok").await);
    }
}
