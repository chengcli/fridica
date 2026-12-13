use super::client::Client;
use crate::{
    core::{
        delivery::Delivery,
        parent::Parent,
        store::{Store as _, Watermark},
    },
    threads::runtime::Runtime,
};
use anyhow::Result;
use serde_json::json;

pub(crate) async fn run<P: Parent + 'static, D: Delivery + 'static>(
    client: &Client,
    runtime: &Runtime<P, D>,
    started: f64,
) -> Result<()> {
    let config = runtime.config();
    if let Ok((chats, users)) = client.names().await {
        runtime
            .store()
            .transact(move |u| {
                u.keep_identity(&crate::core::store::SlackIdentity {
                    scopes: "lark".into(),
                    workspace: "Lark".into(),
                    channels: json!(chats).to_string(),
                })?;
                u.keep_user_names(&json!(users).to_string())
            })
            .await?;
    }
    let mut failed = false;
    for chat in &client.settings.chats {
        let now = runtime.now();
        let (app, channel) = (client.settings.app_id.clone(), chat.clone());
        let store = runtime.store();
        let (mark, oldest, roots) = store
            .transact(move |u| {
                let mark = u.catchup_mark(&app, &channel)?;
                let oldest = (mark.unwrap_or(started - 3600.) - 60.)
                    .max(now - 7. * 86400.)
                    .max(0.);
                let roots = u.recent_thread_roots(&app, &channel, oldest - 86400.)?;
                Ok((mark, oldest, roots))
            })
            .await?;
        let (messages, complete) = match client.history(chat, oldest, &roots).await {
            Ok(history) => history,
            Err(_) => {
                // Keep this chat's watermark for retry without starving later chats.
                failed = true;
                continue;
            }
        };
        let count = messages.len();
        for message in messages {
            runtime.intake_history(message, now - 86400.).await?;
        }
        let (app, channel) = (config.slack.workspace.clone(), chat.clone());
        store
            .transact(move |u| {
                anyhow::ensure!(
                    u.catchup_mark(&app, &channel)? == mark,
                    "Lark catch-up watermark changed"
                );
                let runs = u
                    .truncated_passes(&app, &channel)?
                    .map(|s| s.parse::<u32>())
                    .transpose()?
                    .unwrap_or(0)
                    .saturating_add(1);
                let pinned = !complete && runs < 2;
                if !complete {
                    u.note(
                        "lark_history_gap",
                        &json!({"chat":channel,"oldest":oldest,"passes":runs}).to_string(),
                        now,
                    )?;
                }
                u.keep_watermark(&Watermark {
                    workspace: app,
                    channel,
                    mark: if pinned {
                        mark.unwrap_or(oldest + 60.)
                    } else {
                        now
                    },
                    pinned,
                    truncated_passes: if pinned { runs } else { 0 },
                })?;
                u.record(
                    "lark_history_commit",
                    now,
                    &json!({"messages":count,"complete":complete}).to_string(),
                    true,
                )?;
                Ok(())
            })
            .await?;
    }
    anyhow::ensure!(!failed, "Lark history refresh failed for one or more chats");
    Ok(())
}
