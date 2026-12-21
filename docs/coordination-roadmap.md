# Fridica coordination roadmap

**20 December 2026** · [Implementation status and rollout](coordination-implementation.md) · [Architecture RFC](coordination-rfc.md) · [Verification suite](../verification/coordination/README.md) · [Operational evidence](coordination-rfc.md#evidence-and-scope)

Make a campaign the unit of coordination across Slack threads, Jira issues, code reviews and Fridica installations. When a prerequisite clears, the parent should discover the next action, check who can take it and follow it through to a verified outcome. A pause, restart or delayed response must preserve that responsibility.

**First milestone — [recoverable wake-ups](#stage-0--repair-the-watcher-and-wake-ups).** The live v1.1.4 database contained three overdue obligations with no runnable inbox work. A [Rust reproduction](../verification/coordination/witnesses.rs) on v1.1.5 shows one way a pause can leave that state. The historical cause remains unknown.

## Delivery sequence

| Stage | Outcome | Primary repositories | Status |
| --- | --- | --- | --- |
| [0. Repair](#stage-0--repair-the-watcher-and-wake-ups) | Open work survives interruption and incomplete Jira reads | `fridica`, `fridica-core`, `fridica-store-sqlite`, `fridica-agent` | Implemented locally |
| [1. Observe](#stage-1--compare-campaign-decisions-in-shadow-mode) | Explain what the new coordinator would do and why | `fridica-core`, `fridica-store-sqlite`, `fridica` | In progress |
| [2. Enforce locally](#stage-2--run-one-campaign-under-the-new-rules) | Run one proactive campaign with authorized Jira writes and a Slack board | `fridica`, `fridica-agent`, `fridica-slack`, core and store | In progress |
| [3. Coordinate installations](#stage-3--coordinate-multiple-installations) | Transfer responsibility safely across machines and accounts | Core, store, daemon and adapters | Planned |
| [4. Evaluate shared storage](#stage-4--decide-whether-to-add-shared-storage) | Decide whether multi-host availability justifies another store | Core and store maintainers | Conditional |

The [repository boundaries](coordination-rfc.md#repository-boundaries) define where each change belongs. Publish compatible library versions before enabling their consumers. Advance when the exit checks pass. The stages carry no release dates.

## Stage 0 — Repair the watcher and wake-ups

Each of the [four reproduced failures](coordination-rfc.md#four-failures-reproduced-on-the-merged-source) has two checks. The [v1.1.5 witnesses](../verification/coordination/README.md#historical-v115-comparison) pass when the defect occurs. The [current regressions](../verification/coordination/README.md#reproduce-the-source-findings) replay the same event order and require the corrected behavior.

- [x] **0.1 · Recover due work.** In the [thread actor](../src/threads/actor.rs) and SQLite store, park a due wake while paused and rearm it exactly once on resume or recovery. Extend the [parent tests](../tests/parent_compatibility.rs) through database reopen without new chat. Use the [aggregate queries](../verification/coordination/evidence.sql) to assess historical cases before any repair. Never replay an old external action automatically.
- [x] **0.2 · Reject obsolete polls.** Capture the binding generation when a [poll](../src/watch/mod.rs) starts. Reject both late successes and late failures after pause, resume or rebinding, including reuse of the same URL.
- [x] **0.3 · Preserve incomplete watches.** Have `fridica-agent` report query coverage. Carry invalid rows through [issue parsing](../src/watch/stall.rs) as incomplete coverage. Retry a capped, malformed or partial empty result before declaring completion.
- [x] **0.4 · Recognize reopened rulings.** Update [ruling checkpoints](../src/watch/ruling.rs) to distinguish a confirmed closure and reopen from temporary disappearance. Request one fresh decision even when comments are unchanged.

**Exit check.** The four corrected regressions pass in the [watcher](../tests/watch.rs) and parent suites. A repaired page reveals the missing issue, an obsolete poll has no effect and a resumed obligation reaches one disposition or a scheduled recheck. Run [WatchWake](../verification/coordination/WatchWake.tla) alongside the tests.

## Stage 1 — Compare campaign decisions in shadow mode

- [ ] Implement the [deterministic transition interface](coordination-rfc.md#the-smallest-useful-transition-interface) in `fridica-core`. A planner proposes an action. The state machine checks the actor, affected resources, evidence revisions and outstanding work.
- [ ] Add campaign bindings, role grants, versioned observations, recoverable timers and an indexed due queue to `fridica-store-sqlite`. Commit each transition and its audit record together. Keep ambiguous thread-to-campaign links unassigned.
- [ ] Feed the same inputs to the existing runtime and a read-only evaluator. Compare decisions against [ordered runtime fixtures](../tests/corpus/runtime/README.md) and seven days of authorized, redacted observations. Record missing evidence and the reason for each difference.

**Exit check.** Explain every observed decision difference. The evaluator produces zero external actions. After recovery, each outstanding obligation has one recoverable wake or an explicit hold with a recheck. Demonstrate the [mapping from Rust transactions to model steps](coordination-rfc.md#connect-the-specification-to-rust) for at least one complete watch cycle.

## Stage 2 — Run one campaign under the new rules

- [ ] **Proactive scheduling.** Separate [parent planning](../src/threads/manager.rs), due work, [delivery](../src/threads/dispatcher.rs) and reconciliation in the [runtime](../src/threads/runtime.rs). Coalesce repeated [Jira progress signals](../src/watch/progress.rs) while an ask is open. Give every deferral a condition or deadline and a bounded recheck.
- [ ] **Protected follow-ups.** Pilot the [hard and soft requirements design](hard-soft-requirements.md) in observation mode. Compare a fixed private review deadline with the parent's chosen next check for each enrolled duty. Check the [FollowUp model](../verification/coordination/FollowUp.tla) before enabling enforcement.
- [ ] **Seats and decisions.** A parent that wakes to a vacancy checks eligibility and capacity. The campaign manager or delegate assigns the seat. Other parents nominate and track acceptance. Apply the [Jira assignee rule](jira-watcher.md#pi-decisions) without extra PI configuration. Revalidate the proposal, assignee and required approvals. Bind reviews and hardware checks to the current commit.
- [ ] **Jira tracking.** Verify cross-sprint prerequisites and acceptance criteria before transitions. Restrict [planning workers](../src/workers/supervisor.rs) to reads. Route mutations through one authorized writer per resource. Journal the intent before sending and [reconcile uncertain outcomes](coordination-rfc.md#4-jira-writes-slack-delivery-and-uncertain-outcomes) before any retry.
- [ ] **Slack message board.** Publish confirmed milestones, seats, blockers and the next checkpoint in a campaign summary. Track direct requests and decision receipts separately. Preserve [catch-up gaps](../src/slack/catchup.rs) until recovered or explicitly escalated.

**Exit check.** In a pilot, clear a prerequisite while one parent is quota-limited. Another campaign must still deliver queued work. With capacity available, schedule the affected parent within one successful poll plus one scheduler tick. Verify one manager assignment, one accepted seat and a consistent Slack update. Simulate an acknowledgement loss and restart. An uncertain write must become confirmed or visible for review without a blind retry.

## Stage 3 — Coordinate multiple installations

- [ ] Implement [authenticated proposals and receipts](coordination-rfc.md#2-a-campaign-spans-conversations) with stable command IDs, authority generations and expected revisions. Preserve the authorized root writer when the manager uses a different installation.
- [ ] Route shared issues through one resource authority. During handoff, freeze new writes, resolve or quarantine in-flight requests, transfer the checkpoint and advance the ownership generation. Disconnected peers may gather evidence and queue proposals.
- [ ] Extend [Campaign](../verification/coordination/Campaign.tla) and [Dispatch](../verification/coordination/Dispatch.tla) to cover two installations, reordered requests, repeated restarts and a partition during handoff. Replay counterexamples against two daemons.

**Exit check.** Disconnect the peers, rotate the manager and reconnect with duplicated, reordered messages. Verify one accepted assignment, zero stale authorizations, no lost requests and eventual agreement on the campaign state after communication recovers.

## Stage 4 — Decide whether to add shared storage

Keep one SQLite writer per installation through Stage 3. Measure queue age, recovery time and the availability cost of a single owner. If those results justify a shared transactional store, require the same conformance tests plus failover and mixed-version ownership checks. Retain local mode.

**Exit check.** Record the measurements and decision. A shared backend can ship only after demonstrating safe failover with unresolved external writes.

## Verification and release gates

The [bounded model runs](../verification/coordination/README.md#run-the-models) passed, and all thirteen deliberate guard changes produced their expected counterexamples. These results cover separate models. Production conformance remains an implementation milestone.

| Check | What to run | When |
| --- | --- | --- |
| Protocol safety and progress | [WatchWake](../verification/coordination/WatchWake.tla), [Campaign](../verification/coordination/Campaign.tla), [Dispatch](../verification/coordination/Dispatch.tla), [Handover](../verification/coordination/Handover.tla) and negative controls via [check.py](../verification/coordination/check.py) | [CI](../.github/workflows/ci.yml) on pushes and PRs to main |
| Compatibility of observed executions | [Replay committed Rust traces](../verification/coordination/README.md#run-the-coordination-ci-check) with two implementation mutations and a deliberately incomplete capture | Same CI job |
| Rust behavior | Corrected regressions, [recovery fixtures](v0.4-recovery-verification.md), store conformance and replay of model counterexamples | Each implementation PR |
| Operational safety | Track stranded obligations, poll coverage, oldest eligible work, stale authorizations and unknown writes | Before expanding a pilot or transferring ownership |

**Stop expansion** if any active work loses its wake path, a stale command is accepted or an uncertain non-idempotent write is replayed automatically. Follow the [rollout and rollback procedure](coordination-rfc.md#delivery-order-and-exit-criteria) to stop new claims and account for outstanding requests before restoring the prior writer.
