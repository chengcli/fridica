//! Claude stream-json driver settings for a worker; the protocol lives in
//! `fridica_agent::claude`.
use super::{backend::driver_spec, protocol::WorkerSpec};
use fridica_agent::Backend;
use serde_json::{json, Value};
/// The CLI variable that sets where a session compacts, in tokens.
pub const COMPACT_ENV: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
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
    let mut argv = fridica_agent::claude::command(
        &driver_spec(spec, Backend::Claude),
        resume,
        session,
        fork_from,
    );
    if let Some(at) = argv.iter().position(|a| a == "--settings") {
        if let Some(value) = argv.get_mut(at + 1) {
            *value = settings(spec).to_string();
        }
    }
    argv
}
