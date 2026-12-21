//! Pilot boundary for one authorized status transition. The host owns the
//! verified root and workflow selection. This has no model-facing endpoint.
//! All dispatchers for a Jira site must share the same resource journal.
use super::{apply, digest, Intent, Operation, OperationKind, Principal, Proposal};
use crate::core::{
    coordination::campaign::DispatchAction,
    delivery::AdapterFuture,
    store::{transact, CoordinationRecord, Store, Unit},
    time::Clock,
};
use anyhow::{ensure, Context, Result};
use fridica_agent::jira::{self, Coverage, TransitionOutcome};
use serde::{Deserialize, Serialize};

/// Supplied by the trusted host, including the exact operation it authorized.
/// A canonical site origin avoids different locks for cloud UUID vs site URL.
#[derive(Clone, Serialize, Deserialize)]
pub struct AuthorizedTransition {
    pub campaign: String,
    pub installation: String,
    pub writer: String,
    pub revision: u64,
    pub site: String,
    pub issue: u64,
    pub transition: u64,
    pub from_status: u64,
    pub from_updated: String,
    pub to_status: u64,
}

pub struct Status {
    pub id: u64,
    pub updated: String,
}

pub trait Jira: Sync {
    fn read<'a>(&'a self, site: &'a str, issue: u64) -> AdapterFuture<'a, Result<Status>>;
    fn attempt<'a>(
        &'a self,
        request: &'a AuthorizedTransition,
    ) -> AdapterFuture<'a, TransitionOutcome>;
}

/// Grant this adapter only to the designated Jira writer. Planning workers
/// never receive this object or a general-purpose MCP tool interface.
pub struct Writer<'a> {
    pub token: &'a str,
    pub email: &'a str,
}

impl Jira for Writer<'_> {
    fn read<'a>(&'a self, site: &'a str, issue: u64) -> AdapterFuture<'a, Result<Status>> {
        Box::pin(async move {
            let board = jira::Board::connect(self.token, self.email).await?;
            let page = board
                .search_with_coverage(
                    site,
                    &format!("id = {issue}"),
                    &["status", "updated"],
                    Some("full"),
                    2,
                )
                .await;
            board.close().await;
            let page = page?;
            ensure!(
                page.coverage == Coverage::Complete && page.issues.len() == 1,
                "incomplete transition readback"
            );
            let row = &page.issues[0];
            ensure!(
                row["id"].as_str().and_then(|s| s.parse().ok()) == Some(issue),
                "wrong Jira issue"
            );
            let fields = &row["fields"];
            Ok(Status {
                id: fields["status"]["id"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .context("missing Jira status")?,
                updated: fields["updated"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .context("missing Jira revision")?
                    .into(),
            })
        })
    }
    fn attempt<'a>(
        &'a self,
        request: &'a AuthorizedTransition,
    ) -> AdapterFuture<'a, TransitionOutcome> {
        Box::pin(async move {
            jira::transition_once(
                self.token,
                self.email,
                jira::Transition {
                    cloud_id: &request.site,
                    issue_id: &request.issue.to_string(),
                    transition_id: &request.transition.to_string(),
                },
            )
            .await
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A fresh read established the requested postcondition. It does not
    /// identify which actor caused that state.
    Satisfied,
    /// This exact operation already has an accepted receipt.
    Recorded,
    /// Leave the target quarantined. No reply or lease expiry permits retry.
    NeedsReview,
    /// The adapter positively established that the mutation was never sent.
    /// A new plan with a fresh campaign revision may proceed.
    NotSent,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Reserved,
    Unknown,
    Confirmed,
    NotSent,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    phase: Phase,
    request: AuthorizedTransition,
}

impl AuthorizedTransition {
    fn resource(&self) -> String {
        format!("jira/v1/{}/{}", self.site, self.issue)
    }

    fn record(
        &self,
        u: &mut dyn Unit,
        now: f64,
        phase: &str,
        revision: u64,
        action: DispatchAction,
    ) -> Result<bool> {
        let id = digest(self)?;
        let operation = Operation::Effect {
            intent: Intent {
                resource: self.resource(),
                operation: OperationKind::JiraTransition,
                payload_digest: id.clone(),
            },
            action,
        };
        let receipt = apply(
            u,
            &self.campaign,
            &self.writer,
            Principal {
                installation: &self.installation,
                actor: &self.writer,
            },
            Proposal {
                command_id: format!("{phase}/{id}"),
                expected: revision,
                operation,
            },
            now,
        )?;
        Ok(receipt.reserved)
    }

    fn mark(&self, u: &mut dyn Unit, now: f64, phase: Phase) -> Result<()> {
        let stream = self.resource();
        let revision = u
            .latest_decision(&stream)?
            .map_or(0, |r| r.revision)
            .checked_add(1)
            .context("resource revision exhausted")?;
        let id = digest(self)?;
        let state = match phase {
            Phase::Reserved => "reserved",
            Phase::Unknown => "unknown",
            Phase::Confirmed => "confirmed",
            Phase::NotSent => "not_sent",
        };
        let record = CoordinationRecord {
            stream,
            revision,
            origin: self.installation.clone(),
            command_id: format!("{state}/{id}"),
            digest: id,
            projection: serde_json::to_string(&Journal {
                phase,
                request: self.clone(),
            })?,
            created: now,
        };
        ensure!(
            u.append_decision(&record)?,
            "resource advanced during reservation"
        );
        Ok(())
    }
}

/// The network boundary is outside both transactions. A crash at any
/// point after reservation leaves a durable hold. Re-running the same plan
/// can reconcile that hold but cannot trigger another remote call.
pub async fn execute(
    store: &dyn Store,
    adapter: &dyn Jira,
    clock: &dyn Clock,
    request: AuthorizedTransition,
) -> Result<Outcome> {
    let tenant = request
        .site
        .strip_prefix("https://")
        .and_then(|s| s.strip_suffix(".atlassian.net"))
        .context("invalid Jira site")?;
    ensure!(
        !tenant.is_empty()
            && tenant
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !request.from_updated.is_empty()
            && request.issue > 0
            && request.transition > 0
            && request.from_status > 0
            && request.to_status > 0
            && request.from_status != request.to_status,
        "invalid transition"
    );
    // A competing campaign can acquire *and release* the resource during
    // this read. Comparing just the latest phase would then permit a stale
    // operation, or reconcile a request from an observation before its send.
    let resource = request.resource();
    let basis = transact(store, move |u| {
        Ok(u.latest_decision(&resource)?.map(|r| r.revision))
    })
    .await?;
    let before = adapter.read(&request.site, request.issue).await?;
    let plan = request.clone();
    let now = clock.now();
    enum Step {
        Send,
        Reconcile,
        Recorded,
    }
    let observed = before.id;
    let step = transact(store, move |u| {
        let stream = plan.resource();
        let id = digest(&plan)?;
        if u.decision_receipt(&stream, &plan.installation, &format!("confirmed/{id}"))?
            .is_some()
        {
            return Ok(Step::Recorded);
        }
        let latest = u.latest_decision(&stream)?;
        ensure!(
            latest.as_ref().map(|r| r.revision) == basis,
            "resource changed during Jira read"
        );
        if let Some(last) = latest {
            let prior: Journal = serde_json::from_str(&last.projection)?;
            if matches!(prior.phase, Phase::Unknown | Phase::Reserved) {
                ensure!(
                    last.digest == id,
                    "resolve the earlier issue transition first"
                );
                // An attempt may still be running. Startup recovery moves
                // an orphaned reservation to unknown after draining the writer.
                ensure!(prior.phase == Phase::Unknown, "transition still in flight");
                return Ok(Step::Reconcile);
            }
        }
        ensure!(
            before.id == plan.from_status && before.updated == plan.from_updated,
            "Jira issue changed before reservation"
        );
        ensure!(
            plan.record(
                u,
                now,
                "reserve",
                plan.revision,
                DispatchAction::Reserve {
                    observed_revision: plan.revision
                }
            )?,
            "replayed reservation"
        );
        plan.mark(u, now, Phase::Reserved)?;
        Ok(Step::Send)
    })
    .await?;
    let (satisfied, not_sent) = match step {
        Step::Recorded => return Ok(Outcome::Recorded),
        Step::Reconcile => (observed == request.to_status, false),
        Step::Send => {
            // A timeout can follow remote application. Even a positive tool
            // response requires an independent read of the exact issue.
            let attempted = adapter.attempt(&request).await;
            (
                attempted != TransitionOutcome::NotSent
                    && adapter
                        .read(&request.site, request.issue)
                        .await
                        .is_ok_and(|s| s.id == request.to_status),
                attempted == TransitionOutcome::NotSent,
            )
        }
    };
    let now = clock.now();
    transact(store, move |u| {
        let last = u
            .latest_decision(&request.resource())?
            .context("missing issue reservation")?;
        ensure!(
            last.digest == digest(&request)?,
            "issue reservation superseded"
        );
        let prior: Journal = serde_json::from_str(&last.projection)?;
        if prior.phase == Phase::Confirmed {
            return Ok(Outcome::Recorded);
        }
        let revision = u
            .latest_decision(&format!("campaign/v1/{}", request.campaign))?
            .context("missing campaign")?
            .revision
            .try_into()?;
        if not_sent {
            request.record(
                u,
                now,
                "not_sent",
                revision,
                DispatchAction::RejectBeforeSend,
            )?;
            request.mark(u, now, Phase::NotSent)?;
            Ok(Outcome::NotSent)
        } else if satisfied {
            request.record(
                u,
                now,
                "confirm",
                revision,
                DispatchAction::Confirm {
                    receipt: format!("verified-status/{}", request.to_status),
                },
            )?;
            request.mark(u, now, Phase::Confirmed)?;
            Ok(Outcome::Satisfied)
        } else {
            if prior.phase == Phase::Reserved {
                request.record(u, now, "unknown", revision, DispatchAction::Uncertain)?;
                request.mark(u, now, Phase::Unknown)?;
            }
            Ok(Outcome::NeedsReview)
        }
    })
    .await
}

/// Startup only, after acquiring the installation's exclusive writer lock.
/// An interrupted call may have reached Jira even if no response was saved.
/// Never hand out another send permit while recovering it.
pub fn recover_interrupted(
    u: &mut dyn Unit,
    site: &str,
    issue: u64,
    now: f64,
) -> Result<Option<AuthorizedTransition>> {
    let stream = format!("jira/v1/{site}/{issue}");
    let Some(last) = u.latest_decision(&stream)? else {
        return Ok(None);
    };
    let Journal { request, phase } = serde_json::from_str(&last.projection)?;
    ensure!(
        last.digest == digest(&request)? && request.resource() == stream,
        "issue receipt mismatch"
    );
    if phase == Phase::Reserved {
        let revision = u
            .latest_decision(&format!("campaign/v1/{}", request.campaign))?
            .context("missing campaign")?
            .revision
            .try_into()?;
        request.record(u, now, "restart", revision, DispatchAction::Restart)?;
        request.mark(u, now, Phase::Unknown)?;
    }
    Ok(matches!(phase, Phase::Reserved | Phase::Unknown).then_some(request))
}
