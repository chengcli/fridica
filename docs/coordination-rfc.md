# RFC — A verifiable coordination protocol for Fridica

**Proposed design · 20 December 2026 · No production changes** · [Implementation roadmap](coordination-roadmap.md)

## Decision

Make **the campaign** the unit of coordination. Keep a Slack thread as the conversation, Jira as the authoritative record of its own issues and transitions, and GitHub as the authority for commits, reviews and merges. Give Fridica a durable record of what those systems establish **together**, who may act next and what it still owes people.

Keep one SQLite writer per installation. Introduce a small, deterministic Rust state machine in `fridica-core`. Have the model propose work and explain decisions. Have the state machine enforce authority, current evidence, wake-ups and effect identity. Move Jira writes behind a gateway that can enforce those decisions. Use a designated owner for each campaign, with other agents sending versioned proposals and acknowledgements.

**First delivery:** repair lost wake-ups, fence watch results, and stop treating incomplete reads as evidence of completion. These changes fit the existing runtime. They should precede a scheduler rewrite or multi-host deployment.

### What changes for a campaign manager

Today, a watcher can discover an unassigned task and tell a parent. Under this proposal, the vacancy remains actionable until acknowledged, reassigned, waived by an authorized person, or explicitly deferred with a wake condition. The parent can look for candidates without waiting for the owner. The **campaign manager normally assigns the seat**. Fridica on another person's account proposes a candidate once and tracks the response. Only the authorized Jira writer records the confirmed choice. A human can see which of those steps has happened.

## Evidence and scope

The live executable reported **1.1.4**, started 19 December at 16:51 UTC. The checked-out Git tree matches [v1.1.5, merge 1929f58](https://github.com/chengcli/fridica/commit/1929f58d6b8c74e1439e2978f2109a0883259166). Treat the observations as a baseline across versions. The Rust witnesses below use the merged code. The service wrote stdout and stderr to a terminal. The user journal returned no entries for that process. The operational logs examined were the SQLite replay, health, audit, delivery, worker and obligation records.

The active database used schema 13. The [aggregate SQL](../verification/coordination/evidence.sql) uses a 20 December 19:15 UTC cutoff, with a separate seven-day sample for job analysis. These are retained rows, excluding weekly archives and pre-migration copies. The cutoff selects observations, not a historical snapshot of mutable states. A later rerun can differ. No transcript, credential, comment body or raw database is included.

| Observation | Consequence for the design |
| --- | --- |
| 186 retained watcher reports between 19 December 19:26 and 20 December 19:01 UTC. Of 185 with open work, **142 (77%)** had zero monitored in-progress tasks. Only two reports contained new stalls. | The old idle timer saw little of the campaign. Zero monitored tasks does not establish inactivity. Version 1.1.5 adds progress signals. Preserve those and track their disposition. |
| 26 retained idle obligations, 25 declined and one answered. Their 27 issue entries represented only 12 distinct thread, issue and Jira update-time combinations. | Group by condition and revision. A decline can be correct. Its rate is not a false-positive estimate. In 1.1.5 a prior decline or deferral suppresses repeats, while an open ask can still be repeated. |
| **Three overdue obligations** in active threads had a done inbox row for their exact current due key and no pending or processing inbox work in the thread. One mention and two signals, due 27–29 November. | A durable obligation can outlive its delivery mechanism. This warrants a read-only repair report. The records do not establish how these three got there or whether a person still needs an answer. |
| During 13–19 December UTC, 80 jobs had Jira tracking briefs. 79 had valid execution intervals, with **15 overlapping pairs**, 10 across threads and none on the same worker. Ten starts lagged queue time by over a minute, maximum 386 s. | A per-worker mutex cannot serialize one Jira resource. These are potential races, not evidence of duplicate writes. Briefs include reads. Intervals use retained start times, which retries can overwrite. |
| No work item ID on those 80 jobs. At inspection, 355 item links and 135 memory rows, but zero work items, campaign mirrors or campaign evidence rows. | There is already link discovery and an unused schema foundation here. Audit the legacy contracts before reuse. An item link alone grants no authority. |
| 74 parent rate-limit audit records across 10 inbox IDs in that week. 37 involved just two watch obligations. The longer one lasted about 376 minutes from creation to disposition. All 1,171 retained parent-turn rows in that window had zero latency and prompt size fields. | Separate quota waits from scheduling delay. Do not infer model speed from these fields. Wake recovery, receipt storage and delivery must make progress while an LLM is unavailable. |
| 1,031 sent outbox rows and two ambiguous notices. Six recorded Jira watcher failure events. | Preserve unknown delivery as a distinct state. Health rows measure recorded events, not total failed requests or customer impact. |

In a **separate read-only preview of the new build** on three live sprints, six Epics had all visible children Done, three items had their visible blockers Done, and one ruling was unassigned. These are prompts for verification. Cross-sprint work, accepted scope and release gates still matter.

## Four failures reproduced on the merged source

The [opt-in Rust witnesses](../verification/coordination/witnesses.rs) use the repository's fake board, real store transactions, actor, controls and restart fixture. All four reproduced. They are characterization tests that pass when the hazard is present. The fourth exercises the pure ruling detector. None issues a Jira write or Slack post.

| Case and minimal schedule | Observed result and source | Required rule |
| --- | --- | --- |
| Due while paused. Pause → sweep → actor consumes due row → resume → reopen DB → sweep again. No newer Slack message. | The obligation is open, the only wake is done and no work is runnable. [Actor quiet path](../src/threads/actor.rs#L483) gives a delay to worker results only. Store `src/unit/attention.rs:178` inserts once by ID and due time. `src/unit/actor.rs:72` settles the token. The unique index includes done rows. | An outstanding generation must always have a recoverable wake path, including when no new chat arrives. |
| Jira returns one Done row and an open row missing `created`. The next response would be valid. | [Parsing](../src/watch/stall.rs#L69) drops the bad row. [Poll evaluation](../src/watch/mod.rs#L250) sets done, and the next pass skips the watch. Independently, agent `src/jira/mod.rs:206–276` returns a capped vector without a coverage flag. | Only verified coverage can justify an absence claim. The reproduced failure retires a **local watch**, not a remote Jira sprint. |
| Start a poll → pause the watch → resume the same URL → return pre-pause Done data. | [Persistence](../src/watch/mod.rs#L530) accepts the old result, retires the watch and opens a progress ask. Current URL and paused flag match again. The [error path](../src/watch/mod.rs#L635) also lacks an epoch check. | Compare the captured binding generation and claim on both success and failure. Rebinding to the same URL must not revive an obsolete poll. |
| Observe an open ruling → it leaves the query → it reappears with identical comments. | [Ruling checkpoints](../src/watch/ruling.rs#L151) remember the previous snapshot indefinitely. The detector emits no new ask. A separate scheduled obligation might still exist. | Track open generations explicitly. Confirm closure or departure before interpreting a later observation as a reopen. |

### What the implementation already does well

- [Slack intake](../src/slack/receiver.rs#L40) and [attention](../src/attention/mod.rs#L121) tie deduplication and inbox creation to durable intake before acknowledgement. Keep that ordering. [Catch-up](../src/slack/catchup.rs#L161) can advance after incomplete passes. A gap needs its own durable recovery record.
- [Turn fencing](../src/threads/commit.rs#L56) checks version, controls, notes, results and recent arrivals. [Commit](../src/threads/commit.rs#L320) writes decisions, jobs and output intents together. The SQL store already takes an exclusive local lock and checks attempts. Extend these mechanisms.
- [Slack dispatch](../src/threads/dispatcher.rs#L84) already has an outbox. Store `src/outbox.rs:155–177,345–366,396–433` preserves dependencies and parks ambiguous sends across restarts. Reuse this discipline for Jira. An operator retry can still duplicate a remote post.
- [Runtime tapes](v0.4-recovery-verification.md) and the core store conformance suite are valuable implementation oracles. Their scripted orders cover examples. Model checking adds adversarial interleavings.

### Where authority and concurrency leak across boundaries

1. **Thread identity and campaign identity differ.** [Jira binding](../src/threads/jira.rs#L38) depends on a job brief prefix and the last line of a worker report. Multiple threads can touch one issue. [Worker setup](../src/workers/supervisor.rs#L273) selects a writable or read-only catalog based on the thread starter and workspace. It does not enforce a particular issue, operation or decision revision on each remote call.
2. **Fairness is only local.** [Runtime pass](../src/threads/runtime.rs#L458) waits for the [manager's batch](../src/threads/manager.rs#L26), then drains up to 100 Slack outputs before scheduling new workers. A slow parent can delay unrelated ready jobs. [Watch discovery](../src/watch/mod.rs#L376) selects up to 1,000 active threads before filtering, then polls sequentially. Quiet campaigns can become invisible at scale. Store `src/archive.rs:280–292` does not protect a thread solely because it has a live watch. These are source-level risks, not measured starvation incidents.
3. **An interrupted job may have succeeded remotely.** Store `src/work.rs:464–489,564–576` can retry certain execution failures and labels running jobs interrupted on recovery. Local attempt checks prevent stale local completions. They cannot revoke a request already sent to Jira.
4. **Model text carries policy that the runtime cannot yet prove.** [Seat guidance](../assets/prompts/jira.md), [ruling interpretation](../assets/prompts/jira-rulings.md) and peer evidence are useful inputs. A matching display name or a message sent from a shared account cannot by itself distinguish a human from an automation. Preserve the assignee workflow, and record the strength of the evidence explicitly.

The dependency references above use [core 0.7.0](https://github.com/chengcli/fridica-core/tree/52d497a93e18a65dede9237cc7c3af1ef84d95bb), [store 0.5.0](https://github.com/chengcli/fridica-store-sqlite/tree/b3b69f72159d01925f6d35ab3e2d7fd7c04c1334) and [agent 0.8.1](https://github.com/chengcli/fridica-agent/tree/110a3bbae43b644b69898314d027d2b06afa8960), matching the [v1.1.5 lockfile](https://github.com/chengcli/fridica/blob/1929f58d6b8c74e1439e2978f2109a0883259166/Cargo.lock). The adjacent `fridica-agent` checkout was 0.6.2. The matching checkout was `fridica-agent-watch`.

## Target architecture

```mermaid
flowchart LR
  S[Slack messages and controls] --> I[Durable input and provenance]
  J[Jira and GitHub observations] --> I
  W[Workers and peer agents] --> I
  I --> C[Campaign state machine]
  C --> DB[(SQLite transactions)]
  DB --> Q[Due work and reservations]
  Q --> P[Parent and specialist planners]
  P -->|Proposals| C
  Q --> G[Effect gateway]
  G -->|Scoped request| R[Slack, Jira, worker transport]
  R -->|Receipt or uncertainty| I
  DB --> V[Slack board and dashboard views]
```

The campaign owner serializes **accepted decisions**. Planning, evidence gathering, unrelated issues and independent campaigns run concurrently. A remote call never holds a database transaction. Timers are durable facts. A process-local timer is only a way to wake the scheduler.

### Repository boundaries

| Owner | Proposed responsibility | First API or change |
| --- | --- | --- |
| `fridica-core` | Typed domain events, pure transitions, authority checks, evidence and retry rules. No network, clock reads, randomness or prompts in a transition. | Add `coordination::{campaign, work, watch, effect}` and narrow store traits. Extend `conformance_tests!`. Start as modules to avoid publishing another crate before the API stabilizes. |
| `fridica-store-sqlite` | Claims, unique logical keys, expected-version checks, atomic state + event + effect writes, crash repair and projections. | Add a forward migration after v13, feature-gated store interface, and conformance tests using two stale clients. Validate against the existing `work_items`, `campaign_mirrors` and `campaign_evidence` contracts before changing or backfilling them. |
| `fridica` | Runtime, fair scheduling, handlers, parent prompts, role-aware UX, supervision and traces. | Move [watch evaluation](../src/watch/progress.rs) into core incrementally. Split scheduler lanes. Translate current parent actions into typed proposals. Preserve the CLI and existing thread controls. |
| `fridica-agent` | Vendor adapters and restricted execution. Distinguish complete and incomplete reads. Return structured results, including unknown outcomes. | Add a compatible `search_with_coverage` first. Add narrow commands for assign, transition, comment, carry over and complete sprint. Give planning workers read-only Jira access. Keep write credentials and raw write tools in the gateway. |
| `fridica-slack` plus daemon Slack adapter | Transport, provider identities, message revisions, thread receipts, channel limits and catch-up gaps. | Keep HTTP/Socket Mode wire details at the edge. The daemon enforces which authenticated actor can authorize an action. No campaign policy in a renderer. |
| This repo's [verification directory](../verification/coordination/README.md) | Versioned protocol specs, counterexamples, state projection and implementation checks. | Pin model and source versions together. Publish conformance fixtures with core so all stores consume the same cases. |

**Why this split:** a prompt-only update cannot repair an already consumed delivery key. Replacing SQLite with a shared broker would leave the same missing protocol rules. Retain the local transaction boundary, extract policy and add a remote authority service only where several writers genuinely need it.

### The smallest useful transition interface

```rust
// Proposed interface, not an existing API.
fn decide(state: &Snapshot, input: &VerifiedInput, now: LogicalTime)
    -> Result<Plan, Rejection>;

struct Plan {
    expected: Vec<VersionCheck>, // only resources read by this decision
    changes: Vec<DomainEvent>,
    obligations: Vec<WakeChange>,
    effects: Vec<EffectIntent>,
}
```

The parent can propose `Nominate`, `AssignSeat`, `RequestEvidence`, `RecordVote`, `TransitionIssue` or `PostUpdate`. The kernel normalizes and validates the proposal. A transaction checks its read set, writes the events, advances the projection, changes obligations and inserts any outbox intent together. A conflict returns the changed facts to the planner. A repeated input with identical content returns its prior disposition. Reusing its ID with different content is a conflict.

Use a **small append-only decision log plus current projections**. Retain existing tables and foreign keys for operational state. Rebuilding every message and worker state from a global event stream would make migration and privacy harder. Keep evidence references and digests in the log, with raw content governed by the existing owner and archive policy.

| Record | Identity and minimum state |
| --- | --- |
| Campaign, binding | Stable campaign ID, owner workspace and authorizing root, manager grant and generation. Many Slack roots, rounds and Jira sprints can be attached through verified binding edges. Do not merge campaigns by a shared issue mention. |
| Resource | Provider, tenant and immutable resource ID. Keep key, URL, head, sprint and thread names as attributes. Store a monotone local revision and provider observation separately. |
| Command or event | Origin installation, stable event ID, schema version, actor, provenance, target, cause, policy version and expected revisions. Unique origin + ID. Preserve receipt time and provider time separately. |
| Obligation | Subject, reason, condition generation, responsible role, deadline, wait predicate, next eligible time, last disposition and one live token. Unique active key per subject, reason and generation. |
| Seat and evidence | Campaign, lane, role, seat number, grant generation, member, acceptance state. Evidence includes artifact ID, head or proposal revision, producer, verification result and source receipt. |
| Effect and attempt | Logical intent ID, target, operation, basis, payload digest, status, attempt number, claim epoch, send time, receipt and next reconciliation. Separate attempts preserve history. |
| Watch and observation | Binding generation, poll sequence, due time, claim, scope, page coverage, invalid rows, source revision, observation time, next retry. Retain last good snapshot separately from last error. |

Never derive a command ID from free-form model text or a job attempt. For example, a review request is keyed by campaign, PR, head, seat, assignee and purpose. A deliberate second reminder needs a distinct scheduled stage. A Jira transition targets the tenant and immutable issue, with the accepted decision ID and expected prior state. Keep an effect ledger shared by every thread under the same authority.

## Protocols to implement

### 1. Durable work and fair wake-ups

1. A condition becomes true. Upsert one active obligation and one recoverable wake generation in the same transaction. Coalesce a later poll of the same condition even when the original ask is **open**, waiting on quota or already running.
2. Claim by compare-and-swap on generation, state and owner epoch. A pause prevents new dispatch. If pause wins after claim, retain the wake as parked. Resume re-arms it transactionally. A mere observation or empty model response cannot consume the last wake. Restart reclaims incomplete local planning and routes uncertain external sends to reconciliation.
3. Distinguish `waiting_for_fact`, `deferred_until`, `handled`, `declined_for_revision`, `blocked` and `superseded`. A wait has a typed predicate and a bounded recheck. Example: wait for a named PR to merge, wake on verified merge or a recheck timer. Avoid another generic stall ask in the meantime. A deadline change advances the timer generation. The original due timestamp is evidence, not the sole delivery identity.
4. Separate the durable claim loops for ingress, control, due work, parent planning, remote execution, delivery and reconciliation. Use bounded per-provider and per-owner concurrency, round-robin by campaign with aging, and short turn batches. Preserve one active planner per thread initially. A slow model should not delay committed Slack messages in unrelated threads. Backoff uses a provider reset time and jitter. Reserve capacity for controls and receipts.
5. Query due watches by indexed `(state, next_due, id)`. Recover fair ordering on restart. Persist backoff and gaps. A thread archive can remove transcript detail only after retaining its campaign binding, obligations and recovery references. Never archive the only way to find a live watch.

**Recovery migration:** run the spent-key query in shadow mode, distinguish human-resolved history from actual debt, and offer one internal reconciliation turn per affected thread. Do not resend old messages or re-execute expired work automatically. Enforce a unique current generation so repairing twice is safe.

### 2. A campaign spans conversations

One installation owns the campaign ledger. Keep **manager**, **authorized Jira writer**, **assignee/PI**, **implementer**, **reviewer** and **verifier** as separate capabilities. A worker's compute placement grants no role. The manager may operate through another installation. Preserve the existing rule that the authorized root author's installation performs Jira writes for that binding.

- A vacant seat creates a request to its manager. Another parent can nominate an eligible person and track the request, without appointing them. The manager or explicit delegate assigns. The member accepts or declines. Decline, expiry or a conflict reopens the vacancy. Record the seat separately from the Jira assignee.
- Verify independence, required skills, capacity and exclusions against the current charter and roster. A new GitHub head keeps eligible reviewers but invalidates their prior head-specific approvals, CI and hardware evidence. Count distinct principals. A design ruling can survive a code revision only when its declared scope permits that.
- Use the **current Jira assignee** on a ruling, preserving the zero-extra-ID workflow. The display name locates a candidate. Record the Jira account if available and detect conflicts. Bind the vote to issue, open generation, assignee generation, proposal comment ID, body revision and approval rule. A proposal edit, reopening, conflicting vote or reassignment invalidates stale evidence. A question remains a question. Never use the first responding commenter to fill a vacant PI role.
- A matching name on a shared account is evidence under the existing owner policy. It cannot prove human authorship. Record provider identity, automation markers and confidence. For a policy requiring human-only approval, require an independent authenticated action when origin is ambiguous. This is a proposed stronger policy for sensitive decisions. It does not silently redefine ordinary `Agree` or authorize merges.
- Cross-installation messages carry an origin, command ID, campaign, role grant, manager epoch, expected revisions and correlation ID. Authenticate the submitting principal through a trusted adapter or direct authenticated channel. Plain Slack text and copied metadata alone cannot grant authority. Store a durable receipt before acknowledging and return the same receipt to duplicates. Detect gaps by per-origin sequence and request replay. Partitioned peers can gather evidence and queue proposals. They cannot promote themselves to writer.
- When two campaigns share an issue, route changes through the same **tenant/resource authority**. A handoff freezes new mutating claims, drains or quarantines in-flight effects, transfers the checkpoint, then advances the owner generation. With separate SQLite files this requires a designated gateway or a shared transactional registry. If neither exists, make competing installations read-only. A local lock or timestamp cannot prevent split brain.

### 3. Jira observation, action and readback

Capture `(binding, generation, claim, poll_seq)` before I/O. Increment the generation on pause, resume, rebind, close, restore or ownership change. Both success and error commits require current authority, active controls, matching generation and claim, and a newer sequence. Ignore stale responses with a diagnostic. Do not let a stale failure extend a new binding's backoff.

Make coverage explicit per query and predicate. Distinguish `complete`, `truncated`, `unreadable`, `access_unknown` and `inconsistent`. Track cursor completion, scope, invalid rows, duplicates, time and visibility. A page limit, missing field or conflicting page needs a repair read. Even a complete enumeration may span changes or omit inaccessible issues. Do not treat multiple query pages as an atomic Jira snapshot.

| Observation | Next authorized step | Insufficient evidence |
| --- | --- | --- |
| Open Epic without active children | Check roster, schedule, work elsewhere, blockers and capacity. Route vacancies to the manager. | Absence from a single sprint is not absence of work. |
| Last visible child or prerequisite Done | Re-read the issue, all relevant children and links across sprints. Check current artifact and acceptance gates. | No automatic cascade to Done from a count. |
| To Do near deadline or no active implementation | Verify due time, working calendar, holds and predecessor state. Start authorized work or request a specific decision. | A future sprint can be intentionally idle. |
| Unassigned or reopened ruling | Resolve the designated PI from authorized records. Track a new open generation and verify the current proposal. | Absence from a partial query cannot create or erase a generation. |
| All visible rows Done | Verify sprint scope, goal, deferred destination and authority. Confirm the remote sprint state after any transition. | Keep a lightweight reconciliation watch until closure is verified, explicitly stopped, or handed off. |

**Example.** A round-two thread moves two items to its sprint. The readback updates the canonical issue projection and invalidates the round-one close plan. When the design note merges, the round-one parent sees both moves and checks the remaining gates. The authorized writer skips satisfied transitions. If a performance waiver alone is unresolved, the parent asks the PI about that waiver once and continues independent closures. A Slack receipt names verified changes and the remaining decision.

### 4. Jira writes, Slack delivery and uncertain outcomes

A job result is a proposal or evidence. Only the gateway reserves a mutating effect. In one transaction it checks the campaign grant, root writer, revision, policy, open prerequisites and existing logical intent. External I/O follows commit. Record each attempt before sending.

```text
planned → reserved → confirmed by matching receipt or verified postcondition
                   → rejected before application → retry only after revalidation
                   → unknown → reconcile → confirmed | operator review
stale plan → superseded → replan from fresh facts
```

- **Jira.** Narrow the worker's available tools to read-only or a gateway method bound to a specific intent. A prompt cannot enforce this if a worker still has broad raw credentials. Check preconditions near dispatch. Prefer provider conditional updates where available. Otherwise serialize cooperating writers, read back, and route conflict or uncertainty for review. A matching final status can satisfy a goal without proving who caused it. Creates, comments and assignments need different reconciliation strategies.
- **Slack message board.** Keep a durable per-campaign view keyed by board root and verified message timestamp. Project current milestone, seats, blockers, next checkpoint and links from committed facts. Coalesce changes by projection version. Separate the replaceable board summary from explicit requests and immutable decision receipts. Use an authorized edit only on a known Fridica-owned message, otherwise a thread delta. Preserve per-thread causal dependencies, avoid repeat mentions and record delivery independently of task completion. An uncertain initial post blocks dependent edits until resolved.
- **Catch-up.** Deduplicate Socket Mode and history by provider identity, preserving edit/delete revisions separately. A durable channel gap owns a low-priority backfill obligation and remains visible even if the high-water mark advances. Distinguish an inaccessible root from a verified deletion.
- **Limits.** A lease revokes future local reservations. It cannot recall a request already on the wire. A negative search after timeout does not establish non-application. On an ambiguous send, do not grant a new writer permission to retry merely because time elapsed. For a non-idempotent endpoint, explicitly trade automatic progress for manual resolution. Never promise exactly-once external effects under arbitrary partitions.

## Verification as part of development

Use [TLA+ and TLC](https://docs.tlapl.us/using:tlc:start) for small, explicit models of concurrent schedules. The [executable package](../verification/coordination/README.md) includes configs, a checker, negative controls and Rust witnesses. The following results are from local runs with [TLA+ tools 1.7.4](https://github.com/tlaplus/tlaplus/releases/tag/v1.7.4).

| Model | Distinct states | Properties checked and examples found by removing guards |
| --- | ---: | --- |
| [WatchWake](../verification/coordination/WatchWake.tla) | 76 | An open board cannot be retired by a partial result, an obsolete poll cannot commit, an active obligation keeps a recoverable token. Remove the pause fence and a pre-pause read commits after resume. Remove wake retention and a spent key strands a due obligation. |
| [Campaign](../verification/coordination/Campaign.tla) | 3,137 | Only the manager generation in force at assignment, accepted seats, current review and CUDA evidence, and current ruling basis can reach the decision. Removing the head check admits a CUDA run from the previous head even with three fresh reviews. |
| [Dispatch](../verification/coordination/Dispatch.tla) | 168 | Two planners, one logical effect and one gateway. A stale observation cannot reserve a send. Unknown outcomes cannot be replayed automatically. Removing the latter rule admits a duplicate remote application after an acknowledgement is lost. |

All three finite configurations passed. Each of **eight** guard mutations yielded the expected invariant violation. The checks cover separate abstractions, not their full composition. The watch and dispatch models also check conditional liveness. The campaign model checks safety only. No fairness assumption forces a PI to respond. A manual escalation is a durable disposition, not a successful remote write. The finite bounds, lack of general partition/reordering proofs and modeled trust assumptions are detailed in the verification README.

### Connect the specification to Rust

The [test-only trace harness](../verification/coordination/trace/README.md) implements the first bounded checks for [issue #212](https://github.com/chengcli/fridica/issues/212). It observes committed state at controlled barriers. General concurrent recording inside each production transaction remains future work.

1. **Define a refinement map.** Normalize a store transaction to a protocol step. For example, a successful watch claim maps to `Start`, a generation-checked result and new ask to `Finish`, durable scheduling to `Sweep`, and a worker's authorization to `Reserve`. Treat metrics-only writes as stuttering. An RPC intent and result are distinct steps. Never collapse them across an await.
2. **Instrument the commit, not just the log line.** Emit a small event containing stable event ID, cause, resource IDs, version before/after, claim, outcome, evidence refs, monotone local commit sequence and logical time. Record a rejection reason. Store it atomically with the changed rows. Project away prompts, names, credentials and unbounded payloads. Report missing coverage explicitly.
3. **Check conformance in both directions.** Replay minimal TLC schedules against real Rust + temporary SQLite with a controlled clock and deterministic adapter barriers. Feed redacted runtime transitions into a trace-constrained model that checks each edge. Missing events produce an inconclusive result. An accepted trace is not an exhaustive proof. Make the model’s invariants executable as Rust assertions in the existing core conformance suite.
4. **Test the boundaries TLC abstracts away.** Use generated event sequences for pure reducers, fault injection at every commit/network boundary and store-reopen tests. Use a Rust concurrency checker such as Loom only for small shared-memory primitives. Use integration tests for SQLite locks, process death, transport timeout, out-of-order webhooks and provider pagination. Keep the existing frozen runtime tapes.
5. **CI policy.** On protocol changes run the three pinned configurations, all negative controls, the corrected Rust regressions and store conformance. Fail on unexpected counterexamples, checker errors or a negative control that stops detecting its intended fault. Keep sanitized action traces as artifacts. Nightly, expand to two authorities, overlapping sprints, competing transfers, lease expiry, delayed acknowledgements, repeated restarts and mixed protocol versions. Track model version and bounds with each result. Require review of weakened properties or new fairness assumptions.

The proposal adds **no production verification dependency**. Later, if small bounded checks stop scaling, separate the protocols by their interfaces. Prove high-value invariants inductively with TLAPS or verify small pure Rust functions separately. Neither replaces the trace mapping or tests against actual services.

## Delivery order and exit criteria

| Stage | Work and release order | Exit test |
| --- | --- | --- |
| 0 · Reliability fixes | Port the four witnesses into failing tests. Fix scheduling and recovery in store/core, coverage in agent, epoch checks and ruling reopen in Fridica. Publish compatible dependency versions before enabling consumers. | All four inverted tests pass across restart. No pre-control success or error mutates a new binding. A 500-row prefix, invalid row and partial empty page cannot retire a watch. |
| 1 · Observe | Add typed event IDs, campaign bindings, role grants, readiness conditions and an indexed due queue. Derive projections beside current state. Run a **read-only shadow** evaluator. | Explain every decision difference on synthetic tapes and seven days of authorized, redacted observations. No shadow effects, no duplicate live token per generation, no unexplained orphan on restart. |
| 2 · Enforce locally | Enable the reducer for one opt-in campaign. Separate planning, delivery and scheduling loops. Move Jira writes behind the gateway one operation at a time. Keep only one dispatch path enabled per resource. | With a deliberately blocked parent, another thread still dispatches. A stale head or grant rejects the send. A crash before/after each RPC yields confirmation or a visible unresolved intent, never a blind replay. |
| 3 · Coordinate owners | Introduce authenticated cross-owner proposals, acceptance, manager transfer, durable deduplication and a shared resource authority where needed. | Partition two daemons, rotate the manager, reconnect with reordered duplicates and verify one accepted assignment, no stale authorization, no lost pending requests and converged projections. |
| 4 · Expand selectively | Consider a shared transactional store for multi-host availability only after the single-owner protocol and operator recovery are demonstrated. Keep local mode supported. | The shared store passes the same conformance suite, failover tests and ownership-transfer model. Its operational benefit is measured. |

**Rollout and rollback.** Start with additive migrations and independent feature switches for observation, scheduling and mutation. Backfill a binding only from verified links and a known writer. Quarantine uncertain joins. Old versions must refuse write ownership for migrated resources. On rollback, disable new claims, drain or quarantine every in-flight and unknown effect, export unresolved intent IDs and verify the old path can honor them. Never restore a pre-upgrade snapshot over later remote writes.

**Release dashboard.** Report overdue obligations without a runnable, parked or deliberately held path, oldest eligible time by queue, stale claims rejected, polling coverage by reason, newly actionable versus repeated asks, pending seats by manager, current-head evidence gaps, unknown external outcomes and time to verified resolution. Measure percentiles separately for queue, model, adapter and quota delay. Proposed initial gates are zero stranded active generations, zero accepted stale commands, zero automatic replays of uncertain non-idempotent writes, and a detected condition reaching an independently schedulable parent within one successful poll plus one scheduler tick when capacity is available.

**Scope of this RFC.** The protocols, checks, SQL and witnesses are design artifacts. No runtime migration, daemon restart, credential change, Jira update, live obligation repair or Slack message is part of this work.
