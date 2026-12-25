# Jira board watcher

The watcher checks tracked Jira sprints between Slack messages. It wakes
the parent when a dependency clears, work needs attention, or a decision
is pending. Only the parent can delegate an authorized Jira update.

The watcher runs without a model. Each default poll uses two searches per tracked sprint, one for the sprint
and one for open rulings in the configured project.

## What is watched

A watch is derived from thread state. Nothing creates or deletes one.

A thread is watched when all of these hold:

- it is active and you wrote its root post (only the starter's Fridica writes
  Jira for a thread, so only it watches);
- its context has a `Jira sprint:` link, on the site in `[jira.story_points]`;
- the watch is not paused and the sprint still has open issues.

Binding a sprint brings a watch up at the next tick (within a minute).
Closing or archiving the thread, pausing, or finishing the sprint takes it
down. The next poll and any retry delay survive a daemon restart. Only
threads in the configured Slack workspace and channels qualify.

## One poll

1. **Read the sprint**: `sprint = <id>`, with status, assignee, type, update
   time, estimates, due dates, parent keys, issue links and labels.
2. **Take the rate**: hours of wall clock per story point. It is the
   configured `hours_per_point` (2 by default). With `learn = true` it is
   instead learned once a day for each project: the median over issues
   finished in the last `calibration_days` of (resolved − started) / points,
   where started is the Start date, else the creation time. With fewer than
   `min_samples` finished issues the configured value is used. A learned
   rate is kept between 0.25 and 48 hours a point.
3. **Judge** each issue whose status category is In Progress. Epics have separate
   progress checks below.
   - allowance = priority weight × max(`min_hours`, `factor` × points × rate). An issue with no
     estimate counts as `default_points`.
   - idle = now − Jira's `updated` time. A comment, transition or edit all
     count as activity.
   - A stall begins when idle time exceeds the allowance and the board
     shows no [known wait](#known-waits-and-shared-sprints). An open,
     deferred, declined or awaiting-delivery ask suppresses another report
     for that revision. A later Jira update starts a new stretch.
4. **Tell the parent**: one ask in the thread per poll that found something,
   due at once, with `source.kind = "jira_watch"` and, for each issue, its
   key, link, status, priority, weight, assignee, points, idle hours and allowance. It shows in
   `fridica obligations` like any other ask.
5. **Withdraw** each untouched report when none of its issues still needs
   an inactivity check. A deferred report keeps the parent's scheduled wake.
6. **End** after reporting that all observed issues are Done. The parent
   verifies the goal and Jira sprint state separately.

For sprint membership and open rulings, the provider must report complete
pagination with distinct issues and usable rows. A clipped page, missing
required timestamp, or contradiction between searches preserves the last
good checkpoint. The watcher discards results from before a control change,
including errors. Calibration uses a bounded sample independently.

A Jira error opens nothing. The watch backs off (the interval doubles, up to
6 hours) and one `jira_watch_failed` health note is written for the streak.

## Known waits and shared sprints

The watcher skips inactivity alerts for work marked Blocked, On Hold or
In Review, work with a future Start date, and work with a visible open
prerequisite. It checks both directions of Jira Blocks links. A missing
prerequisite alone cannot establish a wait. The ruling workflow handles
issues found by the open rulings search. Progress checks still run.

The `waiting` field shows the issue keys and reasons. Once a wait clears,
the watcher checks the original Jira update time again. Time spent waiting
can therefore count toward the first alert. A wait described only in Slack
or GitHub still needs the parent's judgment.

When several threads on one daemon track the same sprint, the first poll
to save an inactivity alert covers that issue, Jira update time and idle
interval for all of them. Each thread still polls independently. An answered
report can repeat after another interval. Open, deferred, declined and
awaiting-delivery reports cover the whole revision. A new Jira update
starts a fresh stretch. The watcher never copies an ask into another thread.

Pausing board reads leaves the thread's existing follow-ups in effect.
Pausing or closing the thread itself lets another active thread take over.
Progress and ruling requests remain specific to each thread.

## Progress checks

The same sprint search supplies the `progress` list in `fridica watch THREAD
--check`. Each poll groups new findings into one `jira_progress` request.
Unchanged conditions stay quiet across restarts. A cleared condition can
trigger again if it returns.

| Signal | What the watcher observed |
| --- | --- |
| `unassigned_work` | An In Progress task has no visible assignee. |
| `no_active_child` | An open Epic has no visible child doing implementation work. |
| `children_done` | An open Epic has at least one visible child and all are Done. |
| `unblocked` | An open issue has at least one Jira Blocks prerequisite and all observed blockers are present and Done. |
| `due_soon` | A To Do issue is overdue or within 48 hours of its due date, measured from midnight UTC. |
| `no_active_tasks` | The sprint has open work beyond rulings but no active implementation. |
| `sprint_done` | Every issue in a nonempty sprint is Done. |

Implementation means a non-Epic in the In Progress category, excluding
ruling tasks and statuses named In Review, Blocked or On Hold. The watcher
reads both directions of standard Jira `blocks` / `is blocked by` links.
It cannot see all cross-sprint children or work happening outside Jira.
The parent checks actual scope, active work, holds and acceptance criteria
before proposing a follow-up or changing status. The watcher never closes
an issue or sprint itself.

## PI decisions

Ruling checks run automatically with the board watcher. Assign each ruling
to its PI in Jira. No additional account settings are needed. An unassigned
issue wakes the parent to record and verify the designated PI. If the
campaign has no clear decision maker, the ruling stays pending.

The watcher compares the full Jira display names of the current assignee
and comment author, ignoring case and extra whitespace. A different name
doesn't count. Conflicting account IDs, missing author names and ambiguous
votes require review. Existing `[jira.watch.rulings]` account IDs remain
optional additional restrictions on the PI and suggestion author. Remove
the entire table to use per-issue assignees alone.

The additional search selects open issues labeled `ruling` in the tracked
sprint and project, including To Do and In Review. Set that label on the
decision task and include the question, evidence, decision maker and approval
rule. The board's display filter name is immaterial. Run
`fridica watch THREAD --check` to preview the observations without opening
asks or posting comments.

1. On first seeing a pending task without a recommendation, the watcher opens
   a `jira_ruling` ask due immediately. The parent checks the evidence and
   delegates a comment beginning with a plain line such as
   `Suggested ruling [CANOE-147]`. Each revision needs a new comment.
2. The PI posts a new comment on that issue. A standalone `Agree` accepts
   the latest verified suggestion, even if Fridica posted it through the
   same account. The parent checks the proposal against the recorded job
   or ledger entry. An explicit ruling can also stand on its own.
   Questions prompt clarification. A new suggestion requires a fresh reply.
3. On the next successful poll, the parent gets the issue link and comment
   IDs. It verifies the source comments and authority before recording the
   decision in thread memory, updating Jira and reporting back to Slack.
   Incomplete histories require a full read. Edited or ambiguous decisions
   need review. Multi-person rules still require the other votes.
4. The watcher saves comment IDs and fingerprints alongside due asks in
   one transaction. Unchanged observations stay quiet across restarts.
   Inactivity reports and their automatic withdrawal are independent.
   The parent handles unresolved requests through scheduled follow-ups.

When the sprint shows a ruling as Done and a later poll finds it open again,
the watcher advances `open_generation` and wakes the parent once even if the
comments are unchanged. Disappearance alone leaves the checkpoint intact.
Reopening or changing the PI invalidates prior approval. The parent checks
the current assignment and requests a fresh decision. If `review_through`
is present, it identifies the last ineligible proposal comment ID. A
replacement suggestion must be a new comment with a later ID.

## What the parent does

On a campaign wake-up the parent checks for vacant seats. The campaign
manager normally assigns them. The manager’s agent or an authorized
delegate fills vacancies. Other parents propose candidates to the manager
once and track the response. The authorized Jira writer verifies confirmed
assignments. Preserve reviewer independence and existing ownership.

The parent gets an ordinary turn for the due ask. Its prompt says a stall
report is a reason to look, not proof: it checks the thread, worker results
and GitHub evidence it already has, then updates Jira through a worker, asks
the assignee or the owner in the thread, defers the ask, or declines it. It
never changes a Jira status on the report alone.

## State

The current `jira_watch` checkpoint lives in the thread context.

| Field | Meaning |
| --- | --- |
| `sprint` | The sprint this state belongs to |
| `cursor` | Binding generation and most recent claimed sequence |
| `next_due`, `failures` | Earliest poll time and consecutive failures |
| `last_poll`, `last_error` | When it last read the board, and the failure if it failed |
| `hours_per_point`, `samples` | The rate in use and how many finished issues it came from |
| `open`, `in_progress`, `stalled` | Board counts and the number of current stalls reported by this thread |
| `waiting` | In-progress issues with a status hold, future start, open blocker or separate ruling check |
| `alerted` | Each stalled issue’s update time, report count, last ask ID and any skipped intervals |
| `progress` | Current sprint conditions used to suppress duplicate follow-ups |
| `asks` | The reports it opened that may still be waiting |
| `paused`, `done` | Set by `--pause`, and when the sprint finished |

See [coordination rollout](coordination-implementation.md) for the optional decision journal and Slack board posts.

## Controls

| Task | Command |
| --- | --- |
| List watches | `fridica watch` |
| Show one | `fridica watch THREAD` |
| Pause or resume | `fridica watch THREAD --pause`, `--resume` |
| Read the board now, changing nothing | `fridica watch THREAD --check` |

`--check` runs in the CLI with your Jira credential, not in the daemon. It
prints the counts, the rate, known waits, candidate alerts and every watched issue
with its idle hours and allowance, nearest its allowance first. Use it to see
whether `factor` suits a board before relying on the watch. Only the daemon
checks other threads and outstanding obligations before opening an ask.

`--resume` also restarts a watch that ended. The control API route is
`POST /threads/<id>/watch` with `{"paused": true|false}`.

## Settings

```toml
[jira.watch]
enabled = true
shadow = false
board_threads = []
interval_minutes = 30
factor = 2.0           # regular hours = factor x points x hours per point
hours_per_point = 2.0
learn = false          # true: take hours per point from finished issues
min_hours = 12.0       # minimum before priority weighting
default_points = 3.0   # for an issue without an estimate
calibration_days = 30  # with learn: how far back finished issues count
min_samples = 5        # with learn: fewer than this, hours_per_point is used
```

The regular allowance defaults to max(12, 4 × points) hours. The watcher reads
Jira’s priority name on each poll and scales the entire allowance, including
the minimum. Missing and unrecognized priorities use the Medium weight (0.5).

| Jira priority | Weight | 3 points | 5 points | Parent reminder | Escalation |
| --- | ---: | ---: | ---: | ---: | ---: |
| Highest | 0.1 | 1 h 12 min | 2 h | 2 h 24 min | 4 h 48 min |
| High | 0.2 | 2 h 24 min | 4 h | 4 h 48 min | 9 h 36 min |
| Medium | 0.5 | 6 h | 10 h | 12 h | 24 h |
| Low | 0.8 | 9 h 36 min | 16 h | 19 h 12 min | 38 h 24 min |
| Lowest | 1.0 | 12 h | 20 h | 24 h | 48 h |

The watcher wakes the parent on the first poll after a threshold passes.
Priority does not change the board polling interval. The last two columns
describe the default parent contract, measured from the initial unanswered
status request. The parent schedules those checkpoints separately and respects
holds, working hours and agreed dates. The watcher already applied the weight
to `allowance_hours`.

## Limits

- Progress means Jira activity. Work that shows only on GitHub looks idle,
  which is why the parent checks before it asks anyone.
- Fridica's own tracking comments reset an issue's idle clock.
- Idle time includes nights and weekends. A high-priority issue may wake
  the parent overnight.
- Story points in a Fridica project measure agent workload (one point is
  10,000 normalized tokens), not hours. `hours_per_point` is what turns them
  into a time allowance. A learned rate reflects how long issues stay open
  on the board, which can be much longer: 16 hours a point on one project.
