//! `[workers]`: what a worker's backend session costs. A worker re-reads its
//! whole session on every model call, so the model it runs and how large the
//! session may grow decide most of a deployment's token use.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Model for workers on the parent's backend; empty uses `parent.model`.
    pub model: String,
    /// Effort for those workers; empty uses `parent.reasoning_effort`.
    pub reasoning_effort: String,
    /// Tokens of context at which a Claude worker compacts its session; 0
    /// leaves the CLI's own threshold, which follows the model's window.
    pub compact_tokens: u64,
}
impl Settings {
    pub const COMPACT_RANGE: std::ops::RangeInclusive<u64> = 100_000..=1_000_000;
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.model.chars().count() <= 200,
            "workers.model must have at most 200 characters"
        );
        ensure!(
            ["", "low", "medium", "high", "xhigh", "max"].contains(&self.reasoning_effort.as_str()),
            "invalid workers.reasoning_effort"
        );
        ensure!(
            self.compact_tokens == 0 || Self::COMPACT_RANGE.contains(&self.compact_tokens),
            "workers.compact_tokens must be 0 (the CLI's default) or between 100000 and 1000000"
        );
        Ok(())
    }
    /// `own` unless it is empty, then the parent's value.
    pub fn or_parent(own: &str, parent: &str) -> String {
        if own.is_empty() { parent } else { own }.to_owned()
    }
}
