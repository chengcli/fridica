# Executable checks for the Fridica coordination RFC

Start with the [decision and evidence](../../docs/coordination-rfc.md) and [implementation roadmap](../../docs/coordination-roadmap.md). The bounded checks explore protocol rules. The [trace check](trace/README.md) asks whether each observed Rust execution has a path through the corresponding model.

## Run the coordination CI check

Use a Git checkout with Python 3.11+, Java 21 and stable Rust. Fetch dependencies and the pinned JAR once.

```sh
cargo fetch --locked
curl -fL https://github.com/tlaplus/tlaplus/releases/download/v1.7.4/tla2tools.jar -o /tmp/tla2tools.jar
```

Run this command from the repository root.

```sh
python3 -u verification/coordination/validate.py /tmp/tla2tools.jar
python3 verification/coordination/check_transition.py /tmp/tla2tools.jar
python3 verification/coordination/check_service.py /tmp/tla2tools.jar --with-rust
```

The [driver](validate.py) verifies the JAR, runs all five models and 16 negative controls, checks the four original Rust regressions, replays eight Rust/SQLite fixtures and tests two Rust mutations and a truncated capture. It uses scripted adapters, temporary databases and offline Cargo builds under `target/coordination/build`. TLC needs its local Java management socket. No daemon or service credentials are needed.

Inspect `target/coordination/report.json` or the **coordination-trace-report** CI artifact for model and implementation revisions, timing, mutation results and the shortest mismatching prefixes. A required run fails if evidence is missing or inconclusive. See the [event schema, projections and limits](trace/README.md) before adding schedules.

The [transition checker](check_transition.py) generates a frame condition for advisory actions in FollowUp and Dispatch. The [service checker](check_service.py) compares four scheduling policies in [DutyService](DutyService.tla), including a restart that resets the cursor. CI saves both JSON reports alongside the trace report. See [the method and experiments](../../docs/transition-method.md) for assumptions, Rust race tests and the optional read-only audit. CI never accesses a live database.

## Run the models

From a repository checkout with Java and Python 3, obtain [TLA+ tools 1.7.4](https://github.com/tlaplus/tlaplus/releases/tag/v1.7.4). The checker pins the release JAR by SHA-256, uses temporary directories and requires no live account. TLC needs permission to open its local Java management socket.

```sh
curl -fL https://github.com/tlaplus/tlaplus/releases/download/v1.7.4/tla2tools.jar -o /tmp/tla2tools.jar
python3 verification/coordination/check.py /tmp/tla2tools.jar
```

The [CI coordination job](../../.github/workflows/ci.yml) includes this [checker](check.py). All five baselines must pass. Each of 16 single-guard mutations must violate its **named invariant**. Parse errors, timeouts and unrelated counterexamples fail the job. These counterexamples show why the protocol needs the guard. The table records local results with Java 21, TLC 2.19 and one worker on 21 December 2026.

| Model | Generated | Distinct | Mutated guard → failed invariant |
| --- | ---: | ---: | --- |
| [WatchWake](WatchWake.tla) | 160 | 76 | CheckCoverage → SoundRetirement, Fence → FreshCommit, KeepWake → WakeRecoverable |
| [Campaign](Campaign.tla) | 13,228 | 3,137 | CheckManager → ManagerAtAssignment, CheckHead → CurrentReviews, CheckVote → CurrentRuling |
| [Dispatch](Dispatch.tla) | 483 | 168 | Revalidate → FreshReservation, BlindRetry → AtMostOneApplication |
| [Handover](Handover.tla) | 917 | 157 | CheckGrant → AuthorizedAtCommit, CheckVacancy → SingleAssignment, ReuseReceipt → StableReceipts, RetainPending → RequestsRecoverable, CheckVersion → MonotoneProjection |
| [FollowUp](FollowUp.tla) | 1,134 | 238 | RequireEvidence → NoSilentLoss, CheckGeneration → CurrentEvidence, KeepHorizon → ReviewOnFirstSweep |

Selected counterexamples omit initialization.

- **Obsolete read** — Start → Toggle → Toggle → Finish. An unchanged URL hides the intervening pause.
- **Lost wake** — Start → Finish → Toggle → Sweep → Claim → Settle → Toggle. The due key is spent. The Rust regression adds an actual SQLite reopen.
- **Authority transfer** — Offer → Handover → Assign. A delayed roster crosses a manager change.
- **Stale review** — Offer → Assign → Agree → Accept → RunCUDA → Push → Accept → Accept → Review → Review → Review → Decide. Three current reviews coexist with obsolete CUDA evidence.
- **Stale ruling** — Offer → Assign → Agree → Revise → Accept → RunCUDA → Accept → Accept → Review → Review → Review → Decide.
- **Blind replay** — Observe → Reserve → Remote → Resolve → Reserve → Remote. The first write took effect and its acknowledgement was lost.
- **Stale authority** — Disconnect → Rotate → Reconnect → Process. A delayed request from the previous manager fills a vacant seat.

### Interpretation

- **WatchWake** has one campaign, one immutable board truth, a single poll in flight, at most one pause/resume cycle, one due obligation and at most one restart. Partial means an apparently terminal prefix. The protected model retries a partial read. Weak fairness applies to starting a poll and to sweep, claim and settlement. Strong fairness of a complete return excludes perpetual incomplete service. Eventual handling requires an eventually unpaused campaign. A handled token represents a durable disposition. No human reply or network delivery is assumed.
- **Campaign** checks a single illustrative rule with three distinct eligible reviewers and one CUDA seat. It permits one manager handover, one push and one proposal-generation change. It assumes trusted role inputs. It checks the instant of decision, and makes no progress claim about people. The independent design ruling survives a push. Revision-specific design rulings would also require head binding. This example does not prescribe three reviewers for every project.
- **Dispatch** has two planners competing for one logical operation, one single-writer journal, one revision advance, at most one crash and two attempts in the unsafe variant. One send applies at most once inside the adapter. A timeout may or may not have applied the operation. `applied` is a model oracle, never an implementation API. Confirmation requires positive evidence. Operator review is a permitted terminal outcome. Weak fairness of read, reservation, remote resolution and reconciliation is assumed. No server-side fencing, cross-host consensus, arbitrary network duplication or operator retries are proved.
- **[Handover](Handover.md)** checks a manager rotation during a partition between two installations. The Jira writer stays fixed. Commands can be duplicated and delivered out of order. Convergence assumes reliable reconnection and fair processing, acknowledgements and delivery of the current snapshot.
- **[FollowUp](../../docs/hard-soft-requirements.md)** models a proposal for a protected duty with a fixed two-tick review deadline. Proposals may keep changing the next check. One rebind and one atomic restart may occur. Weak fairness of the clock and scheduler suffices for eventual verified retirement or a durable private review. The first due sweep of an unresolved duty sets the flag. The model assumes trustworthy evidence and durable storage. It includes no external sends and has no Rust trace adapter.
- The models deliberately admit terminal stuttering and paused states, with generic deadlock checking off. The four temporal properties cover only the stated progress obligations. See the [TLC overview](https://docs.tlapl.us/using:tlc:start) for the scope of explicit-state checks. Model counts are diagnostic and do not add up to a verified distributed deployment.

## Reproduce the source findings

Run the current safety regressions from the repository root with the Rust toolchain and cached dependencies.

```sh
python3 verification/coordination/reproduce.py
```

The [wrapper](reproduce.py) selects four tests by exact name from the [watcher](../../tests/watch.rs) and [parent](../../tests/parent_compatibility.rs) suites. It fails if a test is missing, ignored or fails. These same tests run under the regular Rust CI job. They use a simulated clock, scripted parent, fake Jira board and temporary SQLite stores.

| Schedule | Required result |
| --- | --- |
| Pause → due → resume → reopen SQLite | Preserve one pending wake and deliver it once to the parent. |
| Poll → pause and resume or rebind → delayed result | Reject both success and failure for the old generation. Allow an immediate fresh poll. |
| Good page → malformed, capped or uncertain page → repaired page | Retain the last good checkpoint and pending work across backoff, then discover the open issue. |
| Prior PI agreement → disappearance → confirmed closure → unchanged reopen | Require evidence of closure. On reopen request one review and invalidate the old agreement. |

### Historical v1.1.5 comparison

The [original witnesses](witnesses.rs) preserve the old fixture API. **A passing historical witness means the defect occurred.** All four reproduced on the [v1.1.5 source tree](https://github.com/chengcli/fridica/commit/1929f58d6b8c74e1439e2978f2109a0883259166). To replay that version separately, use a checkout containing this commit and its cached dependencies. The commands leave the current source untouched.

```sh
old="$(mktemp -d)"
git archive 1929f58d6b8c74e1439e2978f2109a0883259166 | tar -x -C "$old"
cp verification/coordination/witnesses.rs "$old/tests/watch_witness_v115.rs"
(cd "$old" && cargo test --offline --locked --test watch_witness_v115 -- witness_)
```

## Inspect an authorized database

The [follow-up pilot](../../docs/hard-soft-requirements.md#reproduce-the-pilot) uses a [read-only script](follow_up.py) for retained schema 14 actor commits. Its [tests](test_follow_up.py) build synthetic databases. CI reads no operational data.

[Evidence queries](evidence.sql) use read-only aggregate projections over the main schema-v13 store. Run them locally against authorized data. Avoid raw event dumps. They assume SQLite 3.38 or later. The default path below is an example. No database or personal operational logs are shipped.

```sh
sqlite3 -readonly "$HOME/.local/state/fridica/state.sqlite3" < verification/coordination/evidence.sql
```

The CLI is optional. The same queries ran via Python's SQLite binding in URI `mode=ro`. For comparisons across versions, record the executable, filter time range, schema, archive coverage and observation time separately. SQLite's live WAL may contain recent commits, so use a normal read-only connection and avoid immutable mode on a running instance.
