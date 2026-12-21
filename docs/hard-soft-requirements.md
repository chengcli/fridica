# Hard requirements and soft contracts in Fridica

Research decision · 21 December 2026 · [Roadmap](coordination-roadmap.md) · [Executable checks](../verification/coordination/README.md)

**Protect each accepted commitment and let the agent choose the next step.** A campaign manager can arrange an independent review, collect a reproducer privately or prepare a provisional comparison. Those choices should remain open even when publishing the result requires approval. For work explicitly marked for tracking, the runtime should preserve a separate date for private review. Moving the work date must never silently move the review date.

This branch contains a design model, two paired Rust experiments and an observational study. The independent review mechanism is a proposal. The live installation still uses ordinary asks and rechecks.

## What belongs where

Use two questions. Would a violation be unacceptable even once? Can the runtime establish the relevant fact from trusted state at the moment it acts? If a mandatory condition cannot be established, hold that operation for verification. Let independent, authorized work continue.

| Situation | Enforce structurally | Leave to the parent contract |
| --- | --- | --- |
| A peer sends a manuscript link | Check the local owner's project selection for a targeted job. Suppress repeated requests for the same missing selection. | Find a way to review supplied text, ask for a specific missing input or suggest a smaller task. |
| A reviewer challenges a claim | Keep publication privileges and final approval separate from permission to prepare evidence. | Qualify the claim, choose the next experiment or route a counterexample to the integrator. |
| A Jira ruling arrives | Check the current assignment, proposal generation and evidence before applying a reserved ruling. A message claiming approval grants no authority. | Explain the options, recommend one and continue unrelated tasks. |
| A campaign duty is due | Persist the duty, revalidate its generation at commit, deduplicate the review and preserve its deadline across restarts. | Decide whether to wait, ask a focused question, use a different artifact or delegate. |

The table describes the **target split**. Current mechanisms include the [manuscript guard](../src/threads/overleaf.rs), [Jira polling checks](../src/watch/ruling.rs), [decision validation](../src/threads/actor.rs), [atomic commit](../src/threads/commit.rs) and [parent contract](../assets/contract.md). The contract guides judgment. It cannot certify scientific truth, force another person to answer, or make a text claim into authority. A structural rule can be general when it constrains evidence and effects without prescribing the solution.

## The case that motivated the study

A manager's agent treated preparing a working comparison and releasing the supporting branch as one decision. A reviewer repeatedly requested access to a manuscript despite having a draft. An authorized manager instruction separated the two choices. The agent requested a qualified private comparison and routed the existing draft to the reviewer. The reviewer accepted and returned a critique without manuscript access.

Two interventions occurred together, a contract edit and a specific owner instruction. This case demonstrates an available alternative. It cannot identify the effect of the prompt alone or show that the model discovered the alternative unaided. The public research artifact omits the messages, identities and unpublished content.

## What the running instance showed

The [read-only analysis](../verification/coordination/follow_up.py) used one SQLite snapshot of the local Fridica 1.2.0 store, schema 14. The window runs from 20 December 2026 at 16:10 UTC through 21 December at 16:10 UTC, exclusive. It spans a restart. These are retained records from a single installation. Archive and retention gaps can remove observations.

| Observation | Count | Interpretation |
| --- | ---: | --- |
| Complete actor commits | 130 | One row per committed turn. No incomplete actor rows in this window. |
| Incoming message turns requesting a reply | 14 | A request to send is distinct from a delivery receipt. |
| Of these, replies without a new job, ask, handoff, worker control or disposition | 5 | Candidates for review. Answers, memory edits and useful directions in prose are possible. |
| Candidates already carrying another future ask | 5 of 5 | A thread-wide timer check would accept every candidate, including the motivating case. |
| Commits triggered by a due duty | 11 | Seven explicitly deferred the triggering duty and four declined it. None omitted it. |
| Deferrals accompanied by a job in the same turn | 5 of 7 | Co-occurrence alone cannot show that the job addressed this duty. |

The denominator excludes triage, failed attempts without an actor commit and inbox events observed without a decision. A repair contributes its committed result once. The analysis matches the triggering obligation by ID. An answer request, a handoff and a decline are distinct from externally verified completion. We did not label the five candidates as failures.

**Sensitivity check.** For each of the seven deferrals, set a hypothetical review time to the due timestamp visible at that turn plus the interval below. Keep the observed proposal unchanged. A later checkpoint can bypass a review if the scheduler follows only that checkpoint. If the turn was already late, only an earlier independent sweep could have helped.

| Illustrative interval | Already due at commit | Checkpoint crosses review time | Checkpoint at or before review time |
| --- | ---: | ---: | ---: |
| 4 h 48 min | 1 | 1 | 5 |
| 24 h | 0 | 0 | 7 |
| 48 h | 0 | 0 | 7 |

These intervals sample the [follow-up guidance](../assets/contract.md). Each probe starts from that turn's due date. We lack an immutable enrollment deadline in these traces. The counts cannot establish an actual missed deadline or compliance with a priority policy. In production the anchor must persist across deferrals.

A separate, current-state [diagnostic](../verification/coordination/monitor.sql) found three overdue items on active threads with a spent wake key and no pending or processing inbox row. All three due dates were in November, before this observation window. They are historical review candidates. The query cannot establish their cause or whether the work still matters. The study left them untouched.

## Two paired experiments

Both experiments use a scripted parent, temporary SQLite and the real Rust actor. They measure the runtime's response to a fixed proposal. Neither measures how often an LLM will generate it.

1. **Time.** In the [scheduler experiment](../tests/parent_compatibility.rs), two valid deferrals at hours 0 and 36 set the next check to hours 36 and 72. After reopening SQLite, the hour 48 sweep queued **zero** wakes with the moving checkpoint alone and **one** when the first turn also created a separate hour 48 review ask. Both runs queued the original duty once at hour 72. The existing [automatic recheck](../src/threads/commit.rs) handles omitted dispositions. A valid explicit deferral bypasses that fallback. The generic quiet-turn signal has not fired after two turns. An ordinary extra ask demonstrates feasibility but can itself be omitted, moved or closed by the parent.
2. **Choice.** In the [manuscript experiment](../tests/actors.rs), the same peer supplied a link and quoted a claim. Without owner selection, a job targeting the manuscript produced **zero** jobs. A job restricted to the supplied claim produced **one** queued job under identical project permissions. This establishes admission of one alternative. It does not establish successful execution or review quality.

## Proposed protocol

Enroll only a duty accepted under an explicit charter, an owner instruction or an authorized tracker transition. A casual message and a model's assertion that work exists are insufficient. Give it a stable duty ID, a current assignment generation, an owner-approved review time `H`, a changeable planning checkpoint `P`, an evidence criterion and a private review flag.

- **At proposal time** the parent can choose any permitted plan and change `P`. A valid proposed deferral can extend beyond `H`. A missing proposal leaves the review intact.
- **At commit** recheck authority, duty and generation inside the transaction. Only evidence meeting that duty's criterion can retire it. For example, a confirmed post can settle a promise to send a file. It cannot settle a promise to reproduce a result. An owner cancellation is a distinct verified outcome.
- **At the first eligible sweep at or after `H`** atomically record one private review for an unresolved duty, even if `P` is later. A review flag grants no permission to contact someone, change Jira or publish. A regular checkpoint may still run later. Keep the flag and evidence across restarts.
- **During handover** invalidate stale proof and preserve the review time. An explicit authorized reschedule should create a recorded revision. Honor pauses and holds. The bounded model below assumes a continuously eligible scheduler and a fixed deadline.

Start with a read-only comparison in [roadmap stage 1](coordination-roadmap.md#stage-1--compare-campaign-decisions-in-shadow-mode). Put the duty transition and evidence rules in `fridica-core`, atomic state and uniqueness in `fridica-store-sqlite`, and enrollment, timer sweeps and operator visibility in `fridica`. Keep tool-specific evidence adapters in their existing repositories. Compare prospective flags with human judgments before enabling any enforcement. Do not infer new enrollment from historical Slack prose.

## A candidate CAV 2027 result

**Research question.** What information must a coordinator retain so that an agent can revise its plan freely while every enrolled duty receives timely review or verified closure?

**Draft paper paragraph.** We study a failure that survives reliable wake delivery. An agent can satisfy every local deferral check while moving the next opportunity for review beyond an agreed deadline. We separate the agent's planning checkpoint from a review deadline that survives changes to the plan. On a controlled Rust and SQLite schedule with two legal deferrals and a restart, a separately scheduled review restored the missing wake without moving the planned work. A bounded TLA+ model checks that arbitrary proposals, including silence, preserve review or verified closure under fair scheduling. A pilot on 130 retained operational turns motivates tracking individual commitments. It does not estimate how often deadline violations occur.

**A lower bound on observable state.** Assume the scheduler must raise a review on the first sweep at or after the agreed deadline, must never raise it early, and cannot consult an external deadline oracle. Consider two open duties in otherwise indistinguishable histories, both with a current proposed check at hour 72. One has a review deadline of 48, the other 60. No evidence arrives. At hour 48, the correct outputs differ. Any scheduler seeing only the mutable checkpoint and identical remaining inputs must make the same choice on both. It violates one requirement.

More generally, for `N` distinguishable review deadlines and identical plans, each pair has a separating sweep if the environment can schedule a sweep at the earlier deadline. Thus the combined durable state available after restart must distinguish at least `N` cases, requiring at least `ceil(log2 N)` bits of deadline information in the worst case. An immutable enrollment time plus a fixed interval, a timer queue or a replayable enrollment log can all encode this information. This argument assumes exact review timing at eligible sweeps, arbitrary proposal changes and no intervening trusted input. It does not require a particular schema or apply when early reviews are allowed. The Rust example illustrates the scheduling distinction. It does not prove that SQLite lacks reconstructible history.

**A sufficient construction for one duty.** Preserve the deadline information separately from the mutable plan and retain a monotone review flag. With eventual clock progress and fair sweeps, either a verified retirement occurs or the review becomes continuously enabled at the deadline. Arbitrary proposals cannot disable it. Fairness then yields review. Neither model cooperation nor eventual human response is a premise.

The [bounded TLA+ model](../verification/coordination/FollowUp.tla) and [configuration](../verification/coordination/FollowUp.cfg) explore one duty, two clock ticks, at most one rebind and one atomic restart that drops an uncommitted read. The clock saturates at the deadline. Weak fairness applies to ticking and sweeping. Evidence is an abstract trusted input. The model checks an enduring review or retirement, `<>[](retired \/ review)`. It also checks retirement evidence, current generation and a review flag on the first unresolved due sweep.

| Removed safeguard | TLC witness after initialization | Failed invariant |
| --- | --- | --- |
| Require evidence for closure | ClaimDone | NoSilentLoss |
| Revalidate the evidence generation | ReadEvidence → Rebind → Commit | CurrentEvidence |
| Preserve the independent review deadline | Tick → Tick → Propose → Sweep | ReviewOnFirstSweep |

TLC generated 1,134 states and explored 238 distinct states with an empty queue. The protected model passed. These are model counterexamples. No trace adapter currently establishes that Rust implements this proposal. A fair sweep may be arbitrarily late in real time. A private flag says nothing about human response, publication quality, multi-host delivery or whether a checker correctly recognizes evidence.

### Relationship to prior work

- [Shield synthesis](https://link.springer.com/article/10.1007/s10703-017-0276-9) studies correcting unsafe outputs while minimizing interference. An agent that emits no proposal leaves a separate scheduling problem.
- [Maximum Realizability for Linear Temporal Logic Specifications](https://arxiv.org/abs/1804.00415) gives soft temporal requirements quantitative semantics. A natural-language preference here has no optimality guarantee.
- [ContrAgent](https://arxiv.org/abs/2609.18128) compiles finite-trace contracts for online supervision and offline evaluation. [SARC](https://arxiv.org/abs/2605.07728) already discusses hard constraints, monitoring, escalation and propagated authority. Combining policies and guards alone is a weak novelty claim.
- [Formal Verification of Agentic Systems over Operational Data](https://arxiv.org/abs/2608.03609) identifies conditions for finite-domain verification with persistent data. Our bounded check establishes no such general abstraction theorem.

The paper could use this as a measured extension to the existing work on [lost wakes](coordination-rfc.md) and [trace validation](../verification/coordination/trace/README.md). A wake can survive a crash while repeated legal changes still postpone review. The candidate contribution is a precise distinction between those failures, a requirement on retained information and implementation evidence under identical schedules. The elementary lower bound alone is insufficient to establish novelty.

### Evaluation before making a stronger claim

Freeze a benchmark of known and held-out coordination situations. Include silence, duplicate deliveries, late evidence after reassignment, owner holds, repeated plausible deferrals, and unseen ways to satisfy the task when an artifact is inaccessible. Use identical inputs and permission boundaries. Run proposed effects only against isolated adapters.

| Arm | Planning rule | Question answered |
| --- | --- | --- |
| Fixed workflow | Use a prescribed next action and a fixed review timer | How often does the workflow block a viable alternative? |
| Contract alone for progress | Use the parent plan and its nominated checkpoints, preserving mandatory access checks | When does an omission or moving checkpoint hide a duty? |
| Current runtime | Add validation and automatic rechecks for omitted dispositions | What remains after the existing safeguards? |
| Proposed hybrid | Keep the same parent proposals and add independent protected reviews and verified retirement | Which missed reviews are recovered and how many unnecessary reviews result? |

First replay identical proposals for each compatible enforcement arm to isolate scheduling effects. Separately randomize the prompt while holding the runtime fixed to measure planning quality. Record versioned prompts, model, sampling settings and seeds where available. Use blinded independent judgments for acceptable alternatives and unnecessary reviews. Report disagreement, task-level paired differences, uncertainty and censored cases. Measure unsupported closures, late or duplicate reviews, time to first useful authorized action and success on held-out tasks. Treat silence and legitimate waits as separate outcomes. Compare against a direct assertion on the same schedule as well as a model-derived verdict.

## Reproduce the pilot

From the repository root, use Python 3.11+, cached Rust dependencies and the [pinned TLA+ tools](../verification/coordination/README.md#run-the-models). The first command needs an authorized local database. It opens one read-only transaction, emits aggregate JSON and makes no network calls. Later retention changes can change the counts. The tests use only synthetic data.

```sh
python3 verification/coordination/follow_up.py "$HOME/.local/state/fridica/state.sqlite3" \
  --start 2026-12-20T16:10:00Z --end 2026-12-21T16:10:00Z
python3 -m unittest discover -s verification/coordination -p 'test_*.py'
cargo test --locked --offline --test parent_compatibility \
  repeated_explicit_deferrals_and_an_independent_review_horizon -- --exact --nocapture
cargo test --locked --offline --test actors \
  manuscript_guard_allows_an_independent_review_of_supplied_text -- --exact
python3 verification/coordination/check.py /tmp/tla2tools.jar
```
