//! Operator-approved questions in a single DM thread, independent of the daemon.
mod lark;
mod model;
mod slack;
#[cfg(test)]
mod tests;

use crate::config::{Config, LoadContext};
use anyhow::{anyhow, bail, ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(clap::Args)]
pub struct Args {
    #[arg(long)]
    config: Option<PathBuf>,
    /// Private, revocable grant for one receiving instance and study thread.
    #[arg(long)]
    grant: PathBuf,
    /// Keep checking the authorized thread until revoked or expired.
    #[arg(long)]
    watch: bool,
}
#[derive(Deserialize, PartialEq)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(deny_unknown_fields)]
struct Grant {
    team: String,
    owner: String,
    sender: String,
    channel: String,
    root_ts: String,
    expires_at: DateTime<Utc>,
    questions: Vec<String>,
}

#[derive(Debug)]
struct Temporary(u64, bool);
impl std::fmt::Display for Temporary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "temporary failure; retry after {}s", self.0)
    }
}
impl std::error::Error for Temporary {}
fn valid_ts(s: &str) -> bool {
    s.split_once('.').is_some_and(|(sec, us)| {
        sec.len() == 10
            && us.len() == 6
            && sec.bytes().chain(us.bytes()).all(|c| c.is_ascii_digit())
    })
}
fn id(s: &str, prefix: &str) -> bool {
    (2..=32).contains(&s.len())
        && s.starts_with(|c: char| prefix.contains(c))
        && s.bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
trait StudyApi {
    async fn identity(&self, g: &Grant) -> Result<()>;
    async fn page(&self, g: &Grant, cursor: &str) -> Result<Value>;
    async fn post(&self, g: &Grant, text: &str) -> Result<String>;
}

impl Grant {
    fn read(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(path)
            .context("study grant unavailable")?;
        let m = file.metadata()?;
        ensure!(
            m.is_file()
                && m.mode() & 0o077 == 0
                && m.uid() == users::get_current_uid()
                && m.len() <= 16384,
            "study grant must be a private file of the current user (maximum 16 KiB)"
        );
        let mut buf = Vec::new();
        file.take(16385).read_to_end(&mut buf)?;
        ensure!(buf.len() <= 16384, "study grant too large");
        serde_json::from_slice(&buf).map_err(|_| anyhow!("invalid study grant"))
    }
    fn validate(&self, team: &str, owner: &str) -> Result<()> {
        let route = if team.starts_with("cli_") {
            crate::lark::id(team, "cli_")
                && crate::lark::id(owner, "ou_")
                && crate::lark::id(&self.sender, "ou_")
                && crate::lark::id(&self.channel, "oc_")
                && crate::lark::id(&self.root_ts, "om_")
        } else {
            id(team, "T")
                && id(owner, "UW")
                && id(&self.sender, "UW")
                && id(&self.channel, "D")
                && valid_ts(&self.root_ts)
        };
        ensure!(
            self.team == team && self.owner == owner && self.sender != owner && route,
            "invalid study route or receiver"
        );
        ensure!(Utc::now() < self.expires_at, "study grant expired");
        ensure!(
            (1..=32).contains(&self.questions.len())
                && self
                    .questions
                    .iter()
                    .all(|q| !q.trim().is_empty() && q.len() <= 2000),
            "invalid study questions"
        );
        Ok(())
    }
    fn current(&self, path: &Path) -> Result<()> {
        ensure!(Self::read(path)? == *self, "study grant changed");
        self.validate(&self.team, &self.owner)
    }
    fn question<'a>(&self, m: &'a Value) -> Option<(&'a str, &'a str)> {
        let ts = m["ts"].as_str()?;
        let text = m["text"].as_str()?;
        (m["type"] == "message"
            && (m["subtype"].is_null() || m["subtype"] == "bot_message")
            && m["metadata"]["event_type"] != "fridica_study_reply"
            && m["user"] == self.sender
            && m["edited"].is_null()
            && if self.team.starts_with("cli_") {
                crate::lark::id(ts, "om_")
            } else {
                valid_ts(ts)
            }
            && if ts == self.root_ts {
                m["thread_ts"].is_null() || m["thread_ts"] == self.root_ts
            } else {
                m["thread_ts"] == self.root_ts
            }
            && self.questions.iter().any(|q| q == text))
        .then_some((ts, text))
    }
}
fn receipts(config: &Config) -> Result<PathBuf> {
    let dir = config.state.path.with_added_extension("study");
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    };
    let m = fs::symlink_metadata(&dir)?;
    ensure!(
        m.is_dir() && m.uid() == users::get_current_uid() && m.mode() & 0o077 == 0,
        "study receipts directory must be private"
    );
    Ok(dir)
}
/// Reserve before posting. A crash after this point leaves an unconfirmed receipt.
fn claim(path: &Path, record: &Value) -> Result<bool> {
    let mut f = match OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    f.write_all(record.to_string().as_bytes())?;
    f.sync_all()?;
    File::open(path.parent().context("missing receipt directory")?)?.sync_all()?;
    Ok(true)
}
async fn handle<F: std::future::Future<Output = Result<model::Answer>>>(
    g: &Grant,
    grant_path: &Path,
    dir: &Path,
    ts: &str,
    parent: &fridica_core::config::Parent,
    answer: impl FnOnce() -> F,
    post: impl AsyncFn(&str) -> Result<String>,
) -> Result<Option<Value>> {
    let path = dir.join(format!("{}-{}-{}-{}.json", g.team, g.owner, g.channel, ts));
    if path.try_exists()? {
        return Ok(None);
    }
    g.current(grant_path)?;
    let answer = answer().await?;
    let run = uuid::Uuid::new_v4().to_string();
    let mut record = json!({
        "status":"unconfirmed", "team":g.team, "owner":g.owner, "channel":g.channel,
        "root_ts":g.root_ts, "input_ts":ts, "local_run":run, "backend":parent.backend,
        "configured_model":parent.model, "backend_session":answer.session, "provider_models":answer.models,
    });
    g.current(grant_path)?;
    // A skip, refusal or invalid answer sends nothing. Its final receipt is
    // claimed once, so later polls neither ask the model again nor post.
    if answer.outcome == "blocked" {
        record["status"] = json!("blocked");
        record["reason"] = json!(answer.reason);
        return Ok(claim(&path, &record)?.then_some(record));
    }
    if !claim(&path, &record)? {
        return Ok(None);
    }
    g.current(grant_path)?;
    let reply = match post(&answer.text).await {
        Ok(reply) => reply,
        Err(err) if err.downcast_ref::<Temporary>().is_some_and(|e| e.1) => {
            // HTTP 429 explicitly refused this write; it is safe to try later.
            fs::remove_file(&path)?;
            File::open(dir)?.sync_all()?;
            return Err(err);
        }
        Err(err) => {
            return Err(err)
                .with_context(|| format!("unconfirmed study delivery for local run {run}"))
        }
    };
    record["status"] = json!(answer.outcome);
    record["reply_ts"] = json!(reply);
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(record.to_string().as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    File::open(dir)?.sync_all()?;
    Ok(Some(record))
}
async fn poll(
    parent: &fridica_core::config::Parent,
    g: &Grant,
    grant_path: &Path,
    dir: &Path,
    api: &impl StudyApi,
    answer: impl AsyncFn(&str) -> Result<model::Answer>,
) -> Result<()> {
    // Serialize concurrent invocations, including their model calls.
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join(format!("{}-{}-{}.lock", g.team, g.owner, g.channel)))?;
    match fs2::FileExt::try_lock_exclusive(&lock) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    let mut cursor = String::new();
    loop {
        g.current(grant_path)?;
        let page = api.page(g, &cursor).await?;
        for m in page["messages"]
            .as_array()
            .context("invalid Slack study page")?
        {
            let Some((ts, question)) = g.question(m) else {
                continue;
            };
            if let Some(record) = handle(
                g,
                grant_path,
                dir,
                ts,
                parent,
                || answer(question),
                async |text| api.post(g, text).await,
            )
            .await?
            {
                println!("{record}");
            }
        }
        let next = page["response_metadata"]["next_cursor"]
            .as_str()
            .unwrap_or("");
        if next.is_empty() {
            ensure!(
                page["has_more"] != true,
                "Slack omitted the next study page"
            );
            break;
        }
        ensure!(
            next != cursor && next.len() <= 1024,
            "invalid Slack study cursor"
        );
        cursor = next.into();
        // Commercial Slack installations may allow only one replies request per minute.
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
    Ok(())
}
pub async fn run(args: Args) -> Result<()> {
    let context = LoadContext::current()?;
    let path = args.config.unwrap_or_else(|| context.default_config());
    let config = crate::config::load(&path, &context)?;
    let grant = Grant::read(&args.grant)?;
    grant.validate(&config.slack.workspace, config.administrator())?;
    let dir = receipts(&config)?;
    if config.lark.is_some() {
        let api = lark::Lark::new(&config)?;
        run_api(&config, &grant, &args.grant, &dir, args.watch, &api).await
    } else {
        let api = slack::Slack(slack::Http::new(&config)?);
        run_api(&config, &grant, &args.grant, &dir, args.watch, &api).await
    }
}
async fn run_api(
    config: &Config,
    grant: &Grant,
    grant_path: &Path,
    dir: &Path,
    watch: bool,
    api: &impl StudyApi,
) -> Result<()> {
    api.identity(grant).await?;
    let answer = async |question: &str| model::answer(&config, question).await;
    loop {
        let wait = match poll(&config.parent, &grant, grant_path, dir, api, &answer).await {
            Ok(()) if !watch => break,
            Ok(()) => 60,
            Err(err) if watch && err.downcast_ref::<Temporary>().is_some() => {
                eprintln!("{err:#}");
                err.downcast_ref::<Temporary>().unwrap().0
            }
            Err(err) => return Err(err),
        };
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    Ok(())
}
