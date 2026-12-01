pub use crate::config::prompts::UNTRUSTED;
use crate::config::prompts::{ACTION, TRIAGE};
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
            format!(
                "{}\n\n{ACTION}\n",
                if request.session["group"].is_object() {
                    format!("{}\n{}", rules.replies, rules.extra)
                } else {
                    rules.parent()
                }
            ),
            super::schema::decision(&super::schema::Choices {
                roles: crate::config::roles::worker_roles().to_vec(),
                ..super::schema::Choices::from_session(&request.session)
            }),
            &config.parent.model,
        ),
        _ => bail!("unsupported parent call"),
    };
    if matches!(request.call.as_str(), "decide" | "repair")
        && request.session["driver"] != "external"
        && request.session["project_manager"] == config.owner.slack_user
    {
        instructions.push_str(crate::threads::projects::INSTRUCTIONS);
        crate::threads::projects::extend_schema(&mut schema);
    }
    if matches!(request.call.as_str(), "decide" | "repair")
        && request.session["driver"] != "external"
        && request.session["group"].is_object()
    {
        if let Some(role) = request.session["group_role"]["role"].as_str() {
            instructions.push('\n');
            instructions.push_str(rules.role(role));
            if role == "manager" {
                let fields = &mut schema["properties"]["delegations"]["items"]["properties"];
                fields["deliverable"]["enum"] = json!(["report"]);
                if let Some(roles) = fields["role"]["enum"].as_array_mut() {
                    roles.retain(|role| role != "implementer");
                }
                if let Some(ids) = fields["worker_id"]["enum"].as_array_mut() {
                    let workers = request.session["work"]["workers"].as_array();
                    ids.retain(|id| {
                        !workers
                            .into_iter()
                            .flatten()
                            .any(|w| w["id"] == *id && w["role"] == "implementer")
                    });
                }
            }
        }
        crate::threads::group::schema(&mut schema);
    }
    let (mut history, trigger) = super::context::prepare(
        &request.history,
        &request.trigger,
        config.parent.context_chars,
    );
    if request.call == "triage" && history.len() > 15 {
        history.drain(..history.len() - 15);
    }
    let mut session = request.session.clone();
    // Retained in persisted snapshots for compatibility, not an active parent input.
    if let Some(session) = session.as_object_mut() {
        session.remove("debriefed_turn");
    }
    let channel = session
        .as_object_mut()
        .and_then(|s| s.remove("channel_context"));
    let linked_threads = session
        .as_object_mut()
        .and_then(|s| s.remove("linked_threads"));
    let mut data = json!({"now":request.session["now"],"owner_id":config.owner.slack_user,"profile":config.owner.profile,
        "session":session,"trigger":trigger,"history":history,"obligations":request.obligations,"linked":request.linked,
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
