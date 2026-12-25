//! Exercise the bundled Zotero command with a writable, synthetic local library.
use rmcp::{
    model::{CallToolRequestParams, CallToolResponse, ClientConfig},
    ServiceExt,
};
use std::{fs, os::unix::fs::PermissionsExt, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

const PROVIDER: &str = r#"#!/usr/bin/env python3
import json, os, sys
assert sys.argv[1:] == ['serve']
assert os.environ['ZOTERO_LOCAL'] == 'true' and os.environ['ZOTERO_NO_CLAUDE'] == '1'
tools = ['zotero_get_collections', 'zotero_search_items', 'zotero_write_capabilities',
         'zotero_add_item', 'zotero_delete_item']
for line in sys.stdin:
    req = json.loads(line)
    if 'id' not in req:
        continue
    if req['method'] == 'initialize':
        result = {'protocolVersion': req['params']['protocolVersion'], 'capabilities': {'tools': {}},
                  'serverInfo': {'name': 'zotero-fixture', 'version': '1'}}
    elif req['method'] == 'tools/list':
        result = {'tools': [{'name': t, 'inputSchema': {'type': 'object'}} for t in tools]}
    else:
        assert req['method'] == 'tools/call'
        name = req['params']['name']
        if name == 'zotero_get_collections':
            text = '# Zotero Collections\n\nNo collections found in your Zotero library.'
        elif name == 'zotero_write_capabilities':
            text = '**Mode:** local — available'
        else:
            assert name == 'zotero_search_items' and req['params']['arguments']['query'] == 'Jupiter'
            text = 'Jupiter paper'
        result = {'content': [{'type': 'text', 'text': text}]}
    print(json.dumps({'jsonrpc': '2.0', 'id': req['id'], 'result': result}), flush=True)
"#;

#[tokio::test]
async fn zotero_command_filters_writes_and_forwards_search() {
    let dir = tempfile::tempdir().unwrap();
    let provider = dir.path().join("zotero-mcp");
    fs::write(&provider, PROVIDER).unwrap();
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o700)).unwrap();
    for read_only in [true, false] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_fridica"))
            .arg("zotero-mcp")
            .args(read_only.then_some("--read-only"))
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("HOME", dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        timeout(Duration::from_secs(15), async {
            let client = ClientConfig::default()
                .serve((child.stdout.take().unwrap(), child.stdin.take().unwrap()))
                .await
                .unwrap();
            let tools = client.list_all_tools().await.unwrap();
            let has = |name: &str| tools.iter().any(|tool| tool.name == name);
            assert!(has("zotero_search_items"));
            assert_eq!(has("zotero_add_publication"), !read_only);
            for name in ["zotero_add_item", "zotero_delete_item"] {
                assert!(!has(name));
                assert!(client
                    .call_tool_once(CallToolRequestParams::new(name))
                    .await
                    .is_err());
            }
            if read_only {
                assert!(client
                    .call_tool_once(CallToolRequestParams::new("zotero_add_publication"))
                    .await
                    .is_err());
            }
            let mut search = CallToolRequestParams::new("zotero_search_items");
            search.arguments = serde_json::json!({"query": "Jupiter"}).as_object().cloned();
            let CallToolResponse::Complete(result) = client.call_tool_once(search).await.unwrap()
            else {
                panic!("expected a synchronous search result");
            };
            assert_eq!(result.content[0].as_text().unwrap().text, "Jupiter paper");
            client.cancel().await.unwrap();
            assert!(child.wait().await.unwrap().success());
        })
        .await
        .expect("Zotero bridge timed out");
    }
}
