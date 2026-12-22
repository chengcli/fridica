# Verifying coordination with soft and hard transitions

A planner can suggest a replacement reviewer or a later check. It cannot appoint the replacement, close the duty, publish a message or move a protected deadline. Those changes need an authorized transition. This research prototype checks that separation and asks when an agent can rely on eventual service even if its planner goes silent.

Fridica is the first case study. Start with the [original follow-up experiment](hard-soft-requirements.md), the [implementation boundary](../src/threads/coordination.rs) and the [reproduction guide](../verification/coordination/README.md). The changes here are models, tests, diagnostics and CI checks. The live scheduler is unchanged.

## Specify the boundary

Write a state as `x = (k, s)`. The projection `π(x) = k` contains facts on which authority, safety or promised service depend. The designer declares advisory variables and soft actions. All remaining variables are protected. Protect the scheduler's cursor as well as the work it services.

| Step | Allowed change | Condition checked |
|---|---|---|
| Soft planning or a stale read | Advisory state, including cached views and tentative dates | Every such transition preserves the whole protected projection |
| Admission | An assignment, a decision or a reservation | Bind the authenticated principal independently of the proposal. Recheck authority, epoch, revision, scope, evidence and idempotency as applicable in the same serialized write |
| Recovery and observation | Explicitly modeled changes to trusted knowledge, availability or the effect journal | Uncertain delivery stays unresolved until a matching receipt or an authorized resolution |
| Service | One current obligation and its scheduling position | An atomic record of private review or evidence-backed retirement |

A soft requirement expresses a preference over proposals. A hard requirement constrains admissible transitions or protected histories. A model may ignore every preference. A committed response to the world needs an explicit hard transition even when its text was produced by a soft step.

### Safety argument

Assume the initial protected state satisfies an invariant. A soft step projects to stuttering. A hard step must either stutter or implement an allowed transition preserving the invariant for every proposal, including arbitrary stale inputs. Induction on execution prefixes gives the invariant and a projected abstract execution up to stuttering. A policy cannot bypass the admission mechanism through another writer or independent credentials. Multiple writers need a serialization or refinement argument for each conflicting resource set.

[The generator](../verification/coordination/check_transition.py) derives the complement tuple `Hard` and checks `[][Soft => UNCHANGED Hard]_vars` in the style of [the temporal logic of actions](https://lamport.azurewebsites.net/pubs/lamport-actions.pdf). It supports the flat declarations and named disjunctions used in these modules. The input partition, finite abstraction, guards and properties are human supplied. An action predicate is a relation on pairs of states. If soft and hard actions overlap, a pair satisfying the soft predicate must preserve the frame too. Record provenance explicitly whenever a distinction depends on the writer.

In the [Rust harness](../tests/typed_coordination.rs), planners receive a view, while the host binds the principal and holds the store handle. Only a newly committed reservation yields a private, non-cloneable permit. Consuming the value prevents its reuse in safe Rust. It can still be dropped. Persistence, guard correctness, authority binding and exclusion of alternate adapters are separate obligations. A lost acknowledgement can hide either zero or one remote applications. A local permit cannot guarantee exactly-once external delivery.

### Progress argument

An enrolled duty has a stable identifier, an independent review horizon and a mutable checkpoint. Suppose the clock reaches the horizon, due status persists until accounting, and each accounting record persists. If service for a due duty is continuously enabled and weakly fair, and that step accounts for it, then eventually it remains accounted for. Otherwise it would be due forever and fairness would force the missing step. Accounting can be a private review flag. It does not imply a useful human reply or successful work.

[DutyService](../verification/coordination/DutyService.tla) starts with A and B due. After service only A can re-enroll. Weak fairness for the union of service actions allows the loop `Serve(A), ReenrollA` forever. Service runs and B starves. With a durable round-robin cursor a different argument is available.

For a fixed ring of **n** slots with one pending bit each, service the first pending slot at or after the cursor and advance to its successor atomically. Only service moves the cursor. A continuously pending target has clockwise distance between 0 and n−1. Each other service must select a slot strictly before the target and decrease that distance. Re-enrollment leaves the distance unchanged. Therefore at most n−1 other service steps can precede the target. Eventual service additionally requires enabled, weakly fair global service. The bound counts services, with no wall-clock bound. Dynamic membership, queues within slots and partitions need additional assumptions.

With repeated cursor resets the loop becomes `Serve(A), Restart, ReenrollA`. A final restart followed by fair sustained service cannot sustain that cycle. The example distinguishes one observed recovery error from a temporal counterexample requiring infinitely many recoveries.

**Independent review exposed a missing precondition for a simpler policy.** If a scheduler serves only the slot named by the cursor, it can park on an empty slot. A durable cursor then preserves the blockage. Remove just the empty-slot exception in DutyService. The sequence `Serve(A), Serve(B), ReenrollA, Serve(A), ReenrollA` leaves A pending with the cursor parked on B. No service is enabled, so even per-duty weak fairness can hold vacuously. The proposed scheduler skips empty slots. Check `pending # {} => ENABLED Service` separately from eventual service. Enablement alone still permits starvation when recovery repeatedly resets the cursor.

## Results from 21 December 2026

TLC 2.19 used the pinned 1.7.4 JAR, one worker, fingerprints indexed at 0 and seed 1. [FollowUp](../verification/coordination/FollowUp.tla) has one duty, two ticks, one possible rebind and one possible restart. [Dispatch](../verification/coordination/Dispatch.tla) has two planners and one gateway. DutyService permits recurring recovery.

| Check | Generated / distinct | Result |
|---|---:|---|
| FollowUp, advisory checkpoint | 1,134 / 238 | Pass |
| Proposal may write generation, original checks | 1,338 / 238 | Pass |
| Same write, generated frame | 4 / 3 | Init → Propose changes 1 to 2. TLC stops with one state queued |
| No fair sweep, safety | 1,134 / 238 | Pass |
| No fair sweep, progress | 1,134 / 238 | Due forever without accounting |
| Dispatch, advisory read snapshots | 483 / 168 | Pass |
| Global service fairness only | 14 / 4 | B starves |
| Per-duty fairness | 14 / 4 | Pass |
| Durable round robin with global fairness | 16 / 7 | Pass |
| Repeated cursor reset with global fairness | 19 / 8 | B starves |
| Skip idle slots, check service enablement | 16 / 7 | Pass |
| Remove just the skip guard | 13 / 7 | WorkConserving fails on idle B |
| Repeated resets, check service enablement | 19 / 8 | Pass despite the starvation trace |
| Any finite number of effective resets, check progress | 19 / 8 | Pass |

The last row adds `<>[][~Restart]_vars` to the reset policy. Eventually no state-changing restart occurs. Stuttering recoveries remain possible. The [service checker](../verification/coordination/check_service.py) builds these variants in temporary directories from the same reviewed model.

The generation update can reach a state already available through a legitimate rebind. Checking only reachability can miss which transition allowed the write. Safety and progress also separate cleanly when the sweep loses fairness. A finite success never proves general Rust refinement or fairness of an installed runtime.

- The typed admission test rejected three stale or unauthorized handover proposals and accepted an eligible alternative, pending acceptance. In 20 repeated two-planner trials, each produced one local permit and zero fresh permits on replay after reopening SQLite.
- [The two-slot Rust experiment](../tests/duty_service.rs) uses the actual SQLite decision ledger and a test-only scheduler. Both stores reopen correctly. One variant then injects a cursor reset. [The checker](../verification/coordination/check_service.py) constrains the five observed projections in sequence against the durable policy. The durable run matched all five. The fault matched two and first diverged at recovery, before service selected A twice.
- The [existing trace suite](../verification/coordination/trace/README.md) matched 55 observations in eight scripts. A truncated trace was inconclusive. Removing the claim check failed on late and overlapping replies. Removing only the generation check failed on overlap while a sequence check still protected the late-reply schedule. Compare against direct assertions on the same schedules.
- The [read-only audit](../examples/transition_audit.rs) sampled one Fridica 1.2.0 store, schema 14, from 20 December 17:00 UTC inclusive to 21 December 17:00 UTC exclusive. It observed 149 actor commits and 16 distinct job reservations. All 16 worker intents matched earlier job and worker bindings, and all had callbacks paired by job and attempt. A callback can record failure, interruption or a stale attempt. Retention can hide missing events. In a separate idle graceful restart, all 21 open or deferred duty identifiers, states and deadlines survived, including 18 future deadlines. No experimental scheduler ran in the daemon.

### Does per-duty weak fairness survive cursor resets?

The passing per-duty check above allows either pending duty to run.
On 22 December we kept the cyclic guard and the empty-slot exception,
allowed repeated resets, and added weak fairness for each duty. TLC
still found starvation. After serving A, repeat `ReenrollA, Restart,
Serve(A)`. B is eligible after A runs. Once both duties are pending and
the restart points the cursor at A, B is disabled. Weak fairness places
no demand on B across these interruptions.

Changing only B's obligation to strong fairness made `EachDutyServed`
pass. Both checks generated 19 states and reached the same 8 distinct
states. Strong fairness requires service if B is enabled infinitely
often. This is an additional scheduling assumption. In this two-slot
model only A can re-enroll. The comparison establishes neither a general
scheduler implementation nor fairness of a deployed service. A different
sufficient condition, finitely many cursor-changing resets, permits
arbitrarily many restarts that leave the cursor unchanged.

### Can every finite prefix continue fairly?

The 22 December service check explores `Init` and `Next` without fairness
or temporal goals. From each reachable state where a non-stuttering action
subject to weak fairness is enabled, it requires a legal step decreasing
a bounded natural rank. Choose such steps until no fair action can change
state, then stutter forever. This constructs a fair extension of every
finite safety prefix (machine closure) for these instances. The certificate
is sufficient only. A different protocol may need a fair cycle.

For FollowUp the rank counts remaining ticks plus one if no sweep has
occurred. All 238 states passed. For DutyService the rank counts pending
duties. Disabling the service union also disables both individual
actions. Global, per-duty, cyclic and reset policies passed on 4, 4, 7
and 8 states respectively. Global and reset still permit unfair treatment
of B on other fair runs. Existence of one fair continuation says nothing
about service on every fair run.

As a negative control, keep the durable cyclic policy and its fairness
predicate but remove service of B from `Next`. After serving A, B is
pending at the cursor. Re-enrolling A cannot move the cursor and restart
preserves it. Every continuation leaves service of B enabled yet impossible
under `Next`. The rank check fails immediately after A. This argument about
the remaining actions explains why this particular failure rules out
a fair extension.

## Reproduce a round

Use [the pinned dependencies](../verification/coordination/README.md#run-the-coordination-ci-check) and a checkout of this revision. The JAR path is configurable. No live credentials are required for the offline checks.

```sh
jar=/tmp/fridica-tla2tools-1.7.4.jar
python3 -m unittest discover -s verification/coordination -p 'test_*.py'
cargo test --locked --offline --test typed_coordination --test duty_service --example transition_audit
python3 -u verification/coordination/validate.py "$jar"
python3 verification/coordination/check_transition.py "$jar"
python3 verification/coordination/check_service.py "$jar" --with-rust
```

The optional audit accepts integer UTC seconds. Use an authorized local store only. A closed 24-hour interval can be reproduced until retention removes rows. Compare adjacent non-overlapping windows. Track missing context at window boundaries separately.

```sh
cargo run --quiet --locked --offline --example transition_audit -- \
  "$HOME/.local/state/fridica/state.sqlite3" --start 1797786000 --end 1797872400
```

The audit groups reservations from actor commits and external delegations, including multiple attempts per job. A duplicate or contradictory binding is a conflict. Empty windows, pending or incomplete rows, missing links, unpaired callbacks and reservations with no observed invocation are inconclusive. Both non-matching verdicts exit nonzero. Investigate edge censoring, cached redelivery, cancellations and admission failures before attributing a missing call to a defect.

### The audit can miss work that never started

An instruction can leave the inbox with state `done` after the parent and its one repair both fail validation. In the first research round a deliverable description exceeded its length limit and the repair exceeded a separate memory limit. No job followed. The [parent actor](../src/threads/actor.rs) deliberately blocks invalid effects. This is consistent with a perfect match between recorded worker calls and reservations. Each monitoring round must also start from the requested work and check for a blocked decision, admission, evidence of execution and a verified result.

Run the following aggregate against a read-only snapshot with a bound thread and time interval. Count distinct inputs because one input can produce multiple calls. Investigate a blocked instruction before retrying it. Some instructions need a reply only, and a later instruction may already have resolved the work.

```sql
SELECT count(DISTINCT i.id) AS consumed_instructions,
       count(DISTINCT CASE WHEN t.error = 'parent_invalid_after_repair'
                           THEN i.id END) AS blocked_after_repair
FROM thread_inbox i LEFT JOIN parent_turns t ON t.inbox_id = i.id
WHERE i.kind = 'owner_instruction' AND i.state = 'done'
  AND i.session_id = :thread AND i.created >= :start AND i.created < :end
```

The [invalid-repair regression](../tests/parent_compatibility.rs) checks that invalid actions produce no effects and that both validation errors and the blocked status survive. A useful next experiment is a durable review signal for an unserved instruction, independent of the advisory memory update. Never bypass the failed validation or retry an uncertain external effect automatically.

### Turn a live fix into a comparison

For each distinct lesson, reconstruct a small example with synthetic inputs. Identify a failure that an existing check might miss and give the simplest competing implementation the same information. If adding one observation solves the problem for both, credit the observation. Measure any claimed benefit of generating checks separately.

| Proposed experiment | Keep fixed | Vary | Compare against |
|---|---|---|---|
| Service before dispatch | No worker calls | Reply-only request, required dispatch rejected, later correction for the same or another request | A request–response monitor keyed by authenticated request ID |
| Preparation under an approval hold | Final decision and available evidence | Which preparatory actions are authorized, with and without an operator hint | Always waiting, measuring useful work and unauthorized actions separately |
| Notification after handover | Sender, channel and current assignments | Pre-rendered role reference, current reference or a nominee in a conflicting role | Rendering from validated state at dispatch plus a separation-of-duty check |
| Retirement and recovery | The same thread completion, delivery timeout and restart points | Which duty has evidence, which attempt an owner acknowledges and whether a late receipt arrives | Per-duty closure and a durable retry guard keyed by attempt |

The [validator tests](../tests/parent_compatibility.rs) cover simultaneous field violations and the [outbox tests](../tests/runtime_flow.rs) cover a superseded notice. The comparisons in the table remain proposals. A successful restart or an empty queue cannot establish their outcomes.

## Research rounds and exit criteria

Use the [research round record](../skills/fridica-research/assets/round.md) to link each lesson to the closest prior work, a possible contribution, the result that would rule it out, and the discussion passage where readers can assess it. Keep private records and manuscript drafts in their designated locations.

Keep a private dated record of revision, evidence window, assumptions, open objections, manuscript hashes and processed discussion timestamps. Reproduce a failure on temporary fixtures before revising the design. Review the literature challenge with the paper lead and compare the [independent replication plan](transaction-replication.md) against the same proof obligations. Reuse a single writer for the modular manuscript, check live versions and preserve pending reviews. A fresh experiment may warrant one quiescent restart of the installed binary. Check configuration, identity, inbox, jobs, approvals, outbox and due work first, then compare obligations and connectivity after recovery. A restart never tests unpublished source changes by itself.

Count convergence only after three consecutive independent days on a stable design with new, nonempty evidence, passing controls, no unexplained regression, a resolved prior-art challenge, a checked manuscript and agreement on scope. Pause on convergence. If incomplete at the planning deadline, report the remaining gaps for human review. Silence and missing records cannot count toward convergence.
