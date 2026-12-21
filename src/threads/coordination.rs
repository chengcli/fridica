//! Single-owner command processing. The reducer performs no I/O outside the unit of work.
//! Authenticate each event outside the protocol. Never accept a principal
//! from a planner, a message body or a peer-supplied snapshot.
use anyhow::{ensure, Context, Result};
use fridica_core::{
    coordination::campaign::{Campaign, Charter, Command, Dispatch, DispatchAction},
    store::{CoordinationRecord, Unit},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
pub mod gateway;

/// Bound by the caller to one verified installation and its canonical actor.
#[derive(Clone, Copy)]
pub struct Principal<'a> {
    pub installation: &'a str,
    pub actor: &'a str,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub command_id: String,
    pub expected: u64,
    pub operation: Operation,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Establish {
        charter: Charter,
    },
    Campaign {
        command: Command,
    },
    Effect {
        intent: Intent,
        action: DispatchAction,
    },
}

/// The caller must resolve immutable resource IDs and hash the normalized
/// operation, including the verified decision basis, before reserving.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub resource: String,
    pub operation: OperationKind,
    pub payload_digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    JiraTransition,
    JiraAssignment,
    JiraComment,
    SlackBoard,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Projection {
    pub campaign: Campaign,
    effects: BTreeMap<String, Dispatch>,
}

#[derive(Debug)]
pub struct Receipt {
    pub revision: u64,
    pub replayed: bool,
    pub projection: Projection,
    /// True only for the transaction that first reserved the effect.
    /// No external call may be issued until that transaction commits.
    pub reserved: bool,
}

/// Display-only summary. Treat all identifiers as plain text at the Slack
/// boundary and disable automatic mentions and link expansion.
#[derive(Debug, Serialize)]
pub struct Board<'a> {
    pub manager: &'a str,
    pub epoch: u64,
    pub head: &'a str,
    pub vacant: Vec<&'a str>,
    pub awaiting_acceptance: Vec<(&'a str, &'a str)>,
    pub ready: bool,
    pub decided: bool,
    pub unresolved_effects: usize,
}

impl Projection {
    pub fn board(&self) -> Board<'_> {
        let c = &self.campaign;
        Board {
            manager: c.manager(),
            epoch: c.epoch(),
            head: c.head(),
            vacant: c.vacancies(),
            awaiting_acceptance: c.pending(),
            ready: c.ready(),
            decided: c.decided(),
            unresolved_effects: self
                .effects
                .values()
                .filter(|v| matches!(v, Dispatch::InFlight | Dispatch::Unknown | Dispatch::Manual))
                .count(),
        }
    }
    pub fn effect(&self, intent: &Intent) -> Result<Option<&Dispatch>> {
        Ok(self.effects.get(&digest(intent)?))
    }
}

pub(crate) fn digest(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

fn valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 512 && id.trim() == id && !id.chars().any(char::is_control)
}

/// Apply one command in a storage transaction. The host supplies the campaign
/// ID and trusted root writer from an independently verified binding. Reusing
/// the origin + command ID with a changed actor or payload is a conflict.
/// Returning an old receipt can never grant a second dispatch.
pub fn apply(
    u: &mut dyn Unit,
    campaign_id: &str,
    writer: &str,
    source: Principal<'_>,
    proposal: Proposal,
    now: f64,
) -> Result<Receipt> {
    ensure!(
        now.is_finite()
            && [
                campaign_id,
                writer,
                source.installation,
                source.actor,
                &proposal.command_id
            ]
            .into_iter()
            .all(valid),
        "invalid command envelope"
    );
    let stream = format!("campaign/v1/{campaign_id}");
    let fingerprint = digest(&(source.actor, writer, &proposal))?;
    if let Some(old) = u.decision_receipt(&stream, source.installation, &proposal.command_id)? {
        ensure!(
            old.digest == fingerprint,
            "command ID reused for different input"
        );
        return Ok(Receipt {
            revision: old.revision.try_into()?,
            projection: serde_json::from_str(&old.projection)?,
            replayed: true,
            reserved: false,
        });
    }
    let latest = u.latest_decision(&stream)?;
    let revision = latest.as_ref().map_or(0, |r| r.revision);
    ensure!(
        u64::try_from(revision)? == proposal.expected,
        "stale campaign revision"
    );
    let mut reserved = false;
    let projection = if let Some(old) = latest {
        let mut p: Projection = serde_json::from_str(&old.projection)?;
        ensure!(
            p.campaign.writer() == writer,
            "writer transfer requires a separate handoff"
        );
        match proposal.operation {
            Operation::Establish { .. } => anyhow::bail!("campaign already exists"),
            Operation::Campaign { command } => {
                p.campaign = p.campaign.apply(source.actor, command)?;
            }
            Operation::Effect { intent, action } => {
                ensure!(source.actor == writer, "only the root writer may dispatch");
                ensure!(
                    valid(&intent.resource)
                        && intent.payload_digest.len() == 64
                        && intent
                            .payload_digest
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                    "invalid effect basis"
                );
                let key = digest(&intent)?;
                let prior = p.effects.get(&key).cloned().unwrap_or_default();
                reserved = matches!(action, DispatchAction::Reserve { .. });
                if reserved {
                    ensure!(
                        p.campaign.decided() && p.campaign.ready(),
                        "decision not current"
                    );
                    ensure!(
                        !p.effects.values().any(|d| matches!(
                            d,
                            Dispatch::InFlight | Dispatch::Unknown | Dispatch::Manual
                        )),
                        "resolve outstanding effect first"
                    );
                } else {
                    ensure!(prior != Dispatch::Free, "no such reservation");
                }
                p.effects
                    .insert(key, prior.apply(action, proposal.expected)?);
            }
        }
        p
    } else {
        let Operation::Establish { charter } = proposal.operation else {
            anyhow::bail!("no trusted campaign binding");
        };
        ensure!(
            source.actor == writer && charter.writer == writer,
            "unauthorized campaign binding"
        );
        Projection {
            campaign: Campaign::new(charter)?,
            effects: BTreeMap::new(),
        }
    };
    let revision = revision.checked_add(1).context("revision exhausted")?;
    let row = CoordinationRecord {
        stream,
        revision,
        origin: source.installation.to_owned(),
        command_id: proposal.command_id,
        digest: fingerprint,
        projection: serde_json::to_string(&projection)?,
        created: now,
    };
    ensure!(u.append_decision(&row)?, "campaign advanced concurrently");
    Ok(Receipt {
        revision: revision.try_into()?,
        projection,
        replayed: false,
        reserved,
    })
}
