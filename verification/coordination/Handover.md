# Manager rotation across two Fridica installations

[Handover.tla](Handover.tla) · [TLC configuration](Handover.cfg) · [Run the checks](README.md#run-the-models) · [Stage 3 of the roadmap](../../docs/coordination-roadmap.md#stage-3--coordinate-multiple-installations)

## Scenario

One installation owns the campaign ledger and remains the only Jira writer. The other starts as campaign manager. Each submits a different candidate for the same seat based on its initial vacant revision. Both happen to use local command ID 1. The receipt key includes the originating installation.

1. The peer queues its request under manager grant 0. The writer may see it immediately, or the network may partition first.
2. During the partition, the manager role moves to the writer under grant 1. The writer queues a second proposal. Its local request can run while disconnected. The peer cannot commit assignments independently.
3. After reconnection, commands, duplicates, replies and snapshots can arrive in any order. A previously accepted assignment survives the grant change. A first delivery of an obsolete proposal must be rejected.

The writer commits the first receipt and assignment together in `Process`. It returns that receipt on replay, even when re-evaluating the proposal today would yield a different answer. `Acknowledge` records the reply at its origin before removing the pending request. `Publish` delivers a whole campaign snapshot. Its version advances on a grant change or an accepted assignment. The observer `high` records the greatest delivered version solely for checking regressions.

## Results and counterexamples

TLC 2.19 generated 917 states and found 157 distinct states with the [pinned checker](check.py). The five invariants and the temporal property passed. Each single change below produced its expected violation. The schedules use descriptive names for the chosen command or snapshot.

| Guard disabled | Invariant violated | What goes wrong |
| --- | --- | --- |
| `CheckGrant` | `AuthorizedAtCommit` | Disconnect, rotate, reconnect, then deliver the peer's request for the first time. The previous manager fills a vacant seat. |
| `CheckVacancy` | `SingleAssignment` | Accept the peer's request, disconnect, rotate, then process the writer's request. Two candidates receive the same seat. |
| `ReuseReceipt` | `StableReceipts` | Deliver the same command twice. The first reply says accepted and the second says occupied. |
| `RetainPending` | `RequestsRecoverable` | Restart the peer before its request arrives. There is no pending request and no receipt. |
| `CheckVersion` | `MonotoneProjection` | Assign the seat, publish the updated snapshot, then deliver the original snapshot. A filled seat appears vacant again. |

## Progress assumptions and limits

`Convergence` requires eventual, lasting agreement on the grant and winning assignment, one assigned candidate, no pending requests and matching origin and writer receipts for both commands. Weak fairness drives the scenario through partition, rotation and reliable reconnection. It also applies separately to each command's processing and acknowledgement and to delivery of the current snapshot. Old snapshots and duplicate requests have no delivery deadline. Terminal stuttering is allowed.

Either host may restart repeatedly before the final reliable period. This can lose replies in transit. The ledger, origin journals and published snapshots survive. A replay of an identical packet may leave the state unchanged. The model assumes authenticated, immutable requests, a trustworthy authority for grant rotation and atomic local transactions. It covers one campaign, two commands, one seat and one rotation. It makes no claim of progress during an indefinite partition.

The model checks the manager grant at assignment. Transferring the Jira writer, handling conflicting payloads under a reused ID, candidate acceptance and reconciling uncertain remote effects require additional checks. [Campaign](Campaign.tla) and [Dispatch](Dispatch.tla) cover separate parts of that work. Conformance of a concrete two-daemon implementation still requires replay of these schedules against persistent stores and the transport.
