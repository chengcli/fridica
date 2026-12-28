//! `[workers]`: how large a worker's backend session is. A worker re-reads
//! its whole session on every model call, so what the session starts with and
//! how far it may grow decide most of a deployment's token use.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Tokens of context at which a Claude worker compacts its session; 0
    /// leaves the CLI's own threshold, which follows the model's window.
    pub compact_tokens: u64,
    /// A Claude worker loads an MCP tool's definition when it first looks the
    /// tool up, not every definition at the start of each session.
    pub defer_tools: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            compact_tokens: Self::COMPACT_TOKENS,
            defer_tools: true,
        }
    }
}
impl Settings {
    pub const COMPACT_TOKENS: u64 = 200_000;
    pub const COMPACT_RANGE: std::ops::RangeInclusive<u64> = 100_000..=1_000_000;
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.compact_tokens == 0 || Self::COMPACT_RANGE.contains(&self.compact_tokens),
            "workers.compact_tokens must be 0 (the CLI's default) or between 100000 and 1000000"
        );
        Ok(())
    }
}
