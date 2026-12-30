pub use crate::config::prompts::UNTRUSTED;
use crate::config::prompts::{ACTION, DETACHED, LAUNCHES, TRIAGE};
use crate::{
    config::{contract, Config},
    core::parent::ParentRequest,
};
use anyhow::{bail, Result};
use serde_json::json;

pub fn build(
    config: &Config,
    request: &ParentRequest,
) -> Result<(String, serde_json::Value, String)> {
    let rules = contract::load(config.owner.contract.as_deref())?;
    let (mut instructions, mut schema, model) = match request.call.as_str() {
        "triage" => (
            format!("{}\n{TRIAGE}", rules.participation),
            super::schema::triage(),
            if config.parent.triage_model.is_empty() {
                &config.parent.model
            } else {
                &config.parent.triage_model
            },
        ),
        "decide" | "repair" => (
            format!("{}\n\n{ACTION}\n", rules.parent()),
            super::schema::decision(&super::schema::Choices {
                roles: crate::config::roles::worker_roles().to_vec(),
                ..super::schema::Choices::from_session(&request.session)
            }),
            &config.parent.model,
        ),
        _ => bail!("unsupported parent call"),
    };
    if matches!(request.call.as_str(), "decide" | "repair") {
        crate::workers::deliverables::parent_schema(&mut schema);
    }
    let launches = !config.launches.is_empty() && request.call != "triage";
    if launches {
        instructions.push_str(LAUNCHES);
        instructions.push('\n');
    }
    let detached: Vec<_> = config
        .machines
        .machines
        .iter()
        .flat_map(|m| {
            m.workspaces
                .iter()
                .filter(|w| crate::config::detached::available(config, &m.name, &w.policy))
                .map(|w| json!({"machine":m.name,"workspace":w.name}))
        })
        .collect();
    let detached = (!detached.is_empty() && request.call != "triage").then_some(detached);
    if detached.is_some() {
        instructions.push_str(DETACHED);
        instructions.push('\n');
    }
    if config.jira.enabled && matches!(request.call.as_str(), "decide" | "repair") {
        instructions.push('\n');
        instructions.push_str(fridica_agent::jira::INSTRUCTIONS);
        instructions.push_str(include_str!("../../assets/prompts/jira.md"));
        instructions.push_str(include_str!("../../assets/prompts/jira-rulings.md"));
        let points = &config.jira.story_points;
        instructions.push_str(&format!(
            "\nPI decisions for {} project {}.\n",
            points.site, points.project
        ));
        if let Some(ids) = &config.jira.watch.rulings {
            instructions.push_str(&format!(
                "Additional identity checks: PI accountId {}. Suggestion author accountId {}.\n",
                ids.pi_account_id, ids.suggestion_account_id
            ));
        }
        if config.jira.bot_table.is_some() {
            instructions.push_str(include_str!("../../assets/prompts/jira-bot-table.md"));
        }
    }
    // The thread's pinned memory goes first, so a long thread keeps its
    // root post and ledger; the history window takes what remains.
    let (mut history, trigger, memory) = fridica_core::parent::context::prepare_pinned(
        &request.history,
        &request.trigger,
        config.parent.context_chars,
        fridica_core::memory::Pinned::from_session(&request.session),
    );
    if request.call == "triage" && history.len() > 15 {
        history.drain(..history.len() - 15);
    }
    let mut session = request.session.clone();
    crate::workers::deliverables::limit_prompt(&mut session);
    // Retained in persisted snapshots for compatibility, not an active parent input.
    if let Some(session) = session.as_object_mut() {
        session.remove("debriefed_turn");
        session.remove("memory");
        // Sent once, as the top-level `machines` and `workers`.
        session.remove("machines");
        if let Some(work) = session.get_mut("work").and_then(|w| w.as_object_mut()) {
            work.remove("workers");
        }
    }
    let channel = session
        .as_object_mut()
        .and_then(|s| s.remove("channel_context"));
    let linked_threads = session
        .as_object_mut()
        .and_then(|s| s.remove("linked_threads"));
    let mut data = json!({"now":request.session["now"],"owner_id":config.owner.slack_user,"profile":config.owner.profile,
        "memory":memory.to_value(),"session":session,"trigger":trigger,"history":history,"obligations":request.obligations,"linked":request.linked,
        "machines":request.session["machines"],"workers":request.session["work"]["workers"],
        "delegation_allowed":request.session["channel"].as_str().is_some_and(|c|config.slack.may_delegate(c)) && request.session["driver"]!="external",
        "limits":{"reply_chars":config.limits.reply_chars,"max_delegations":config.limits.max_delegations_per_turn,"max_workers":config.limits.max_workers_per_thread},
        "repair":{"errors":request.errors,"previous_answer":request.previous}});
    for service in crate::research::SERVICES
        .into_iter()
        .filter(|s| s.enabled(config))
    {
        data[format!("{}_workspaces", service.name())] = json!(config
            .machines
            .machines
            .iter()
            .flat_map(|m| m
                .workspaces
                .iter()
                .filter(|w| service.available(config, &m.name, &w.policy))
                .map(|w| json!({"machine":m.name,"workspace":w.name})))
            .collect::<Vec<_>>());
    }
    if crate::github::mcp::available(config) {
        data["github_mcp_workspaces"] = json!(config.machines.machines.iter().flat_map(|m|
            m.workspaces.iter().filter_map(|w| crate::github::mcp::target(config, &m.name, &w.policy)
                .map(|_| json!({"machine":m.name,"workspace":w.name,"read_only":w.policy.mode=="read-only"}))))
            .collect::<Vec<_>>());
    }
    if launches {
        data["registered_launches"] = json!(crate::workers::launches::listing(config));
    }
    if let Some(workspaces) = detached {
        data["detached_run_workspaces"] =
            json!({"max_hours":config.detached.max_hours,"workspaces":workspaces});
    }
    if request.call != "triage" && !request.github_state.is_empty() {
        data["github_state"] = json!(request.github_state);
    }
    if matches!(request.call.as_str(), "decide" | "repair") {
        if let Some(channel) = channel.filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
            data["channel_context"] = channel;
        }
        if let Some(linked) = linked_threads.filter(|v| v.as_array().is_some_and(|a| !a.is_empty()))
        {
            data["linked_threads"] = linked;
        }
    }
    if request.call == "triage" {
        data = triage_data(&data);
    }
    Ok((
        format!(
            "{}\n\n{instructions}\n{UNTRUSTED}\n\nData:\n{}",
            crate::config::provisions::shared(),
            serde_json::to_string(&data)?
        ),
        schema,
        model.clone(),
    ))
}

/// A built prompt's fixed instructions and its `Data:` message. The data is one
/// line of JSON, so the last marker is the real one.
pub fn split(prompt: &str) -> Option<(&str, &str)> {
    let at = prompt.rfind("\n\nData:\n")?;
    Some((&prompt[..at], &prompt[at + 2..]))
}

/// What triage reads of the parent's data. It only decides whether to join, for
/// most messages of a thread, so it gets the conversation and what the thread is
/// about; workers, results and obligations are for the decision that follows.
fn triage_data(data: &serde_json::Value) -> serde_json::Value {
    let pick = |from: &serde_json::Value, keys: &[&str]| -> serde_json::Value {
        keys.iter()
            .filter_map(|k| Some(((*k).to_owned(), from.get(*k)?.clone())))
            .collect::<serde_json::Map<_, _>>()
            .into()
    };
    let mut kept = pick(
        data,
        &[
            "now", "owner_id", "profile", "memory", "trigger", "history", "linked",
        ],
    );
    kept["session"] = pick(
        &data["session"],
        &[
            "channel", "root_ts", "status", "turns", "context", "summary",
        ],
    );
    kept
}
