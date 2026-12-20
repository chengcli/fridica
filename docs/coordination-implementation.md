# Coordination implementation and rollout

[Roadmap](coordination-roadmap.md) · [Protocol design](coordination-rfc.md) · [Executable checks](../verification/coordination/README.md)

## Branch and compatibility

The [daemon](https://github.com/chengcli/fridica/pull/210) and [SQLite store](https://github.com/chengcli/fridica-store-sqlite/pull/4) both use [fridica-core 0.7.1 from crates.io](https://crates.io/crates/fridica-core/0.7.1). Using the same source keeps their shared Rust types compatible. No local core checkout is required. The Slack transport stays at 0.2.3.

The [daemon manifest](../Cargo.toml) uses [fridica-agent 0.8.2 from crates.io](https://crates.io/crates/fridica-agent/0.8.2). Until SQLite 0.5.1 ships, the only required sibling checkout is [fridica-store-sqlite](https://github.com/chengcli/fridica-store-sqlite/pull/4) on `feat/verified-coordination` in `../fridica-store-sqlite/`. Run `cargo tree --locked -i fridica-core` in the daemon checkout to verify that both consumers resolve the published crate.

Publish SQLite 0.5.1, switch the daemon's regular and test dependencies to that release and refresh its lockfile. Merge [the roadmap](https://github.com/chengcli/fridica/pull/211) into `fridica-implementation`. Verify standalone tests and packaging in CI before merging the combined daemon PR into `main` last.

SQLite schema 14 adds an index for due watches and a decision journal. Use the [migration and recovery workflow](v0.4-recovery-verification.md) with a stopped daemon and a backup. A v13 binary cannot write a v14 store. Test recovery on a disposable copy and account for any external writes before rollback. No migration of the running instance is part of this branch.

## Operational changes

- The [watcher](../src/watch/mod.rs) checks page coverage and the current durable claim. It retains the last accepted snapshot on incomplete reads and persists the timer across restart. A repeated tracking result for the same sprint preserves the schedule. A pause, resume or replacement invalidates outstanding reads. [Ruling checks](../src/watch/ruling.rs) use a positive Done observation to identify a fresh opening.
- SQLite parks due inbox items while paused. The [actor](../src/threads/actor.rs) checks the control state and [commits](../src/threads/commit.rs) a future checkpoint when a successful due turn leaves an ask unresolved. The first automatic delay uses the configured mention grace bounded between one minute and one day. Subsequent omissions back off to one day. Failed turns keep the owner-review path. Historical spent keys are left for inspection.
- The [live service](../src/threads/runtime.rs) drives parent decisions, Slack delivery and worker scheduling independently. Explicit single passes retain their previous order. Reconfiguration and shutdown require exclusive access. A blocked parent can still occupy its own planning slot.
- [Slack catch-up](../src/slack/catchup.rs) retains unfilled history ranges and thread gaps. Check `slack_catchup_gaps` in `fridica status`. An overlapping complete read can clear a gap. Older gaps beyond normal history coverage and overflow beyond 200 tracked roots require manual review.

## Observation before enforcement

The following switches are independent and off by default. Leave the thread list empty during observation.

```toml
[jira.watch]
shadow = true
board_threads = []
```

The [shadow evaluator](../src/watch/shadow.rs) compares the number of fresh condition identities with the number selected by the watcher on each accepted poll. The journal stores hashes, counts, the claimed generation and sequence. It creates no additional parent turns or external actions. A matching count can hide a difference in which conditions fired. Review the underlying redacted events and separate initial observations from rechecks.

Use the [aggregate monitor](../verification/coordination/monitor.sql) on an authorized v14 database. The historical [baseline SQL](../verification/coordination/evidence.sql) instead uses a fixed 2026 observation window. Investigate missed wake candidates before repair. Check for explicit holds and newer human decisions first.

For an authorized Slack pilot, list exact `workspace:channel:root_ts` session IDs in `board_threads`. This enables **real thread posts** when the [board counts](../src/watch/board.rs) change. Only active, scoped, owner-started watches qualify. Posts never contain comment or issue text. An uncertain post blocks its dependent update. The current implementation emits ordered deltas. It does not edit an existing message.

## Campaign pilot boundary

The [campaign host](../src/threads/coordination.rs) accepts typed commands with a trusted principal, expected revision and command ID. It persists receipts and returns the original projection for identical duplicates without granting a second send. Role grants and revision-specific approvals are enforced in core. The [Jira gateway](../src/threads/coordination/gateway.rs) handles one status transition on one canonical site and immutable issue ID. It checks the issue revision, reserves under a shared local resource key, tries once and verifies the postcondition. Recovery reconstructs a held request from the ledger. Pending or uncertain attempts prevent another writer from taking that resource.

These are library interfaces exercised by [two-origin and restart tests](../tests/coordination.rs). They are not exposed as commands from the language model or switched on for ordinary Jira workers. Production activation still needs an authenticated binding from a trusted charter to the exact operation, removal of legacy write access for every participating worker, and startup reconciliation before new claims. The gateway covers cooperating writers on one store. External writers can still change Jira between the last read and the request.

## Remaining exit checks

1. Collect and review seven days of authorized shadow observations. Evaluate differences and gaps before allowing a live pilot.
2. Verify one real campaign with isolated writer credentials, reconciliation and an agreed rollback path. Expand the operation catalog only after the first operation passes fault injection.
3. Run the [handover schedules](../verification/coordination/Handover.md) through authenticated, partitioned daemons. The current two-origin tests exercise one ledger. Cross-host transport, writer transfer and high availability remain future work.
