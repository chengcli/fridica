//! Host-owned research integration settings; no credentials or I/O.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
}
impl Settings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Scholar {
    pub enabled: bool,
    pub allow_suggestions: bool,
    pub semantic: bool,
}

impl Scholar {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Zotero {
    pub enabled: bool,
    pub allow_imports: bool,
}

impl Zotero {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

pub(crate) fn agent_policy(policy: &super::registry::Policy) -> fridica_agent::Policy {
    fridica_agent::Policy {
        mode: policy.mode.clone(),
        approvals: policy.approvals.clone(),
        network: policy.network.clone(),
        claude_prompts: policy.claude_prompts.clone(),
    }
}
