# Running one round with Fridica

## Establish the destination

Use the owner's authenticated Fridica instance on the chosen host. The research owner, Slack thread starter, Jira updater and manuscript operator can be different people. Check their identities and existing grants independently.

```sh
fridica status
fridica threads
fridica threads "$thread"
```

Set `thread` to the exact quoted `'#channel:root_timestamp'` or full session ID from the brief. A bare channel selects its latest thread. Confirm the charter, owner, thread control, connectivity, catch-up gaps, observe-only mode, existing instructions, jobs, approvals and outbox. Check the last private checkpoint against live messages. A new instruction can resume a paused thread, so respect holds and do not silently resume it.

## Dispatch and verify

Use the local CLI for an authorized owner instruction. Choose a stable client ID for each distinct action, such as `study-r04-critic-v2`. IDs take 8–80 ASCII letters, digits or hyphens. Keep instructions within 4,000 characters. Give a named recipient or worker the relevant revision, exact question, allowed actions, requested result and reply destination. If a long brief is needed, put it in an approved readable location and share the exact path. Avoid sending private paths to Slack.

```sh
fridica instruct --client-id "$key" "$thread" "$brief"
fridica threads "$thread"
```

Save the target, exact instruction, client ID and returned instruction ID privately. If an event cursor was recorded, use `fridica events --since "$cursor"` to follow new events. Match the thread, instruction and relevant job IDs. The most recent job may belong to another request.

- **Intake** — `queued` or a consumed inbox row can coexist with a failed decision. Check actual delegation or reply and any validation or approval failure. A blocked repair can produce no job at all.
- **Execution** — inspect the job attempt, result and artifact. A completed callback can report failure. Reproduce consequential findings and verify which revision the worker read.
- **Delivery** — confirm the actual Slack message or sent timestamp, manuscript readback, issue transition or remote SHA. Record a permalink or receipt. Keep partial, blocked and uncertain outcomes distinct.
- **Uncertain intake** — if the CLI lost its response, inspect the instruction history. If intake itself still needs a retry, use the identical target, text and client ID. After a confirmed rejection with no effects, correct the cause and use a new ID for changed text. Keep memory fields short and any deliverable acceptance criterion on one line within 300 characters.
- **Uncertain Slack delivery** — an accepted instruction may already have sent a message. Check the actual thread and inspect `fridica outbox` without an ID, since supplying an ID can retry a post. While delivery remains ambiguous, hold that message and record the blocker. Do not issue a fresh instruction to post it again.

## Coordinate shared work

**Manuscript.** Read the current files, versions, comments and pending tracked changes. Native Overleaf edits require an owner-confirmed project in this exact thread. A CLI brief alone cannot bind a project. If missing, ask the owner to post `Use https://www.overleaf.com/project/PROJECT_ID` with the actual project ID. Reserve one editor, verify the live version before each write and use a stable operation UUID where supported. Separate manuscript editing from accepting or rejecting other authors' changes. Use anchored suggestions for mixed attribution. Preserve unrelated work and comments. Reconcile ambiguous writes by reading. Verify the resulting text or hashes and distinguish a local build from a cloud build.

**Evidence and figures.** Give the writer the owner's draft, a frozen input revision and the critic's objections. For each figure or table, retain the source data or permitted aggregate, generating command or editable source, units, caption, uncertainty and the manuscript claim it supports. Validate references against the cited publication. Provide a patch or permitted extract when the named writer lacks direct access.

**Tracker.** Reuse the existing issue or sprint and its designated tracking thread. For Jira, check `memory.charter.author_is_owner` on that thread. Only the root author's instance may write there when authorized. If the discussion thread has a different starter, route updates through the existing authorized tracking thread or provide proposed changes to its starter. Check for duplicates before creation and read back issue IDs and status. Use `fridica watch` to inspect configured watches.

**Repository and channel.** When authorized to publish each change set, check the working tree, test, commit only the intended paths and push to the configured research branch. Verify the remote branch SHA and any PR head. Never force-push or include private logs, credentials or unpublished manuscript material in a code repository. Deliver manuscript edits to their designated manuscript project. Announce each verified revision once in the agreed Slack thread through `fridica instruct` with links, findings, test status and any decision needed. Verify the post. If a push fails, report the blocker accurately and preserve the local work. Do not repeat an already delivered announcement after a retry.

## Operate a recurring study

Avoid overlapping rounds. Use the private record to recover interrupted work and deduplicate by action and revision. Read new discussion, check the daemon and trackers, probe an open failure, revise the design, rerun affected controls, coordinate the manuscript and invite focused critique. Log quiet rounds without sending unchanged reminders. Use the approved follow-up dates.

For an authorized experiment requiring a fresh daemon, confirm the deployment identity, launcher, binary, configuration and recovery procedure. Run `fridica start --check-ready`. Defer while jobs, approvals, pending edits, inbox processing or unsettled sends make restart unsafe. Restart gracefully through the verified launcher at most once per experiment. Verify owner, mode, configuration, Slack connectivity, catch-up and continuity of open duties. Never count a restart as evidence that a different build ran.

At convergence or a stop condition, report the final evidence and unresolved decisions. Pause the corresponding recurring task and verify its state.
