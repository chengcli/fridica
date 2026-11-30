//! Enrollment is scoped to explicit member mentions from this thread's starter.
use super::*;
use crate::attention::Message;

const MAX_PEERS: usize = 12;

fn mentioned(text: &str) -> impl Iterator<Item = &str> {
    // Slack encodes quoted lines as either a literal or escaped '>'.
    let before_quote = text
        .split_inclusive('\n')
        .take_while(|line| {
            !line.trim_start().starts_with(">>>") && !line.trim_start().starts_with("&gt;&gt;&gt;")
        })
        .map(str::len)
        .sum::<usize>();
    super::super::replies::member_tags(&text[..before_quote]).filter_map(|(member, range)| {
        let line = text[..range.start].rsplit('\n').next()?.trim_start();
        (!line.starts_with('>') && !line.starts_with("&gt;")).then_some(member)
    })
}

pub(super) fn command_peers(config: &Config, roster: &str) -> Result<BTreeSet<String>> {
    let mut peers = BTreeSet::new();
    for token in roster.split_whitespace() {
        let member = super::super::replies::member_tags(token)
            .find(|(_, range)| range.start == 0 && range.end == token.len())
            .map(|(id, _)| id)
            .or_else(|| {
                config
                    .slack
                    .configured_role_peers()
                    .iter()
                    .find(|id| *id == token)
                    .map(String::as_str)
            })
            .context("select a Slack member with @")?;
        ensure!(
            member != config.owner.slack_user && config.slack.allows_role_peer(member),
            "invalid group peer"
        );
        peers.insert(member.to_owned());
    }
    ensure!(
        !peers.is_empty() && peers.len() <= MAX_PEERS,
        "invalid group roster"
    );
    Ok(peers)
}

pub(crate) fn observe_mentions(c: &mut ContextTx, msg: &Message) -> Result<()> {
    if !msg.text.contains("<@") {
        return Ok(());
    }
    let owner = &c.config.owner.slack_user;
    let command = msg.text.trim().strip_prefix("!f ");
    let text = match command {
        Some(body) => match body
            .strip_prefix("group start ")
            .and_then(|s| s.split_once(" -- "))
        {
            Some((roster, _)) => roster,
            None => return Ok(()),
        },
        None => &msg.text,
    };
    let peers: BTreeSet<_> = mentioned(text).filter(|id| *id != msg.sender).collect();
    if peers.is_empty() {
        return Ok(());
    }
    let view = c.u.thread(c.thread)?.context("missing mention thread")?;
    if view.control != "active" || view.driver == "external" {
        return Ok(());
    }
    if msg.ts != view.root_ts
        && !c
            .u
            .thread_messages(c.thread, -1)?
            .iter()
            .any(|m| m.ts == view.root_ts && m.sender == msg.sender)
    {
        return Ok(());
    }
    if msg.sender != *owner {
        if peers.contains(owner.as_str()) && c.config.slack.allows_role_peer(&msg.sender) {
            c.u.patch_context(
                c.thread,
                &json!({"role_mention_from": msg.sender}).to_string(),
            )?;
        }
        return Ok(());
    }
    // Owner commands are consumed separately by the actor with their explicit goal.
    if command.is_none() {
        let peers = peers
            .into_iter()
            .filter(|id| c.config.slack.allows_role_peer(id))
            .map(str::to_owned)
            .collect();
        let goal = msg.text[..msg.text.floor_char_boundary(1500)].to_owned();
        invite(c, peers, goal)?;
    }
    Ok(())
}

pub(super) fn invite(c: &mut ContextTx, peers: BTreeSet<String>, goal: String) -> Result<()> {
    if peers.is_empty() {
        return Ok(());
    }
    let mut l = Local::load(c.u, c.thread)?;
    if l.group.as_ref().is_some_and(|g| g.closed)
        || !l.epoch.is_empty() && l.authority != c.config.owner.slack_user
    {
        return Ok(());
    }
    if l.epoch.is_empty() {
        l.authority = c.config.owner.slack_user.clone();
        l.epoch = uuid::Uuid::new_v4().to_string();
        l.goal = goal;
    }
    let mut changed = false;
    let mut retrying = false;
    for peer in peers {
        if l.invited.contains(&peer) {
            if !l.unavailable.remove(&peer) {
                continue;
            }
            retrying = true;
        } else if l.invited.len() >= MAX_PEERS {
            continue;
        }
        l.invited.insert(peer.clone());
        l.deadlines.insert(
            peer.clone(),
            c.now + f64::from(c.config.state.project_review_interval_seconds),
        );
        l.send(c, &peer, Body::Hello)?;
        changed = true;
    }
    if retrying {
        l.refresh_roster(c)?;
    }
    if changed {
        l.clock(c)?;
    }
    Ok(())
}
