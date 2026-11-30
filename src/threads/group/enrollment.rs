//! The starter owns initial manager enrollment and invites peers by explicit mention.
use super::*;
use crate::attention::Message;

const MAX_PEERS: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Enrollment {
    Member,
    App,
}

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

pub(super) fn parse_start<'a>(starter: &str, text: &'a str) -> Result<(BTreeSet<String>, &'a str)> {
    let (roster, goal) = text
        .split_once(" -- ")
        .context("use group start @peer ... -- goal")?;
    ensure!(
        !goal.trim().is_empty() && goal.len() <= 1500,
        "invalid group goal"
    );
    let mut peers = BTreeSet::new();
    for token in roster.split_whitespace() {
        let member = super::super::replies::member_tags(token)
            .find(|(_, range)| range.start == 0 && range.end == token.len())
            .map(|(id, _)| id)
            .context("select a Slack member with @")?;
        ensure!(member != starter, "cannot invite the starter");
        peers.insert(member.to_owned());
    }
    ensure!(
        !peers.is_empty() && peers.len() <= MAX_PEERS,
        "invalid group roster"
    );
    Ok((peers, goal))
}

/// Returns true when this recipient handled a group command through the private protocol.
pub(crate) fn observe_message(c: &mut ContextTx, msg: &Message, kind: Enrollment) -> Result<bool> {
    let owner = &c.config.owner.slack_user;
    let appoint_starter = kind == Enrollment::App && msg.sender == *owner;
    if !appoint_starter && !msg.text.contains("<@") {
        return Ok(false);
    }
    let command = msg
        .text
        .trim()
        .split_once(char::is_whitespace)
        .filter(|(prefix, _)| *prefix == "!f")
        .map(|(_, body)| body.trim());
    let (peers, goal) = if let Some(command) = command {
        // A directly authored owner command goes through the thread actor.
        if msg.sender == *owner && kind == Enrollment::Member {
            return Ok(false);
        }
        let Some(invitation) = command
            .strip_prefix("group start ")
            .and_then(|s| parse_start(&msg.sender, s).ok())
        else {
            return Ok(false);
        };
        invitation
    } else {
        let peers = mentioned(&msg.text)
            .filter(|id| *id != msg.sender)
            .map(str::to_owned)
            .collect();
        (peers, &msg.text[..msg.text.floor_char_boundary(1500)])
    };
    if (peers.is_empty() && !appoint_starter) || (msg.sender != *owner && !peers.contains(owner)) {
        return Ok(false);
    }
    let view = c.u.thread(c.thread)?.context("missing mention thread")?;
    if view.control != "active" || view.driver == "external" {
        return Ok(false);
    }
    if msg.ts != view.root_ts
        && !c
            .u
            .thread_messages(c.thread, -1)?
            .iter()
            .any(|m| m.ts == view.root_ts && m.sender == msg.sender)
    {
        return Ok(false);
    }
    if msg.sender != *owner {
        if !crate::config::loader::slack_id(&msg.sender, "UW") {
            return Ok(false);
        }
        c.u.patch_context(
            c.thread,
            &json!({"role_mention_from": msg.sender}).to_string(),
        )?;
        return Ok(command.is_some());
    }
    invite(c, peers, goal.to_owned(), kind)?;
    Ok(false)
}

pub(super) fn invite(
    c: &mut ContextTx,
    peers: BTreeSet<String>,
    goal: String,
    kind: Enrollment,
) -> Result<()> {
    let mut l = Local::load(c.u, c.thread)?;
    if l.group
        .as_ref()
        .is_some_and(|g| g.closed || kind == Enrollment::App)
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
    if kind == Enrollment::App {
        l.manager_pending = true;
        activate(c, &mut l)?;
        changed = true;
    }
    if changed {
        l.clock(c)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_start_requires_explicit_member_mentions() {
        let (peers, goal) =
            parse_start("UOWNER", "<@UWORK> <@UREVIEW|Sam> <@UWORK> -- Verify").unwrap();
        assert_eq!(goal, "Verify");
        assert_eq!(peers, BTreeSet::from(["UWORK".into(), "UREVIEW".into()]));
        for roster in ["UWORK", "@Sam", "<!channel>", "`<@UWORK>`", "<@UOWNER>"] {
            assert!(
                parse_start("UOWNER", &format!("{roster} -- Verify")).is_err(),
                "{roster}"
            );
        }
    }
}
