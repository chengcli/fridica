//! Authoritative state of a coordinated Slack thread. Only its starter commits transitions.
use anyhow::{ensure, Context, Result};
use fridica_agent::Role;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub role: Role,
    pub generation: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Planning,
    Work,
    Review,
    Accepted,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assignment {
    pub worker: String,
    pub reviewer: Option<String>,
    pub brief: String,
    pub dependencies: Vec<String>,
    pub stage: Stage,
    pub revision: String,
    pub author: String,
    pub evidence: String,
    pub findings: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub backups: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub version: u64,
    pub goal: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub project_criteria: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub role_unavailable: BTreeSet<String>,
    pub manager: String,
    pub members: BTreeMap<String, Member>,
    pub tasks: BTreeMap<String, Assignment>,
    pub closed: bool,
    pub closure_evidence: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Appoint {
        member: String,
        role: Role,
    },
    Assign {
        id: String,
        worker: String,
        reviewer: Option<String>,
        brief: String,
        dependencies: Vec<String>,
    },
    Reassign {
        id: String,
        worker: String,
        reviewer: Option<String>,
    },
    Submit {
        id: String,
        revision: String,
        evidence: String,
    },
    Review {
        id: String,
        revision: String,
        accept: bool,
        findings: String,
    },
    Close {
        #[serde(default)]
        outcome: String,
        evidence: String,
    },
    /// Issued by the manager's host after checking the linked GitHub snapshot.
    CloseMergedPull {
        #[serde(default)]
        outcome: String,
        evidence: String,
    },
}
impl Action {
    /// Keep human work in the originating thread. The request carries only its reference.
    pub(super) fn thread_note(&self) -> Option<String> {
        match self {
            Self::Assign {
                id, worker, brief, ..
            } => Some(format!("Assignment {id} for <@{worker}>\n{brief}")),
            Self::Submit {
                id,
                revision,
                evidence,
            } => Some(format!("Submission for {id} at {revision}\n{evidence}")),
            Self::Review {
                id,
                revision,
                accept,
                findings,
            } => Some(format!(
                "Review of {id} at {revision} ({})\n{findings}",
                if *accept {
                    "accepted"
                } else {
                    "changes requested"
                }
            )),
            Self::Close { outcome, evidence } | Self::CloseMergedPull { outcome, evidence } => {
                Some(format!("{outcome}\n{evidence}"))
            }
            _ => None,
        }
    }
    pub(super) fn reference_details(&mut self, reference: &str) {
        match self {
            Self::Assign { brief, .. } => *brief = reference.into(),
            Self::Submit { evidence, .. } => *evidence = reference.into(),
            Self::Review { findings, .. } => *findings = reference.into(),
            Self::Close { outcome, evidence } | Self::CloseMergedPull { outcome, evidence } => {
                *outcome = reference.into();
                *evidence = reference.into();
            }
            _ => {}
        }
    }
}
impl Group {
    pub fn new(manager: &str, goal: String) -> Self {
        Self {
            version: 1,
            goal,
            project_criteria: BTreeMap::new(),
            role_unavailable: BTreeSet::new(),
            manager: manager.into(),
            members: BTreeMap::from([(
                manager.into(),
                Member {
                    role: Role::Manager,
                    generation: 1,
                },
            )]),
            tasks: BTreeMap::new(),
            closed: false,
            closure_evidence: String::new(),
        }
    }
    /// Only assignments the peer owns or reviews affect its local work. A
    /// transferred manager also needs the roster and all assignment stages.
    pub(super) fn for_peer(&self, peer: &str) -> Self {
        let mut view = self.clone();
        view.goal.clear();
        view.project_criteria.clear();
        view.closure_evidence.clear();
        let manager = peer == self.manager;
        if !manager {
            view.role_unavailable.clear();
            view.tasks
                .retain(|_, a| a.worker == peer || a.reviewer.as_deref() == Some(peer));
            view.members.retain(|member, _| {
                member == peer
                    || member == &self.manager
                    || view
                        .tasks
                        .values()
                        .any(|a| a.worker == *member || a.reviewer.as_ref() == Some(member))
            });
        }
        for a in view.tasks.values_mut() {
            a.brief.clear();
            a.evidence.clear();
            a.findings.clear();
            if !manager {
                a.backups.clear();
                // An unmet dependency may belong to someone else. Keep its ID
                // until accepted; absence from this view then correctly blocks work.
                a.dependencies.retain(|id| {
                    !self
                        .tasks
                        .get(id)
                        .is_some_and(|d| d.stage == Stage::Accepted)
                });
            }
        }
        view
    }
    pub fn has(&self, id: &str, role: Role) -> bool {
        self.members.get(id).is_some_and(|m| m.role == role)
    }
    fn owners(&self, worker: &str, reviewer: &Option<String>) -> Result<()> {
        ensure!(
            self.has(worker, Role::Worker),
            "worker appointment required"
        );
        ensure!(
            reviewer
                .as_ref()
                .is_none_or(|r| self.has(r, Role::Reviewer)),
            "reviewer appointment required"
        );
        Ok(())
    }
    fn ready(&self, a: &Assignment) -> bool {
        a.dependencies.iter().all(|d| {
            self.tasks
                .get(d)
                .is_some_and(|t| t.stage == Stage::Accepted)
        })
    }
    pub(super) fn next_member<'a>(&'a self, a: &'a Assignment) -> Option<&'a str> {
        if self.closed || !self.ready(a) {
            return None;
        }
        let (target, role) = match a.stage {
            Stage::Planning => (self.manager.as_str(), Role::Manager),
            Stage::Work => (a.worker.as_str(), Role::Worker),
            Stage::Review => (a.reviewer.as_deref().unwrap_or(""), Role::Reviewer),
            Stage::Accepted => return None,
        };
        let valid = self.has(target, role) && !(role == Role::Reviewer && target == a.author);
        Some(if valid { target } else { &self.manager })
    }
    pub fn actions_for(&self, member: &str) -> BTreeSet<String> {
        if self.closed {
            return BTreeSet::new();
        }
        let mut out = BTreeSet::new();
        for (id, a) in &self.tasks {
            if self.next_member(a) == Some(member) {
                out.insert(format!("{id} {:?} {} {}", a.stage, a.revision, a.findings));
            }
        }
        if self.manager == member && self.tasks.values().all(|a| a.stage == Stage::Accepted) {
            out.insert("verify the original goal and follow up on remaining work".into());
        }
        out
    }
    pub fn apply(&mut self, sender: &str, owner_override: bool, action: Action) -> Result<()> {
        ensure!(!self.closed, "group is closed");
        let manager = self.manager == sender;
        match action {
            Action::Appoint { member, role } => {
                ensure!(manager || owner_override, "only manager or owner appoints");
                if role == Role::Manager {
                    ensure!(member != self.manager, "already manager");
                    let previous = self.members.get(&member).map_or(Role::Worker, |m| m.role);
                    self.members.insert(
                        self.manager.clone(),
                        Member {
                            role: previous,
                            generation: self.version + 1,
                        },
                    );
                    self.manager = member.clone();
                } else {
                    ensure!(member != self.manager, "appoint the successor first");
                }
                ensure!(!self.has(&member, role), "appointment already current");
                self.members.insert(
                    member,
                    Member {
                        role,
                        generation: self.version + 1,
                    },
                );
            }
            Action::Assign {
                id,
                worker,
                reviewer,
                brief,
                dependencies,
            } => {
                ensure!(
                    manager && !self.tasks.contains_key(&id),
                    "new manager assignment required"
                );
                self.owners(&worker, &reviewer)?;
                ensure!(
                    !id.is_empty()
                        && id.len() <= 80
                        && !brief.trim().is_empty()
                        && brief.len() <= 2000,
                    "invalid assignment"
                );
                ensure!(
                    dependencies.iter().all(|d| self.tasks.contains_key(d)),
                    "unknown prerequisite"
                );
                self.tasks.insert(
                    id,
                    Assignment {
                        worker,
                        reviewer,
                        brief,
                        dependencies,
                        stage: Stage::Work,
                        revision: String::new(),
                        author: String::new(),
                        evidence: String::new(),
                        findings: String::new(),
                        backups: Vec::new(),
                    },
                );
            }
            Action::Reassign {
                id,
                worker,
                reviewer,
            } => {
                ensure!(manager, "manager assignment required");
                self.owners(&worker, &reviewer)?;
                let a = self.tasks.get_mut(&id).context("unknown assignment")?;
                ensure!(
                    a.stage != Stage::Accepted && (a.reviewer.is_none() || reviewer.is_some()),
                    "cannot remove required review or change accepted work"
                );
                ensure!(
                    a.stage != Stage::Review || reviewer.as_deref() != Some(&a.author),
                    "independent review required"
                );
                ensure!(
                    a.stage == Stage::Planning || a.worker != worker || a.reviewer != reviewer,
                    "assignment already current"
                );
                a.worker = worker;
                a.reviewer = reviewer;
                if a.stage == Stage::Planning {
                    a.stage = Stage::Work;
                }
            }
            Action::Submit {
                id,
                revision,
                evidence,
            } => {
                let a = self.tasks.get(&id).context("unknown assignment")?;
                ensure!(
                    self.has(sender, Role::Worker)
                        && a.worker == sender
                        && a.stage == Stage::Work
                        && self.ready(a),
                    "assignment is not ready for this worker"
                );
                ensure!(
                    !revision.trim().is_empty()
                        && revision.len() <= 256
                        && revision != a.revision
                        && !evidence.trim().is_empty(),
                    "new revision and evidence required"
                );
                let a = self.tasks.get_mut(&id).unwrap();
                a.stage = if a.reviewer.is_some() {
                    Stage::Review
                } else {
                    Stage::Accepted
                };
                a.author = sender.into();
                a.revision = revision;
                a.evidence = evidence;
                a.findings.clear();
            }
            Action::Review {
                id,
                revision,
                accept,
                findings,
            } => {
                ensure!(
                    self.has(sender, Role::Reviewer),
                    "reviewer appointment required"
                );
                let a = self.tasks.get_mut(&id).context("unknown assignment")?;
                ensure!(
                    a.stage == Stage::Review
                        && a.reviewer.as_deref() == Some(sender)
                        && sender != a.author
                        && a.revision == revision,
                    "review requires the current revision and independent reviewer"
                );
                ensure!(!findings.trim().is_empty(), "review evidence required");
                a.stage = if accept { Stage::Accepted } else { Stage::Work };
                a.findings = findings;
            }
            Action::Close { outcome, evidence } | Action::CloseMergedPull { outcome, evidence } => {
                ensure!(
                    manager && !outcome.trim().is_empty() && !evidence.trim().is_empty(),
                    "closure requires the manager to identify the completed task outcome and its verification evidence"
                );
                ensure!(
                    self.tasks.values().all(|a| a.stage == Stage::Accepted),
                    "finish outstanding assignments before closing the task"
                );
                self.closed = true;
                self.closure_evidence = format!("{outcome}\n{evidence}");
            }
        }
        self.version += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unrelated_assignments_do_not_change_a_workers_view() {
        let mut group = Group::new("UM", "private tracker goal".into());
        for member in ["UA", "UB"] {
            group
                .apply(
                    "UM",
                    false,
                    Action::Appoint {
                        member: member.into(),
                        role: Role::Worker,
                    },
                )
                .unwrap();
        }
        let before = group.for_peer("UA");
        group
            .apply(
                "UM",
                false,
                Action::Assign {
                    id: "other".into(),
                    worker: "UB".into(),
                    reviewer: None,
                    brief: "scientific manuscript".into(),
                    dependencies: vec![],
                },
            )
            .unwrap();
        let mut after = group.for_peer("UA");
        after.version = before.version;
        assert_eq!(before, after);
        let worker = group.for_peer("UB");
        assert!(worker.goal.is_empty());
        assert!(worker.tasks["other"].brief.is_empty());
        assert_eq!(worker.tasks["other"].stage, Stage::Work);
        assert_eq!(group.tasks["other"].brief, "scientific manuscript");
    }

    #[test]
    fn handover_reassigns_roles_atomically_and_reviews_bind_to_the_author_and_revision() {
        let mut group = Group::new("M", "verify".into());
        let mut apply =
            |sender: &str, raw| group.apply(sender, false, serde_json::from_value(raw).unwrap());
        for (id, role) in [("W", "worker"), ("W2", "worker"), ("R", "reviewer")] {
            apply("M", json!({"op":"appoint","member":id,"role":role})).unwrap();
        }
        apply("M",json!({"op":"assign","id":"a","worker":"W","reviewer":"R","brief":"verify","dependencies":[]})).unwrap();
        apply(
            "W",
            json!({"op":"submit","id":"a","revision":"A","evidence":"commit A"}),
        )
        .unwrap();
        apply(
            "R",
            json!({"op":"review","id":"a","revision":"A","accept":false,"findings":"fix"}),
        )
        .unwrap();
        apply(
            "W",
            json!({"op":"submit","id":"a","revision":"B","evidence":"commit B"}),
        )
        .unwrap();
        assert!(apply(
            "R",
            json!({"op":"review","id":"a","revision":"A","accept":true,"findings":"stale"})
        )
        .is_err());
        apply("M", json!({"op":"appoint","member":"W","role":"manager"})).unwrap();
        assert!(apply("M", json!({"op":"appoint","member":"R","role":"worker"})).is_err());
        apply("W", json!({"op":"appoint","member":"M","role":"manager"})).unwrap();
        apply("M", json!({"op":"appoint","member":"W","role":"reviewer"})).unwrap();
        assert!(apply(
            "M",
            json!({"op":"reassign","id":"a","worker":"W2","reviewer":"W"})
        )
        .unwrap_err()
        .to_string()
        .contains("independent review"));
        assert!(apply(
            "W",
            json!({"op":"review","id":"a","revision":"B","accept":true,"findings":"my work"})
        )
        .is_err());
        assert!(apply("M", json!({"op":"close","evidence":"premature"})).is_err());
        apply(
            "R",
            json!({"op":"review","id":"a","revision":"B","accept":true,"findings":"confirmed"}),
        )
        .unwrap();
        assert!(apply("M", json!({"op":"close","evidence":"B approved"})).is_err());
        apply("M", json!({"op":"close","outcome":"Delivered the verified revision B","evidence":"Delivery receipt for revision B"})).unwrap();
        assert_eq!(
            group
                .members
                .values()
                .filter(|m| m.role == Role::Manager)
                .count(),
            1
        );
    }
}
