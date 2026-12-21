//! CLI controls are clients of the socket API, never database writers.
use super::client::Client;
use anyhow::{bail, Context, Result};
use clap::{Args, Subcommand};
use serde_json::{json, Value};
use std::{
    fs::OpenOptions,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
};
#[derive(Args, Clone)]
pub struct Connection {
    #[arg(long, conflicts_with = "socket")]
    config: Option<PathBuf>,
    /// Connect directly to an existing control socket.
    #[arg(long)]
    socket: Option<PathBuf>,
    /// Owner-only file containing a capability secret;
    /// never passed in argv.
    #[arg(long)]
    capability_file: Option<PathBuf>,
}
impl Connection {
    pub(super) fn client(self) -> Result<Client> {
        let socket = match self.socket {
            Some(path) => path,
            None => {
                let context = crate::config::LoadContext::current()?;
                let path = self.config.unwrap_or_else(|| context.default_config());
                crate::config::load(&path, &context)?.state.control_socket
            }
        };
        let token = self
            .capability_file
            .map(|path| -> Result<String> {
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(
                        (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
                    )
                    .open(path)
                    .context("cannot open capability file")?;
                let m = file.metadata()?;
                if !m.is_file()
                    || m.uid() != users::get_current_uid()
                    || m.mode() & 0o077 != 0
                    || m.nlink() != 1
                {
                    bail!("capability file must be a private regular file owned by this user");
                }
                let mut token = String::new();
                file.take(66)
                    .read_to_string(&mut token)
                    .context("invalid capability file")?;
                let token = token.trim_end_matches('\n');
                if m.len() > 65 || !super::is_secret(token) {
                    bail!("invalid capability file");
                }
                Ok(token.to_string())
            })
            .transpose()?;
        Ok(Client::new(&socket, token)?)
    }
    /// The state database the configuration names (for reading archives).
    fn database(self) -> Result<PathBuf> {
        if self.socket.is_some() {
            bail!(
                "archive search reads the configuration's state.path; pass --config, not --socket"
            );
        }
        let context = crate::config::LoadContext::current()?;
        let path = self.config.unwrap_or_else(|| context.default_config());
        Ok(crate::config::load(&path, &context)?.state.path)
    }
}
#[derive(Subcommand)]
pub enum Commands {
    /// Show daemon status.
    Status {
        #[command(flatten)]
        connection: Connection,
    },
    /// List threads, show one, or apply a control.
    ///
    /// `driver external|parent` sets who drives the thread's work: its parent
    /// turns (the default), or an external driver on the control socket.
    Threads {
        /// Thread as `#channel:TS` (shown as `name`) or its full ID.
        id: Option<String>,
        #[arg(value_parser=["pause","resume","retry","close","archive","restore","clean","driver"], requires="id")]
        action: Option<String>,
        /// For `driver`: who drives the thread.
        #[arg(value_parser=["external","parent"], requires="action")]
        driver: Option<String>,
        #[command(flatten)]
        connection: Connection,
    },
    /// List the Jira board watches, or pause, resume or check one.
    ///
    /// A thread you started that tracks a Jira sprint is watched: the daemon
    /// reads the sprint on a timer and wakes the parent when an issue in
    /// progress has had no Jira activity for far longer than its story
    /// points allow. A watch ends by itself when every issue is done.
    Watch {
        /// Thread as `#channel:TS` (shown as `name`) or its full ID.
        id: Option<String>,
        /// Stop reading this thread's sprint until `--resume`.
        #[arg(long, requires = "id", conflicts_with_all = ["resume", "check"])]
        pause: bool,
        /// Watch again; also restarts a watch that ended.
        #[arg(long, requires = "id", conflicts_with = "check")]
        resume: bool,
        /// Read the sprint now and print what the watcher sees. Changes
        /// nothing and opens nothing.
        #[arg(long, requires = "id")]
        check: bool,
        #[command(flatten)]
        connection: Connection,
    },
    /// Show a thread's pinned memory, or change its ledger.
    ///
    /// The charter (the root post and the starter's follow-ups) is read from
    /// the thread's messages. The ledger keeps standing requests, owner
    /// rulings and commitments until they are retired.
    Memory {
        /// Thread as `#channel:TS` (shown as `name`) or its full ID.
        id: String,
        /// Record or update a ledger entry with this key.
        #[arg(long, requires = "text")]
        set: Option<String>,
        /// The entry's text, for `--set`.
        #[arg(long)]
        text: Option<String>,
        /// The entry's kind, for `--set`.
        #[arg(long, value_parser=["request","ruling","commitment"], default_value="request")]
        kind: String,
        /// Mark the `--set` entry done.
        #[arg(long)]
        done: bool,
        /// Issue keys, PR numbers or links for `--set` (repeatable).
        #[arg(long = "ref")]
        refs: Vec<String>,
        /// Retire an entry by key (repeatable).
        #[arg(long)]
        retire: Vec<String>,
        #[command(flatten)]
        connection: Connection,
    },
    /// List workers or interrupt/stop one.
    Workers {
        id: Option<String>,
        #[arg(value_parser=["interrupt","stop"], requires="id")]
        action: Option<String>,
        #[command(flatten)]
        connection: Connection,
    },
    /// List pending approvals or decide one.
    Approvals {
        id: Option<String>,
        #[arg(value_parser=["once","session","deny"], requires="id")]
        decision: Option<String>,
        #[command(flatten)]
        connection: Connection,
    },
    /// Show machines and their current use.
    Machines {
        #[command(flatten)]
        connection: Connection,
    },
    /// List unresolved posts, retry an ID, or acknowledge an obsolete progress notice.
    Outbox {
        /// Retry this post. This may send a duplicate.
        id: Option<i64>,
        /// Retire an ambiguous progress notice without retrying or claiming delivery.
        #[arg(long, conflicts_with = "id", requires_all = ["attempt", "reason"])]
        acknowledge: Option<i64>,
        /// Attempt count shown in the outbox.
        #[arg(long, requires = "acknowledge")]
        attempt: Option<i64>,
        /// Why this progress notice no longer needs delivery.
        #[arg(long, requires = "acknowledge")]
        reason: Option<String>,
        #[command(flatten)]
        connection: Connection,
    },
    /// List obligations, or explicitly preview/apply historical mention backfill.
    Obligations {
        #[arg(long)]
        backfill: bool,
        /// Inclusive source-message Unix timestamp.
        #[arg(long, requires = "backfill", required_if_eq("backfill", "true"))]
        since: Option<f64>,
        /// Exclusive source-message Unix timestamp, no later than now.
        #[arg(long, requires = "backfill", required_if_eq("backfill", "true"))]
        until: Option<f64>,
        /// Without this flag backfill only previews candidate mentions.
        #[arg(long, requires_all=["backfill","client_id"])]
        apply: bool,
        #[arg(long, requires = "apply")]
        client_id: Option<String>,
        #[arg(long, conflicts_with = "backfill", requires = "reason")]
        close: Option<String>,
        #[arg(long, requires = "close")]
        reason: Option<String>,
        #[command(flatten)]
        connection: Connection,
    },
    /// List a thread's Slack files, or save one text file locally.
    ///
    /// `get` writes the exact bytes (text files up to 64 KiB) and prints the
    /// path and SHA-256. It posts nothing and works in observe-only mode.
    Files {
        #[arg(value_parser=["list","get"])]
        action: String,
        /// A thread (`#channel:TS` or its ID) for list; a file ID for get.
        target: String,
        /// Directory to save into; defaults to the current directory.
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        connection: Connection,
    },
    /// Search archived threads, or bring one back into the live database.
    ///
    /// Threads that finished and stayed quiet for `state.archive_after_days`
    /// move to weekly archive files beside the database. `search` reads those
    /// files (no daemon needed) and prints matching threads with their IDs;
    /// `restore` asks the daemon to bring one back. A new message in an
    /// archived thread brings it back by itself.
    Archive {
        #[arg(value_parser=["search","restore"])]
        action: String,
        /// Text to search for, or a thread ID to restore.
        target: String,
        /// Most threads to list.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[command(flatten)]
        connection: Connection,
    },
    /// Follow what the daemon sees and decides, one JSON object per line.
    ///
    /// Each object carries a `cursor`; `--since` resumes after one with no gap
    /// or repeat. Without `--since` only new events are shown. See docs/events.md.
    Events {
        /// Resume after this cursor (0 for everything the ledger still has).
        #[arg(long)]
        since: Option<i64>,
        /// Keep printing new events until interrupted.
        #[arg(long)]
        follow: bool,
        /// Ledger records scanned per request (at most 1000).
        #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u64).range(1..=1000))]
        limit: u64,
        #[command(flatten)]
        connection: Connection,
    },
    /// Send an owner instruction to the parent in a channel's latest thread.
    ///
    /// After an uncertain response, retry with the printed client_id.
    Instruct {
        /// Channel (`#ai-human-plume`, name or ID) for its latest thread, or a
        /// thread as `#channel:TS` or its full ID.
        target: String,
        /// The instruction, e.g. "approve cloning compressible_plume for this run".
        text: String,
        /// Idempotency key; generated when omitted and printed in the result.
        #[arg(long)]
        client_id: Option<String>,
        #[command(flatten)]
        connection: Connection,
    },
}
impl Commands {
    /// `events`: print each event as one JSON line, and with `--follow` keep
    /// polling the daemon from the last cursor until interrupted. Anything
    /// else answers through `run`.
    pub async fn events(self) -> Result<()> {
        use std::io::Write;
        let Self::Events {
            since,
            follow,
            limit,
            connection,
        } = self
        else {
            let result = self.run().await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            return Ok(());
        };
        let client = connection.client()?;
        let mut cursor = match since {
            Some(after) => after,
            None => {
                let end = client.request("GET", "/events", None).await?;
                let Some(next) = end["next"].as_i64() else {
                    // Not a feed answer (a test echo, say): show it whole.
                    println!("{}", serde_json::to_string_pretty(&end)?);
                    return Ok(());
                };
                if !follow {
                    println!("{}", json!({"v":end["v"],"next":next}));
                    return Ok(());
                }
                next
            }
        };
        loop {
            let route = format!("/events?after={cursor}&limit={limit}");
            let page = client.request("GET", &route, None).await?;
            let Some(next) = page["next"].as_i64() else {
                // Not a feed answer (a test echo, say): show it whole.
                println!("{}", serde_json::to_string_pretty(&page)?);
                return Ok(());
            };
            let events = page["events"].as_array().cloned().unwrap_or_default();
            let mut out = std::io::stdout().lock();
            for event in &events {
                writeln!(out, "{event}")?;
            }
            out.flush()?;
            cursor = next;
            // Fewer records than asked means the ledger's end for now. The
            // feed's own calls are records too, so the cursor alone never says.
            let end = page["scanned"].as_u64().is_none_or(|n| n < limit);
            if end {
                if !follow {
                    return Ok(());
                }
                if events.is_empty() {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            }
        }
    }
}
/// Write a downloaded file into `dir` without overwriting anything, after
/// checking its bytes against the daemon's SHA-256.
fn save(file: &Value, dir: &std::path::Path) -> Result<Value> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    let hex = file["hex"].as_str().context("invalid file response")?;
    if hex.len() % 2 != 0 {
        bail!("invalid file response");
    }
    let data = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<std::result::Result<Vec<u8>, _>>()
        .context("invalid file response")?;
    let sha256 = format!("{:x}", Sha256::digest(&data));
    if file["sha256"] != sha256 {
        bail!("downloaded bytes do not match their SHA-256");
    }
    // Slack's file name, reduced to a plain name inside `dir`.
    let name = file["name"]
        .as_str()
        .and_then(|n| n.rsplit('/').next())
        .filter(|n| !n.is_empty() && !n.starts_with('.') && !n.contains('\\'))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{}.txt", file["id"].as_str().unwrap_or("file")));
    let path = dir.join(name);
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("cannot create {}", path.display()))?;
    out.write_all(&data)?;
    Ok(
        json!({"path":path,"sha256":sha256,"size":data.len(),"name":file["name"],"mimetype":file["mimetype"]}),
    )
}
/// A thread ID or its readable `#channel:TS` form; the daemon resolves names.
fn thread(value: &str) -> Result<&str> {
    segment(value.trim_start_matches('#'))
}
pub(super) fn segment(value: &str) -> Result<&str> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c))
    {
        bail!("invalid control identifier");
    }
    Ok(value)
}
impl Commands {
    pub async fn run(self) -> Result<Value> {
        let (connection, method, target, body) = match self {
            Self::Status { connection } => (connection, "GET", "/status".into(), None),
            Self::Machines { connection } => (connection, "GET", "/machines".into(), None),
            Self::Threads {
                id,
                action,
                driver,
                connection,
            } => match (id, action) {
                (Some(id), Some(action)) if action == "driver" => (
                    connection,
                    "POST",
                    format!("/threads/{}/driver", thread(&id)?),
                    Some(json!({"driver":driver.context("driver needs external or parent")?})),
                ),
                (Some(_), Some(_)) if driver.is_some() => {
                    bail!("only the driver action takes a value")
                }
                (Some(id), Some(action)) => (
                    connection,
                    "POST",
                    format!("/threads/{}/{}", thread(&id)?, action),
                    Some(json!({})),
                ),
                (Some(id), None) => (
                    connection,
                    "GET",
                    format!("/threads/{}", thread(&id)?),
                    None,
                ),
                (None, None) => (connection, "GET", "/threads".into(), None),
                _ => bail!("thread action requires an identifier"),
            },
            Self::Watch {
                id,
                pause,
                resume,
                check,
                connection,
            } => {
                let Some(id) = id else {
                    let threads = connection
                        .client()?
                        .request("GET", "/threads", None)
                        .await?;
                    return Ok(threads
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|t| t["context"]["jira_sprint"].is_string())
                        .map(|t| {
                            json!({"id":t["id"],"name":t["name"],"control":t["control"],
                            "sprint":t["context"]["jira_sprint"],"watch":t["context"]["jira_watch"]})
                        })
                        .collect());
                };
                let route = format!("/threads/{}", thread(&id)?);
                if pause || resume {
                    (
                        connection,
                        "POST",
                        format!("{route}/watch"),
                        Some(json!({"paused":pause})),
                    )
                } else {
                    let config = connection.config.clone();
                    let value = connection.client()?.request("GET", &route, None).await?;
                    let context = &value["session"]["context"];
                    if !check {
                        return Ok(
                            json!({"sprint":context["jira_sprint"],"watch":context["jira_watch"]}),
                        );
                    }
                    return crate::watch::check_now(config, context).await;
                }
            }
            Self::Memory {
                id,
                set,
                text,
                kind,
                done,
                refs,
                retire,
                connection,
            } => {
                let route = format!("/threads/{}", thread(&id)?);
                if set.is_none() && retire.is_empty() {
                    let value = connection.client()?.request("GET", &route, None).await?;
                    return Ok(value["memory"].clone());
                }
                let upsert: Vec<Value> = set
                    .map(|key| {
                        json!({"key":key,"kind":kind,"text":text.unwrap_or_default(),
                        "status":if done {"done"} else {"open"},"refs":refs})
                    })
                    .into_iter()
                    .collect();
                (
                    connection,
                    "POST",
                    format!("{route}/memory"),
                    Some(json!({"upsert":upsert,"retire":retire})),
                )
            }
            Self::Workers {
                id,
                action,
                connection,
            } => match (id, action) {
                (Some(id), Some(action)) => (
                    connection,
                    "POST",
                    format!("/workers/{}/{}", segment(&id)?, action),
                    Some(json!({})),
                ),
                (_, None) => (connection, "GET", "/workers".into(), None),
                _ => bail!("worker action requires an identifier"),
            },
            Self::Approvals {
                id,
                decision,
                connection,
            } => match (id, decision) {
                (Some(id), Some(decision)) => (
                    connection,
                    "POST",
                    format!("/approvals/{}", segment(&id)?),
                    Some(json!({"decision":decision})),
                ),
                (_, None) => (connection, "GET", "/approvals".into(), None),
                _ => bail!("approval decision requires an identifier"),
            },
            Self::Outbox {
                id,
                acknowledge,
                attempt,
                reason,
                connection,
            } => match (id, acknowledge, attempt, reason) {
                (Some(id), None, None, None) if id > 0 => (
                    connection,
                    "POST",
                    format!("/outbox/{id}/retry"),
                    Some(json!({})),
                ),
                (None, Some(id), Some(attempt), Some(reason))
                    if id > 0 && attempt > 0 && !reason.trim().is_empty() =>
                {
                    (
                        connection,
                        "POST",
                        format!("/outbox/{id}/acknowledge"),
                        Some(json!({"attempt":attempt,"reason":reason})),
                    )
                }
                (None, None, None, None) => (connection, "GET", "/outbox".into(), None),
                _ => bail!("invalid outbox identifier, attempt or reason"),
            },
            Self::Obligations {
                backfill,
                since,
                until,
                apply,
                client_id,
                connection,
                close,
                reason,
            } => {
                if let Some(id) = close {
                    (
                        connection,
                        "POST",
                        format!("/obligations/{}/close", segment(&id)?),
                        Some(json!({"reason":reason.unwrap_or_default()})),
                    )
                } else if backfill {
                    let (Some(since), Some(until)) = (since, until) else {
                        bail!("backfill requires --since and --until");
                    };
                    if !since.is_finite() || !until.is_finite() || since < 0. || until <= since {
                        bail!("invalid backfill time range");
                    }
                    (
                        connection,
                        "POST",
                        "/obligations/backfill".into(),
                        Some(
                            json!({"since":since,"until":until,"apply":apply,"client_id":client_id.unwrap_or_default()}),
                        ),
                    )
                } else {
                    (connection, "GET", "/obligations".into(), None)
                }
            }
            Self::Files {
                action,
                target,
                out,
                connection,
            } => {
                if action == "list" {
                    let route = format!("/files?thread={}", thread(&target)?);
                    return Ok(connection.client()?.request("GET", &route, None).await?);
                }
                let file = connection
                    .client()?
                    .request("GET", &format!("/files/{}", segment(&target)?), None)
                    .await?;
                return save(&file, &out.unwrap_or_else(|| PathBuf::from(".")));
            }
            Self::Archive {
                action,
                target,
                limit,
                connection,
            } => {
                if action == "search" {
                    let db = connection.database()?;
                    return Ok(json!(crate::store::archive::search(
                        &db,
                        &target,
                        limit.max(1)
                    )?));
                }
                (
                    connection,
                    "POST",
                    "/archive/restore".into(),
                    Some(json!({"thread":target})),
                )
            }
            Self::Events {
                since,
                limit,
                connection,
                ..
            } => {
                let route = match since {
                    Some(after) => format!("/events?after={after}&limit={limit}"),
                    None => "/events".into(),
                };
                return Ok(connection.client()?.request("GET", &route, None).await?);
            }
            Self::Instruct {
                target,
                text,
                client_id,
                connection,
            } => {
                let client_id =
                    client_id.unwrap_or_else(|| format!("cli-{}", uuid::Uuid::new_v4()));
                // Threads contain ':' (`#channel:TS` or a full ID); channel names never do.
                let target = segment(target.trim_start_matches('#'))?;
                let kind = if target.contains(':') {
                    "threads"
                } else {
                    "channels"
                };
                let route = format!("/{kind}/{target}/instruct");
                let body = json!({"text":text,"client_id":client_id});
                let sent = async {
                    Ok::<_, anyhow::Error>(
                        connection
                            .client()?
                            .request("POST", &route, Some(body))
                            .await?,
                    )
                };
                // Keep the failure type (exit code) and always show the retry key.
                let mut result = sent.await.map_err(|error: anyhow::Error| {
                    let message = format!("{error}; retry with --client-id {client_id}");
                    error.context(message)
                })?;
                result["client_id"] = json!(client_id);
                return Ok(result);
            }
        };
        Ok(connection.client()?.request(method, &target, body).await?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    fn file(name: &str, data: &[u8]) -> Value {
        let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
        json!({"id":"F1","name":name,"mimetype":"text/plain","hex":hex,
            "sha256":format!("{:x}", Sha256::digest(data))})
    }
    #[test]
    fn saved_files_keep_exact_bytes_stay_in_the_directory_and_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let saved = save(&file("../../plan.txt", b"exact\nbytes"), dir.path()).unwrap();
        assert_eq!(saved["path"], json!(dir.path().join("plan.txt")));
        assert_eq!(
            std::fs::read(dir.path().join("plan.txt")).unwrap(),
            b"exact\nbytes"
        );
        assert!(save(&file("plan.txt", b"other"), dir.path()).is_err());
        let hidden = save(&file(".bashrc", b"x"), dir.path()).unwrap();
        assert_eq!(hidden["path"], json!(dir.path().join("F1.txt")));
        let mut tampered = file("t.txt", b"one");
        tampered["sha256"] = json!("00");
        assert!(save(&tampered, dir.path()).is_err());
        assert!(!dir.path().join("t.txt").exists());
    }
}
