//! A thread's pinned memory (fridica-core `memory`): the charter derived from
//! the thread's opening messages, and the ledger the parent and the owner
//! keep. Loaded into every turn as `session.memory`; the parent prompt and
//! forked workers carry it whatever the history window keeps.
use anyhow::Result;
use fridica_core::{
    memory::{self, Entry, Ops, Pinned, Stored, LEDGER_ROW, MAX_CONTINUATIONS},
    store::Unit,
};
use serde_json::Value;

/// Seconds after the root before its charter turn, so the starter's
/// continuation posts land first.
pub(crate) const CHARTER_DELAY: f64 = 120.;

/// The ledger's latest entries, retired ones left out.
pub(crate) fn ledger(u: &mut dyn Unit, session: &str) -> Result<Vec<Stored>> {
    let mut entries = vec![];
    for row in u.memory_rows(session, LEDGER_ROW)? {
        if row.retired {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Entry>(&row.data) else {
            continue;
        };
        entries.push(Stored {
            entry,
            revision: row.revision,
            actor: row.actor,
            updated: row.updated,
        });
    }
    Ok(entries)
}

/// The pinned memory of a thread, as `session.memory`.
pub(crate) fn load(u: &mut dyn Unit, session: &str, root_ts: &str, owner: &str) -> Result<Value> {
    let opening: Vec<Value> = u
        .opening_messages(session, 1 + MAX_CONTINUATIONS)?
        .iter()
        .map(|m| serde_json::from_str(m))
        .collect::<std::result::Result<_, _>>()?;
    let charter = memory::charter(root_ts, &opening, owner);
    Ok(Pinned::build(charter, &ledger(u, session)?).to_value())
}

/// Apply a decision's (or the owner's) ledger changes. Invalid entries are
/// dropped; their reasons are returned. Retiring an unknown or already
/// retired key changes nothing.
pub(crate) fn apply(
    u: &mut dyn Unit,
    session: &str,
    ops: Ops,
    actor: &str,
    now: f64,
) -> Result<Vec<String>> {
    if ops.is_empty() {
        return Ok(vec![]);
    }
    let (ops, errors) = ops.validated();
    let current = u.memory_rows(session, LEDGER_ROW)?;
    for entry in &ops.upsert {
        let data = serde_json::to_string(entry)?;
        let unchanged = current
            .iter()
            .any(|r| r.key == entry.key && !r.retired && r.data == data);
        if !unchanged {
            u.write_memory(session, LEDGER_ROW, &entry.key, &data, actor, false, now)?;
        }
    }
    for key in &ops.retire {
        if let Some(row) = current.iter().find(|r| &r.key == key && !r.retired) {
            u.write_memory(session, LEDGER_ROW, key, &row.data, actor, true, now)?;
        }
    }
    Ok(errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fridica_core::memory::{EntryKind, EntryStatus};
    use fridica_core::store::Store as _;
    use fridica_store_sqlite::Store;

    fn entry(key: &str, text: &str) -> Entry {
        Entry {
            key: key.into(),
            text: text.into(),
            ..Entry::default()
        }
    }

    #[tokio::test]
    async fn the_ledger_keeps_entries_until_retired() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("s.sqlite3")).await.unwrap();
        let (first, second) = store
            .transact(|u| {
                u.open_thread("T:C:1.0", "T", "C", "1.0", 1.0)?;
                let ops = Ops {
                    upsert: vec![
                        entry("jira_tracking", "Track this campaign in CANOE"),
                        Entry {
                            kind: EntryKind::Ruling,
                            ..entry("nhz-1", "Option (b)")
                        },
                    ],
                    retire: vec![],
                };
                assert!(apply(u, "T:C:1.0", ops.clone(), "parent", 2.0)?.is_empty());
                // The same entry again writes nothing.
                apply(u, "T:C:1.0", ops, "parent", 3.0)?;
                let first = ledger(u, "T:C:1.0")?;
                let done = Ops {
                    upsert: vec![Entry {
                        status: EntryStatus::Done,
                        refs: vec!["CANOE-125".into()],
                        ..entry("jira_tracking", "Sprint 9 created")
                    }],
                    retire: vec!["nhz-1".into(), "unknown".into()],
                };
                apply(u, "T:C:1.0", done, "owner", 4.0)?;
                Ok((first, ledger(u, "T:C:1.0")?))
            })
            .await
            .unwrap();
        assert_eq!(first.len(), 2);
        assert!(first.iter().all(|e| e.revision == 1));
        assert_eq!(
            second.len(),
            1,
            "the retired ruling leaves the pinned ledger"
        );
        assert_eq!(second[0].entry.status, EntryStatus::Done);
        assert_eq!((second[0].revision, second[0].actor.as_str()), (2, "owner"));
        store.close().await.unwrap();
    }
}
