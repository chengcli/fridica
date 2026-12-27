//! `[detached]`: runs a worker prepared that outlive its job. They stay in the
//! worker's own confinement, so enabling them grants time, not access.
use super::{registry::Policy, schema::Config};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Longest time one run may take; 0 turns detached runs off.
    pub max_hours: f64,
}
impl Settings {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn enabled(&self) -> bool {
        self.max_hours > 0.
    }
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            (0. ..=720.).contains(&self.max_hours),
            "detached.max_hours must be between 0 (off) and 720"
        );
        Ok(())
    }
}

/// Only a confined, writable workspace on the daemon's own machine: elsewhere
/// there is no sandbox that could hold the run after its job ends.
pub fn available(config: &Config, machine: &str, policy: &Policy) -> bool {
    config.detached.enabled()
        && policy.mode == "write"
        && policy.gpu_confine == Some(true)
        && config
            .machines
            .get(machine)
            .is_some_and(|m| m.transport == "local")
}
