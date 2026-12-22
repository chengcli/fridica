# Replaying a committed execution

[Run the CI command](../README.md#run-the-coordination-ci-check) from a clean checkout. [Issue #212](https://github.com/chengcli/fridica/issues/212) asks whether the same protocol can explain what Rust committed. The [original models](../README.md#run-the-models) still run independently. This check uses a finite sequence of observations, following the approach of [Cirstea et al.](https://arxiv.org/abs/2404.16075).

## Event format, version 1

The [Rust recorder](../../../tests/support/coordination_trace.rs) emits one JSON object per fixture with integer `version`, scenario `case` and ordered array `events`. [SCRIPTS and SCHEMA](../replay.py) are the executable specification of the input format. An event from the late reply reads as follows.

```json
{
  "id": "late/4", "seq": 4, "cause": "late/3", "object": "watch",
  "command": 1, "revision": 2, "action": "Finish", "outcome": "rejected",
  "state": {
    "sequence": 0, "paused": false, "retired": false, "checkpoint": false,
    "reports": 0, "failures": 0, "claim": 3, "claim_seq": 0
  }
}
```

- `id` is stable within a fixture, formed from the case and zero-based local `seq`. A run label separates baseline and mutant namespaces. `cause` links the immediately preceding barrier, or is null at initialization. `command` correlates a request with its result even if other operations intervene. Zero denotes initialization.
- `object` selects one synthetic resource. `revision` is the source revision after the step. The previous event provides its prior value. `action` selects an input edge, while `outcome` distinguishes success, rejection, recovery, replay and observation. A rejected reply can leave the same persistent state as the preceding step.
- `state` contains only allowlisted booleans, bounded counters and enums. Unknown keys, malformed links, wrong command slots, unsupported bounds, absent rows and unscheduled actions make a capture inconclusive. The report contains no raw database, process output, account, issue, message or credential data.

Each fixture isolates one writer in a temporary SQLite store. The test awaits each transaction and samples the committed rows before the next writer can run. It samples a claim inside the scripted adapter or parent callback, before returning the reply. The watcher test first aborts a transaction that wrote both a control and a report, then compares the full observed snapshot before and after rollback. The campaign fixture groups three assignments into one transaction. Only the resulting roster appears.

This ordering depends on the barriers. An arbitrary production read after a commit could race another writer. Before recording concurrent production runs, the event types and pure projections belong in fridica-core, the atomic append in fridica-store-sqlite and the external boundaries in fridica-agent. A missing callback or interrupted fixture cannot produce a passing partial capture.

## Mapping from fixtures to models

| Case | Observation and abstraction |
| --- | --- |
| [late](../../../tests/watch.rs) | [WatchTrace](WatchTrace.tla) calls WatchWake Start, Toggle twice and Finish(TRUE) on a complete Done-only board. Revision is the cursor generation. The outstanding generation and sequence remain (0, 1) through both toggles, even as the durable cursor reaches (2, 0). Idle is 3. A committed report sets the model's due flag, regardless of the number of human asks. |
| [overlap](../../../tests/support/watch_trace.rs) | A second real poll claims (2, 1) and is canceled at adapter entry. Reclaim advances the durable sequence while stuttering on WatchWake variables. Only the original reply can return. Two simultaneous returning polls would require a set of in-flight claims. |
| [incomplete](WatchTrace.tla) | The first Done-only page is truncated. Finish(FALSE) records failure and a last-poll timestamp, without a report. The complete retry sees an open row. The model holds board truth constant. Changes to that truth or cross-page inconsistency need additional actions. |
| [wake](../../../tests/parent_compatibility.rs) | [WakeTrace](WakeTrace.tla) starts with a timer at a reachable open-obligation cut. Sweep enqueues it, Park checks that Claim is disabled while paused, then Resume and a SQLite reopen precede claim and settlement. The thread revision counts toggles and final disposition. Inbox absent, pending, processing and done map to none, queued, claimed and spent. |
| [ruling](RulingTrace.tla) | Campaign.Revise lacks disappearance and confirmed closure. This small lifecycle extension checks one proposal and one old agreement across two open generations. A missing row preserves the agreement. Explicit closure followed by reopening requires one new review. The repeat must keep the same ask count. Reassignment or edited proposals need separate state. |
| [campaign](CampaignTrace.tla) | The [pilot](../../../tests/support/pilot_traces.rs) establishes the charter at revision one, commits a three-seat roster, accepts and reviews each seat, records CUDA evidence and agreement, then decides. The projection compares current counts, readiness and decision at one head. It cannot detect a permutation of otherwise equivalent seats. |
| [dispatch](DispatchTrace.tla) | The gateway reserves a send, gets an unknown outcome, reopens SQLite, then confirms the postcondition by readback. The revision counts journal changes. The adapter counts sends. Remote application remains hidden, so TLC can retain both possibilities until readback. A matching postcondition alone does not identify the writer. |
| [handover](HandoverTrace.tla) | One writer receives a delayed old assignment after rotation and a duplicate fresh assignment. The revision counts charter creation, rotation and accepted assignment. Disconnect and Reconnect mark controlled delay. Only the writer projection and response classes are observed. The test does not establish peer-outbox durability, partition tolerance or replicated convergence. |

## How to interpret a verdict

The [wrapper](Replay.tla.in) enumerates legal candidates before filtering by the current observation. A state can advance only if its full projected tuple matches. The next step must take the named action. There is no unrestricted stuttering. The [driver](../replay.py) checks the initial and final observations too, and requires the complete TLC dump and an exhausted search queue. Distinct hidden states can survive the same observation. The first position without a matching candidate yields the shortest failing prefix, the observed tuple and all permitted projections at that position. If the requested step is disabled, the permitted list is empty.

A **match** means at least one compatible finite execution under these assumptions. No universal refinement or liveness claim follows. A **mismatch** is evidence to inspect the model, projection and implementation together. A timeout, missing event, malformed dump or tool failure is **inconclusive** and fails the required run. The deliberately truncated input must fail schema validation before Java starts.

## Mutation comparison

[validate.py](../validate.py) changes one Rust expression in a temporary copy. Both variants preserve the active-target checks. The protected TLA+ actions remain unchanged. Mismatches count only at Finish with an identical preceding history, one newly committed report and an incorrectly retired watch.

The checkout and temporary trees share a Cargo dependency cache. Each build sets `FRIDICA_BUILD_ID` from the watch source digest, a compilation input tracked by [build.rs](../../../build.rs). This prevents a second run from reusing the last mutant when the original source files have older timestamps. After the mutations, the driver recompiles the original and requires both watch schedules to match their initial captures exactly. The report records this check as `original_recaptured`. These repeated captures add no new schedules.

| Rust change | Original stale-poll assertion | Late reply | Overlap |
| --- | --- | --- | --- |
| Skip the exact claim check | Detects | Detects | Detects |
| Keep the sequence check but omit generation | Misses | Misses | Detects |

The simple schedule resets the durable sequence to zero. That alone rejects the old sequence one. Reusing sequence one after resume exposes the generation-only defect. A direct assertion on the expanded schedule could also detect it. The [model-only checks](../README.md#run-the-models) never execute Rust and their negative controls measure different faults.

The report counts eight original traces and 55 observations, and lists mutation detections and misses per schedule. The expected truncated control contributes one inconclusive result. Replay time includes starting Java and excludes compilation, capture and standalone model checks.
