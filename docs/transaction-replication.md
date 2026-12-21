# Independent replication with crash-recoverable two-phase commit

**Status** — Candidate protocol for review before any mutation experiments. No two-phase commit results are claimed.

The [transition method](transition-method.md) should work without Fridica's queue or store. Start from [Gray and Lamport's transaction commit specification](https://lamport.azurewebsites.net/video/consensus-on-transaction-commit.pdf). Use an independent implementation and persistence layer, one coordinator, two participants and two transaction identifiers. Fix the participant roster per transaction. Do not allow transaction identifier reuse.

## Proposed protected state

Key every fact by transaction. Keep each participant's durable vote and terminal outcome, the coordinator's accepted votes and durable decision, the fixed roster, process availability and the authenticated protocol messages in the protected projection. Retry rankings, suggested target and delay, and stale cached views are advisory. Trusted clocks or timers needed for progress must be protected separately.

| Action | Kind | Guard and permitted change |
|---|---|---|
| Suggest | Soft | Change retry advice or cached views. Preserve all protected variables, including messages |
| Vote | Hard | A live participant records one irrevocable prepare or abort vote before announcing it |
| Send | Hard | A live sender emits a matching durable vote or decision. Delay, duplicate and reorder in the network model |
| Deliver | Hard | Authenticate source and transaction against the fixed roster. A duplicate cannot add a vote or change an outcome |
| Decide | Hard | A live, undecided coordinator may abort, or commit only after receiving every participant's prepared vote for that transaction. Persist the decision before sending |
| Learn | Hard | A live participant accepts a matching coordinator decision once. Commit requires a local prepared vote. Terminal outcomes are immutable |
| Crash | Hard | Mark the process down. Lose volatile views, retain durable facts and model in-flight messages separately |
| Recover | Hard | Restore availability and derive pending sends from durable facts. Preserve votes, decisions and terminal outcomes |

A local step may atomically update one process. Do not assume a transaction spanning participants or durable knowledge before delivery. An abort vote excludes a later prepare and permits a local abort. Once prepared, a participant cannot infer an abort from silence.

## Review before freezing

1. Fix delivery, duplication, reordering, crash points, fairness and observation bounds, including a prepared participant blocked by a permanently unavailable coordinator. Preserve this blocking execution. Require eventual recovery, fair service of continuously enabled protocol work and eventual delivery of retried messages only in the positive termination scenario.
2. Specify agreement, all-votes validity, decision stability across recovery and the advisory frame. Record direct assertions and a baseline test suite before designing targeted faults.
3. Freeze the model, adapter, schedules, evidence projection and expected outcomes. Seal revisions separately from the experiment. Keep the independent implementation free of Fridica-specific helpers.
4. Then compare direct tests, generated state and action checks, and trace validation on the same schedules. Separate faults already found by baseline tests, added detections, timeouts, ambiguous evidence and surviving faults. Report costs. If a simpler check gives equal coverage, narrow the claim.
