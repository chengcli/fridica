//! An owner can retire an interim progress notice once the job ends. Delivery
//! remains ambiguous. A separate receipt records the decision never to retry.
use crate::threads::coordination::digest;
use anyhow::Result;
use fridica_core::store::{CoordinationRecord, PostView, Unit};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn stream(post: &PostView) -> Result<String> {
    // Tie the receipt to this exact post and delivery attempt. No Slack text
    // or replay payload needs to be copied into the ledger.
    Ok(format!("outbox-progress/v1/{}", digest(post)?))
}

fn notice(u: &mut dyn Unit, id: i64) -> Result<Option<PostView>> {
    let Some(post) = u.outbox_post(id)?.filter(|p| p.kind == "notice") else {
        return Ok(None);
    };
    Ok(u.thread_posts(&post.session)?
        .into_iter()
        .find(|p| p.id == id && p.state == "ambiguous"))
}

pub(super) fn acknowledged(u: &mut dyn Unit, id: i64) -> Result<bool> {
    let Some(post) = notice(u, id)? else {
        return Ok(false);
    };
    Ok(u.latest_decision(&stream(&post)?)?.is_some())
}

/// Count only receipts matching current ambiguous rows. Historical receipts
/// cannot mask a different failed delivery.
pub(super) fn acknowledged_ids(u: &mut dyn Unit, problems: i64) -> Result<BTreeSet<i64>> {
    if problems == 0 {
        return Ok(BTreeSet::new());
    }
    let posts = u.posts(&["ambiguous".into()], usize::try_from(problems)?)?;
    receipts(u, &posts)
}

pub(super) fn receipts(u: &mut dyn Unit, posts: &[PostView]) -> Result<BTreeSet<i64>> {
    let mut ids = BTreeSet::new();
    for post in posts {
        if post.kind == "notice"
            && post.state == "ambiguous"
            && u.latest_decision(&stream(post)?)?.is_some()
        {
            ids.insert(post.id);
        }
    }
    Ok(ids)
}

/// The only admissible shape is the notice produced by threads::progress.
fn progress_job(post: &PostView, owner: &str) -> Option<(String, String)> {
    let inbox = post
        .idem_key
        .strip_suffix(":progress")?
        .parse::<i64>()
        .ok()?;
    let meta: Value = serde_json::from_str(post.meta_json.as_deref()?).ok()?;
    let job = meta["job"].as_str()?;
    let worker = meta["worker"].as_str()?;
    if post.kind != "notice"
        || post.state != "ambiguous"
        || inbox <= 0
        || post.idem_key != format!("{inbox}:progress")
        || job.is_empty()
        || worker.is_empty()
        || meta
            != json!({"kind":"progress","v":2,"job":job,"worker":worker,
            "session":post.session_id,"owner":owner})
        || post.has_file
        || !post.filename.is_empty()
        || !post.after.is_empty()
        || post.trigger_class != "legacy"
        || !post.trigger_event.is_empty()
        || post.answers_json != "[]"
        || !post.sent_ts.is_empty()
        || post.delivered_at.is_some()
    {
        return None;
    }
    Some((job.into(), worker.into()))
}

pub(super) fn acknowledge(
    u: &mut dyn Unit,
    id: i64,
    attempt: i64,
    owner: &str,
    reason: &str,
    now: f64,
) -> Result<bool> {
    let Some(post) = notice(u, id)?.filter(|p| p.attempts == attempt) else {
        return Ok(false);
    };
    let stream = stream(&post)?;
    let command = digest(&(&stream, 0, owner, reason))?;
    if let Some(receipt) = u.latest_decision(&stream)? {
        return Ok(receipt.digest == command);
    }
    let Some((job_id, worker)) = progress_job(&post, owner) else {
        return Ok(false);
    };
    let Some(job) = u.feed_job(&job_id)? else {
        return Ok(false);
    };
    let Some(thread) = u.thread(&post.session_id)? else {
        return Ok(false);
    };
    if job.session != post.session_id
        || job.worker != worker
        || !matches!(
            job.status.as_str(),
            "done" | "failed" | "interrupted" | "cancelled"
        )
        || post.channel != thread.channel
        || post.thread_ts.as_deref() != Some(&thread.root_ts)
    {
        return Ok(false);
    }
    // The store blocks dependents when delivery becomes ambiguous, including
    // posts queued later. Never remove their prerequisite from owner attention.
    let problems = usize::try_from(u.status()?.problem_posts)?;
    if u.posts(&["blocked".into()], problems)?
        .iter()
        .any(|p| p.after == post.idem_key)
    {
        return Ok(false);
    }
    let details = json!({"id":id,"attempt":attempt,"state":"ambiguous","owner":owner,
        "job":job_id,"session":post.session_id,"reason":reason})
    .to_string();
    if !u.append_decision(&CoordinationRecord {
        stream,
        revision: 1,
        origin: owner.into(),
        command_id: "acknowledge".into(),
        digest: command,
        projection: details.clone(),
        created: now,
    })? {
        return Ok(false);
    }
    u.audit_control(
        now,
        "owner",
        "outbox.acknowledge",
        &id.to_string(),
        &details,
    )?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_standalone_progress_is_eligible() {
        let plain = PostView {
            kind: "notice".into(),
            state: "ambiguous".into(),
            idem_key: "4:progress".into(),
            session_id: "thread".into(),
            trigger_class: "legacy".into(),
            answers_json: "[]".into(),
            meta_json: Some(
                json!({"kind":"progress","owner":"U1","session":"thread",
                "job":"j","worker":"w","v":2})
                .to_string(),
            ),
            ..Default::default()
        };
        assert_eq!(progress_job(&plain, "U1"), Some(("j".into(), "w".into())));
        assert!(progress_job(&plain, "U2").is_none());
        for mutate in [
            |p: &mut PostView| p.kind = "reply".into(),
            |p: &mut PostView| p.kind = "approval".into(),
            |p: &mut PostView| p.state = "failed".into(),
            |p: &mut PostView| p.idem_key = "4:approval".into(),
            |p: &mut PostView| p.meta_json = Some(json!({"kind":"approval"}).to_string()),
            |p: &mut PostView| p.session_id = "another".into(),
            |p: &mut PostView| p.has_file = true,
            |p: &mut PostView| p.filename = "report.pdf".into(),
            |p: &mut PostView| p.after = "prerequisite".into(),
            |p: &mut PostView| p.trigger_class = "owner".into(),
            |p: &mut PostView| p.answers_json = json!(["obligation"]).to_string(),
            |p: &mut PostView| p.sent_ts = "100.2".into(),
        ] {
            let mut post = plain.clone();
            mutate(&mut post);
            assert!(progress_job(&post, "U1").is_none(), "{post:?}");
        }
    }
}
