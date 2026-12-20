//! Read-only Slack history paging and durable catch-up watermarks. The injected
//! transport must authenticate requests, disable automatic retries, and bound
//! response bytes before decoding. No network client or scheduler lives here.
use super::{
    ingress::{normalize, timestamp, ENVELOPE_LIMIT},
    receiver::Receiver,
};
use crate::{attention, threads::coordination::digest};
use anyhow::{bail, ensure, Context, Result};
use fridica_core::store::{CoordinationRecord, Store as _, Unit, Watermark};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;

pub const WINDOW: f64 = 3600.;
pub const RECENT: f64 = 900.;
pub const MAX_WINDOW: f64 = 7. * 86400.;
const OVERLAP: f64 = 60.;
const DAY: f64 = 86400.;
const PAGES: usize = 10;
const KNOWN_MARGIN: i64 = 50;
const CORPUS_LIMIT: usize = 32 * 1024 * 1024;

// Keep the channel and the first 200 missing reply scopes individually.
// A larger outage still leaves a visible, conservative manual-review marker.
const MAX_ROOT_GAPS: usize = 200;
const HISTORY: &str = "history";
const OVERFLOW: &str = "additional_roots";

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    Truncated,
    Refused,
    OutsideWindow,
    ManualReview,
}

#[derive(Serialize, Deserialize)]
struct Gap {
    since: f64,
    reason: Reason,
}

/// Each scope is either channel history or a thread root timestamp. Store
/// the oldest uncertain boundary, never a cursor or message content.
struct Gaps {
    stream: String,
    revision: i64,
    unresolved: BTreeMap<String, Gap>,
    changed: bool,
}

impl Gaps {
    fn load(u: &mut dyn Unit, workspace: &str, channel: &str) -> Result<Self> {
        let stream = format!("slack-gaps/v1/{workspace}/{channel}");
        let record = u.latest_decision(&stream)?;
        let unresolved = record
            .as_ref()
            .map(|r| serde_json::from_str(&r.projection))
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            stream,
            revision: record.map_or(0, |r| r.revision),
            unresolved,
            changed: false,
        })
    }

    /// A normal overlapping pass can backfill a gap at no extra API cost.
    /// A complete *newer* window or a skipped root cannot close an older one.
    fn observe(&mut self, scope: &str, oldest: f64, missing: Option<Reason>) {
        if self
            .unresolved
            .get(scope)
            .is_some_and(|gap| oldest > gap.since)
        {
            return;
        }
        let Some(reason) = missing else {
            self.changed |= self.unresolved.remove(scope).is_some();
            return;
        };
        let tracked_roots = self.unresolved.len()
            - usize::from(self.unresolved.contains_key(HISTORY))
            - usize::from(self.unresolved.contains_key(OVERFLOW));
        let (scope, reason) = if scope != HISTORY
            && !self.unresolved.contains_key(scope)
            && (scope.len() > 32 || tracked_roots >= MAX_ROOT_GAPS)
        {
            (OVERFLOW, Reason::ManualReview)
        } else {
            (scope, reason)
        };
        if self
            .unresolved
            .get(scope)
            .is_none_or(|gap| oldest < gap.since)
        {
            self.unresolved.insert(
                scope.to_owned(),
                Gap {
                    since: oldest,
                    reason,
                },
            );
            self.changed = true;
        }
    }

    fn commit(self, u: &mut dyn Unit, now: f64) -> Result<()> {
        // A pinned mark can stay identical across two different passes.
        let current = u.latest_decision(&self.stream)?.map_or(0, |r| r.revision);
        ensure!(
            self.revision == current,
            "catch-up gaps changed during pass"
        );
        if self.changed {
            let revision = current.checked_add(1).context("gap revision exhausted")?;
            let record = CoordinationRecord {
                stream: self.stream,
                revision,
                origin: "local-catchup".into(),
                command_id: revision.to_string(),
                digest: digest(&self.unresolved)?,
                projection: serde_json::to_string(&self.unresolved)?,
                created: now,
            };
            ensure!(u.append_decision(&record)?, "catch-up gap conflict");
        }
        Ok(())
    }
}

/// Read-only status for configured channels. Root samples are bounded.
pub(crate) fn gap_status(u: &mut dyn Unit, workspace: &str, channels: &[String]) -> Result<Value> {
    let mut status = json!({});
    for channel in channels {
        let mut gaps = Gaps::load(u, workspace, channel)?.unresolved;
        if gaps.is_empty() {
            continue;
        }
        let history = gaps.remove(HISTORY);
        let overflow = gaps.remove(OVERFLOW);
        let count = gaps.len();
        let roots: BTreeMap<_, _> = gaps.into_iter().take(10).collect();
        status[channel] = json!({"history":history,"tracked_roots":count,
            "root_sample":roots,"additional_roots":overflow});
    }
    Ok(status)
}

pub use fridica_slack::history::{History, HistoryFailure, Method, PageRequest};
#[derive(Debug, Default, PartialEq)]
pub struct Progress {
    pub added: usize,
    pub incomplete_channels: Vec<String>,
}
pub struct Catchup<H: History> {
    receiver: Receiver,
    history: Arc<H>,
    pass: Arc<Mutex<()>>,
    timeout: Duration,
}
impl<H: History> Clone for Catchup<H> {
    fn clone(&self) -> Self {
        Self {
            receiver: self.receiver.clone(),
            history: self.history.clone(),
            pass: self.pass.clone(),
            timeout: self.timeout,
        }
    }
}
struct Start {
    oldest: f64,
    roots: Vec<String>,
    mark: Option<f64>,
    gaps: Gaps,
}
impl<H: History> Catchup<H> {
    pub fn new(receiver: Receiver, history: Arc<H>, timeout: Duration) -> Result<Self> {
        if timeout.is_zero() {
            bail!("history timeout must be positive");
        }
        Ok(Self {
            receiver,
            history,
            pass: Arc::new(Mutex::new(())),
            timeout,
        })
    }
    /// The messages among `payloads` that the store already holds, as
    /// (thread, timestamp). One the lookup misses still goes to intake, which
    /// drops it again.
    async fn known(&self, payloads: &[Value]) -> Result<BTreeSet<(String, String)>> {
        let mut read = BTreeMap::<String, i64>::new();
        for payload in payloads {
            if self.receiver.scoped(payload) {
                if let Some(message) = normalize(payload, "catchup") {
                    *read.entry(message.session_id()).or_default() += 1;
                }
            }
        }
        if read.is_empty() {
            return Ok(BTreeSet::new());
        }
        self.receiver
            .store
            .transact(move |u| {
                let mut known = BTreeSet::new();
                for (session, count) in read {
                    // What is kept from this window is among what Slack just
                    // returned, so the thread's newest rows cover it. The
                    // margin is for messages deleted in Slack since.
                    for message in u.thread_messages(&session, count + KNOWN_MARGIN)? {
                        known.insert((session.clone(), message.ts));
                    }
                }
                Ok(known)
            })
            .await
    }
    /// Keep one service per daemon. Clones serialize passes. `started_at` is the
    /// daemon start, so a new live event cannot hide the pre-start outage window.
    pub async fn run(&self, window: f64, started_at: Option<f64>) -> Result<Progress> {
        let _guard = self.pass.lock().await;
        let now = self.receiver.clock.now();
        if !now.is_finite()
            || !window.is_finite()
            || window <= 0.
            || started_at.is_some_and(|s| !s.is_finite())
        {
            bail!("invalid catch-up window");
        }
        let mut progress = Progress::default();
        for channel in &self.receiver.config.slack.channels {
            let mut start = self.start(channel, window, now, started_at).await?;
            let (payloads, complete, gaps) = self.recent(channel, &mut start).await?;
            let known = self.known(&payloads).await?;
            let mut prepared = vec![];
            let mut dropped = vec![];
            let mut first_read = now;
            for payload in payloads {
                if !self.receiver.scoped(&payload) {
                    continue;
                }
                let timestamp = payload["event"]["ts"]
                    .as_str()
                    .context("missing catch-up timestamp")?
                    .parse::<f64>()?;
                first_read = first_read.min(timestamp);
                if let Some(message) = normalize(&payload, "catchup") {
                    // Every pass rereads its overlap, 15 minutes of each
                    // channel on the periodic one. A message already kept is
                    // not an arrival: it takes no ID and leaves no event.
                    if known.contains(&(message.session_id(), message.ts.clone())) {
                        continue;
                    }
                    let cutoff = now - DAY;
                    let route = if timestamp >= cutoff {
                        self.receiver.owner_instruction(&message, &payload["event"])
                    } else {
                        None
                    }
                    .map_or(
                        attention::Intake::Catchup(cutoff),
                        attention::Intake::OwnerInstruction,
                    );
                    prepared.push((message, self.receiver.ids.next("obligation"), route));
                } else if payload["event"]["text"].as_str().is_some_and(|text| {
                    text.contains(&format!("<@{}>", self.receiver.config.owner.slack_user))
                }) {
                    dropped.push(json!({"event_id":payload["event_id"],"reason":"unsupported_message","source":"catchup"}));
                }
            }
            let config = self.receiver.config.clone();
            let channel = channel.clone();
            let incomplete_channel = channel.clone();
            let added = self.receiver.store.transact(move |u| {
                let mut added = 0;
                for (message,id,route) in prepared {
                    if attention::intake_tx(u,message,&config.owner.slack_user,now,config.attention.mention_grace,&id,route)?.is_some() { added+=1; }
                }
                // A root Slack refuses (e.g. deleted) is skipped, once per root,
                // so it cannot stall the watermark.
                for (root, code) in gaps {
                    let detail = json!({"workspace":config.slack.workspace,"channel":channel,"root":root,"code":code});
                    u.note_unless_noted("slack_catchup_skipped_thread",&detail.to_string(),now,&["channel","root"])?;
                }
                for detail in dropped {
                    u.note_unless_noted("slack_dropped_mention",&detail.to_string(),now,&["event_id"])?;
                }
                let workspace = &config.slack.workspace;
                let current = u.catchup_mark(workspace,&channel)?;
                // Fencing a separately constructed service prevents an older pass
                // from overwriting another pass's committed watermark.
                if current!=start.mark { bail!("catch-up watermark changed during pass"); }
                start.gaps.commit(u, now)?;
                let runs = u.truncated_passes(workspace,&channel)?;
                let runs = runs.map(|s|s.parse::<u32>()).transpose()?.unwrap_or(0).saturating_add(1);
                let mark = if complete || runs>=2 { now } else { current.unwrap_or(start.oldest+OVERLAP) };
                let pinned = !complete && runs<2;
                u.keep_watermark(&Watermark{workspace:workspace.clone(),channel:channel.clone(),mark,pinned,truncated_passes:if pinned {runs} else {0}})?;
                if !complete && runs>=2 {
                    u.note("slack_catchup_gap",&json!({"workspace":workspace,"channel":channel,"oldest":start.oldest,"before":first_read,"passes":runs}).to_string(),now)?;
                }
                u.record("slack_catchup_commit",now,&json!({"workspace":workspace,"channel":channel,"oldest":start.oldest,"complete":complete,"mark":mark,"pinned":pinned,"added":added}).to_string(),true)?;
                Ok(added)
            }).await?;
            progress.added += added;
            if !complete {
                progress.incomplete_channels.push(incomplete_channel);
            }
        }
        Ok(progress)
    }
    async fn start(
        &self,
        channel: &str,
        window: f64,
        now: f64,
        started: Option<f64>,
    ) -> Result<Start> {
        let workspace = self.receiver.config.slack.workspace.clone();
        let channel = channel.to_string();
        self.receiver
            .store
            .transact(move |u| {
                let mark = u.catchup_mark(&workspace, &channel)?;
                let latest = u.latest_message_ts(&workspace, &channel, started)?;
                let oldest = (now - window)
                    .min(mark.or(latest).map(|s| s - OVERLAP).unwrap_or(now - window))
                    .max(now - MAX_WINDOW);
                if !oldest.is_finite() {
                    bail!("invalid stored watermark");
                }
                // Match Python's updated-order limit before filtering by age.
                let roots = u.recent_thread_roots(&workspace, &channel, oldest - DAY)?;
                let mut gaps = Gaps::load(u, &workspace, &channel)?;
                if let Some(last) = mark.filter(|&last| last < oldest) {
                    gaps.observe(HISTORY, last, Some(Reason::OutsideWindow));
                }
                Ok(Start {
                    oldest,
                    roots,
                    mark,
                    gaps,
                })
            })
            .await
    }
    /// Messages since `start`, whether every page was read, and the thread
    /// roots Slack refused (root, error code).
    async fn recent(
        &self,
        channel: &str,
        start: &mut Start,
    ) -> Result<(Vec<Value>, bool, Vec<(String, String)>)> {
        let mut size = 0;
        let mut gaps = vec![];
        let (items, mut complete, _) = self.pages(channel, start.oldest, None, &mut size).await?;
        start.gaps.observe(
            HISTORY,
            start.oldest,
            (!complete).then_some(Reason::Truncated),
        );
        let mut found: BTreeMap<String, Value> = items
            .into_iter()
            .filter_map(|v| Some((v["ts"].as_str()?.into(), v)))
            .collect();
        let mut roots: BTreeSet<String> = start.roots.iter().cloned().collect();
        roots.extend(
            found
                .iter()
                .filter(|(_, v)| v["reply_count"].as_u64().is_some_and(|n| n > 0))
                .map(|(ts, _)| ts.clone()),
        );
        for root in roots {
            if !timestamp(&root) {
                continue;
            }
            let (items, whole, refused) = self
                .pages(channel, start.oldest, Some(root.clone()), &mut size)
                .await?;
            complete &= whole;
            let missing = if refused.is_some() {
                Some(Reason::Refused)
            } else {
                (!whole).then_some(Reason::Truncated)
            };
            // No reply can predate its root. A narrower retry that still
            // reaches the root covers the whole of this thread's gap.
            start
                .gaps
                .observe(&root, start.oldest.max(root.parse()?), missing);
            if let Some(code) = refused {
                gaps.push((root.clone(), code));
            }
            for item in items {
                let ts = item["ts"]
                    .as_str()
                    .context("missing history timestamp")?
                    .to_owned();
                if ts != root {
                    found.entry(ts).or_insert(item);
                }
            }
        }
        let mut payloads = vec![];
        for (ts, mut item) in found {
            if !timestamp(&ts) || ts.parse::<f64>()? < start.oldest {
                continue;
            }
            item["type"] = json!("message");
            item["channel"] = json!(channel);
            payloads.push(json!({"type":"event_callback","event_id":format!("catchup:{channel}:{ts}"),"team_id":self.receiver.config.slack.workspace,"event":item}));
        }
        Ok((payloads, complete, gaps))
    }
    async fn pages(
        &self,
        channel: &str,
        oldest: f64,
        root: Option<String>,
        size: &mut usize,
    ) -> Result<(Vec<Value>, bool, Option<String>)> {
        let mut items = vec![];
        let mut cursor = None;
        let mut valid = true;
        for _ in 0..PAGES {
            let request = PageRequest {
                method: if root.is_some() {
                    Method::Replies
                } else {
                    Method::History
                },
                channel: channel.into(),
                oldest: format!("{oldest:.6}"),
                ts: root.clone(),
                cursor,
                limit: 200,
                include_all_metadata: true,
            };
            let response = match self.page(request).await? {
                Ok(response) => response,
                // One refused thread (deleted, or otherwise unreadable) is a gap
                // in that thread only; a refused channel history fails the pass.
                Err(code) if root.is_some() => return Ok((items, true, Some(code))),
                Err(code) => bail!("Slack history rejected request ({code}); watermark unchanged"),
            };
            *size += serde_json::to_vec(&response)?.len();
            if *size > CORPUS_LIMIT {
                bail!("catch-up response budget exceeded; watermark unchanged");
            }
            let messages = response["messages"]
                .as_array()
                .context("history response lacks messages")?;
            valid &= matches!(response["has_more"], Value::Null | Value::Bool(_))
                && matches!(
                    response["response_metadata"],
                    Value::Null | Value::Object(_)
                );
            for message in messages {
                if message["ts"].as_str().is_some_and(timestamp) {
                    items.push(message.clone());
                } else {
                    valid = false;
                }
            }
            cursor = match &response["response_metadata"]["next_cursor"] {
                Value::Null => None,
                Value::String(s) if s.is_empty() => None,
                Value::String(s) if s.len() <= 4096 => Some(s.clone()),
                _ => bail!("invalid history cursor"),
            };
            if cursor.is_none() {
                // A has_more response without its cursor cannot certify a full pass.
                return Ok((items, valid && response["has_more"] != true, None));
            }
        }
        Ok((items, false, None))
    }
    /// One recorded page: Slack's response, or the error code of a refusal.
    /// Timeouts, transport and recording failures are errors.
    async fn page(&self, request: PageRequest) -> Result<std::result::Result<Value, String>> {
        let now = self.receiver.clock.now();
        let record = serde_json::to_string(&request)?;
        let call = self
            .receiver
            .store
            .transact(move |u| u.record("slack_history_call", now, &record, false))
            .await?;
        let mut result = tokio::time::timeout(self.timeout, self.history.page(request))
            .await
            .unwrap_or(Err(HistoryFailure::Timeout));
        let mut complete = true;
        if result
            .as_ref()
            .is_ok_and(|v| serde_json::to_vec(v).map_or(true, |bytes| bytes.len() > ENVELOPE_LIMIT))
        {
            result = Err(HistoryFailure::InvalidResponse);
            complete = false; // Never label a discarded oversized boundary exact replay.
        }
        let now = self.receiver.clock.now();
        let record = json!({"call":call,"result":result});
        let record = if self.receiver.config.state.record == "full" {
            record
        } else {
            crate::store::record::history(record)
        };
        self.receiver
            .store
            .transact(move |u| {
                u.record("slack_history_result", now, &record.to_string(), complete)?;
                u.complete(call, complete)
            })
            .await?;
        let response = match result {
            Ok(response) => response,
            Err(HistoryFailure::Rejected { code }) => return Ok(Err(code)),
            Err(error) => return Err(anyhow::Error::new(error)),
        };
        if response["ok"] != true {
            let code = response["error"].as_str().unwrap_or("rejected");
            return Ok(Err(code.chars().take(64).collect()));
        }
        Ok(Ok(response))
    }
}
