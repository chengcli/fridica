//! Claude stream-json driver settings for a worker; the protocol lives in
//! `fridica_agent::claude`.
use super::{backend::driver_spec, protocol::WorkerSpec};
use fridica_agent::Backend;
use serde_json::{json, Value};
/// The CLI variable that sets where a session compacts, in tokens.
pub const COMPACT_ENV: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
/// The CLI tool that finds a deferred tool and loads its definition.
pub const SEARCH_TOOL: &str = "ToolSearch";
/// The driver's settings, and the compaction threshold of `[workers]`: every
/// model call re-reads the session, so an uncapped one is paid for each turn.
pub fn settings(spec: &WorkerSpec) -> Value {
    let mut settings = fridica_agent::claude::settings(&driver_spec(spec, Backend::Claude));
    if spec.compact_tokens > 0 {
        settings["env"][COMPACT_ENV] = json!(spec.compact_tokens.to_string());
    }
    settings
}
pub fn command(spec: &WorkerSpec, resume: &str, session: &str, fork_from: &str) -> Vec<String> {
    limited(
        spec,
        fridica_agent::claude::command(
            &driver_spec(spec, Backend::Claude),
            resume,
            session,
            fork_from,
        ),
    )
}
/// The driver's own command line with this worker's session limits. The driver
/// builds the command inside its turn, so the launcher applies this to what it
/// is handed.
pub fn limited(spec: &WorkerSpec, mut argv: Vec<String>) -> Vec<String> {
    let mut set = |flag: &str, change: &dyn Fn(&str) -> String| {
        if let Some(at) = argv.iter().position(|a| a == flag) {
            if let Some(value) = argv.get_mut(at + 1) {
                *value = change(value);
            }
        }
    };
    set("--settings", &|_| settings(spec).to_string());
    // Claude Code defers MCP tool definitions only when it has the tool that
    // looks them up; the driver's fixed tool list leaves it out, and every
    // session would then start with every definition.
    let mcp = !spec.mcp_servers.is_empty() && spec.workspace.policy.fetch_repos.is_empty();
    if mcp {
        for flag in ["--tools", "--allowedTools"] {
            set(flag, &|tools| format!("{tools},{SEARCH_TOOL}"));
        }
    }
    argv
}
