//! Bundled research tools and the worker placements that can run them.

use crate::config::{registry::Policy, Config};
use fridica_agent::McpServer;
use std::{path::Path, sync::LazyLock};

#[derive(Clone, Copy)]
pub enum Service {
    Jira,
    Alphaxiv,
    Scix,
    Overleaf,
}
pub const SERVICES: [Service; 4] = [
    Service::Jira,
    Service::Alphaxiv,
    Service::Scix,
    Service::Overleaf,
];

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Self::Jira => "jira",
            Self::Alphaxiv => "alphaxiv",
            Self::Scix => "scix",
            Self::Overleaf => "overleaf",
        }
    }
    pub fn enabled(self, config: &Config) -> bool {
        match self {
            Self::Jira => config.jira.enabled,
            Self::Alphaxiv => config.alphaxiv.enabled,
            Self::Scix => config.scix.enabled,
            Self::Overleaf => config.overleaf.enabled,
        }
    }
    pub fn available(self, config: &Config, machine: &str, policy: &Policy) -> bool {
        self.enabled(config)
            && config
                .machines
                .get(machine)
                .is_some_and(|m| matches!(m.transport.as_str(), "local" | "ssh"))
            && policy.fetch_repos.is_empty()
            && match self {
                Self::Jira => allows_host(policy, "mcp.atlassian.com"),
                Self::Alphaxiv => allows_host(policy, "api.alphaxiv.org"),
                // ADS also exposes tools that modify the owner's libraries.
                Self::Scix => {
                    policy.mode != "read-only" && allows_host(policy, "api.adsabs.harvard.edu")
                }
                // Interleaf accepts general Git remotes. Write-mode launches additionally
                // bind the server to the assigned workspace on the execution target.
                Self::Overleaf => {
                    matches!(policy.mode.as_str(), "write" | "full") && policy.any_network()
                }
            }
    }
    pub fn instructions(self) -> &'static str {
        static JIRA: LazyLock<String> = LazyLock::new(|| {
            format!(
                "{}\nResolve jira_story_points.actual by its configured ID or unique exact name. \
                 Verify it is writable, numeric and distinct from the board estimate and bot fields. \
                 If unavailable or ambiguous, leave it untouched and report measured points in the job evidence comment. \
                 An unavailable actual field does not block setting a verified estimate.\n\
                 For a brief starting with 'Jira tracking:', include the thread permalink in the sprint goal. \
                 Match items by jira_thread_label and their PR or deliverable. Apply the thread label to new items. \
                 Default new Jira tasks to Medium priority unless another priority is specified. Preserve existing priorities. \
                 Check the job ID before posting evidence comments. \
                 For peer workload, verify the assignment and issue against existing thread evidence. \
                 Deduplicate by Slack sender, job ID and attempt before recording measured points. \
                 Preserve existing estimates and never count a re-posted measurement twice. End a successful campaign report with a separate line: \
                 Jira sprint: https://SITE.atlassian.net/issues/?jql=sprint%20%3D%20ID (use the verified numeric ID). \
                 For a standalone task end with: Jira issue: https://SITE.atlassian.net/browse/KEY-123.",
                fridica_agent::jira::INSTRUCTIONS
            )
        });
        static OVERLEAF: LazyLock<String> = LazyLock::new(|| {
            format!(
                "{}\nUnbound tasks may discover and read permitted projects. Use the host-confirmed \
                 project for project writes. In a Git-only task, verify every effective fetch/push \
                 URL names git.overleaf.com and the exact project before syncing.",
                fridica_agent::overleaf::INSTRUCTIONS
            )
        });
        match self {
            Self::Jira => &JIRA,
            Self::Alphaxiv => fridica_agent::alphaxiv::INSTRUCTIONS,
            Self::Scix => fridica_agent::scix::INSTRUCTIONS,
            Self::Overleaf => &OVERLEAF,
        }
    }
    pub fn server(self, config: &Config, machine: &str, policy: &Policy) -> Option<McpServer> {
        self.server_at(config, machine, policy, None)
    }

    pub fn server_at(
        self,
        config: &Config,
        machine: &str,
        policy: &Policy,
        workspace: Option<&Path>,
    ) -> Option<McpServer> {
        if !self.available(config, machine, policy) {
            return None;
        }
        let mut server = match self {
            Self::Jira => fridica_agent::jira::jira("fridica"),
            Self::Alphaxiv => fridica_agent::alphaxiv::alphaxiv("fridica"),
            Self::Scix => fridica_agent::scix::scix("fridica"),
            Self::Overleaf => fridica_agent::overleaf::overleaf("fridica"),
        };
        server.args = vec![format!("{}-mcp", self.name())];
        if matches!(self, Self::Jira) && policy.mode == "read-only" {
            restrict_jira(&mut server);
        }
        if matches!(self, Self::Overleaf) && policy.mode == "write" {
            server
                .args
                .extend(["--workspace-write".into(), workspace?.to_str()?.into()]);
        }
        if config
            .machines
            .get(machine)
            .is_some_and(|m| m.transport == "local")
        {
            if let Ok(exe) = std::env::current_exe() {
                if exe
                    .file_name()
                    .is_some_and(|n| n == "fridica" || n == "fridica-candidate")
                {
                    server.command = exe.to_string_lossy().into_owned();
                }
            }
        }
        Some(server)
    }
}

pub(crate) fn restrict_jira(server: &mut McpServer) {
    server.args = vec!["jira-mcp".into(), "--read-only".into()];
}

fn allows_host(policy: &Policy, host: &str) -> bool {
    policy.any_network()
        || policy.network.iter().any(|domain| {
            let domain = domain.to_ascii_lowercase();
            domain == host
                || domain
                    .strip_prefix("*.")
                    .is_some_and(|suffix| host.ends_with(&format!(".{suffix}")))
        })
}

pub use crate::overleaf::git::probe_overleaf;
