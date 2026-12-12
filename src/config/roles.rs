//! The worker roles a delegation may name besides `general` (#131). The
//! delegation scope and the parent's decision schema both take this list, so
//! the parent is offered exactly the roles a delegation accepts.
//!
//! Defaults retain the legacy contract. Owners may configure a specialist list;
//! responsibilities belong in their contract, never implicit tool permissions.
use std::sync::LazyLock;

static ROLES: LazyLock<Vec<String>> = LazyLock::new(|| {
    ["implementer", "reviewer", "tester"]
        .into_iter()
        .map(String::from)
        .collect()
});

/// Worker roles other than `general`, in the order the schema offers them.
pub fn worker_roles() -> &'static [String] {
    &ROLES
}

pub fn validate(roles: &[String]) -> anyhow::Result<()> {
    let mut seen = std::collections::HashSet::new();
    anyhow::ensure!(
        !roles.is_empty() && roles.len() <= 64,
        "owner.worker_roles must contain 1 to 64 specialist roles"
    );
    for role in roles {
        anyhow::ensure!(
            super::registry::name(role) && role != "general" && seen.insert(role),
            "owner.worker_roles must contain unique lowercase role names; general is reserved"
        );
    }
    Ok(())
}
