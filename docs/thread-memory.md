# Thread memory

Every parent turn and every forked worker starts from a bounded view of its
Slack thread. Before thread memory, that view was only the newest messages,
so a long campaign lost its root post: the request, lanes, owners and gates
the rest of the thread refers to. Owner rulings went the same way after 20
newer decisions.

Thread memory adds two pinned tiers above the rolling context (summary,
newest 20 decisions, history window). Both are placed first, within their
own caps, and the history window takes what remains.

| Tier | What | Written by | Kept |
| --- | --- | --- | --- |
| Charter | The root post and the starter's continuation posts | Nobody: derived from the stored messages each turn | With the thread's messages, archives included |
| Ledger | Keyed standing requests, owner rulings, commitments | The parent (`memory` in its decision) and the owner (`fridica memory`) | Until retired; every write is a revision |
| Rolling | Summary, newest 20 decisions, newest messages | The parent | Ages out |

## Charter

The charter is the root post plus the posts its author makes right after it.
A continuation is a post by the same sender, not an agent post, at most 5
minutes after the previous one, before anyone else posts. Up to 3 are kept.
Fridica computes `author` and `author_is_owner`. The parent never has to find
the root in a history it may not have, and the Jira writer rule ("only the
root author's instance writes Jira") has a fact to rely on.

The charter is capped at 12,000 characters: in the parent prompt at a third
of `parent.context_chars` (36,000 by default), and in a worker's fork at half
of `limits.worker_context_chars` (28,000 by default). That fits a long
campaign whole: the output-formats root and its two spec posts are about
11,000 characters. Continuations are cut before the root, and any cut is
marked. The charter's messages are left out
of the history window so they are not shown twice.

### Charter turn

The owner's own posts are observed, not acted on: the daemon speaks as the
owner, and only `!f` posts are instructions. A root post by the owner is the
exception. When it arrives, Fridica queues one `charter` inbox item for the
thread, due 120 seconds after the root so the owner's follow-up posts land
first. On that turn the parent acts only on explicit requests addressed to it
(for example "track this project in Jira") and records each in the ledger.
Agent-generated roots, other people's roots and roots seen only as history
during catch-up get no charter turn. If the thread has already had a parent
turn when the charter comes due (an instruction arrived first), the charter
item settles without a call: that turn already carried the charter.

## Ledger

Entries have a `key` (letters, digits and `._:-`), a `kind` (`request`,
`ruling`, `commitment`), `text` (600 characters), a `status` (`open`, `done`),
an optional `source_ts` and `refs`. The parent writes them with:

```json
"memory": {"upsert": [{"key": "nhz-20261213-1305-1", "kind": "ruling", "text": "…",
  "status": "open", "source_ts": "1797185123.8", "refs": ["CANOE-125"]}],
  "retire": []}
```

Open entries are pinned first, oldest first, then done entries, newest first,
within 4,000 characters. Retired entries leave the pinned memory but stay in
the table.

Owner commands:

```sh
fridica memory '#no-human-zone:1796795365.942009'
fridica memory '#no-human-zone:1796795365.942009' --set jira_tracking \
  --text 'Track the output-formats campaign in CANOE sprint 9' --done --ref CANOE-98
fridica memory '#no-human-zone:1796795365.942009' --retire jira_tracking
```

`fridica threads <id>` also shows `memory`.

## Dropped `!f`

A `!f` post that Slack marks as sent through an app (such as an assistant's
Slack connector), sent by a bot, or edited is not an instruction. Fridica
still reads it as an ordinary message, records a `slack_instruction_dropped`
health event, and posts one notice in the thread so the owner can resend it.

## Storage

fridica-store-sqlite schema v13 adds `thread_memory(session_id, kind, key,
revision, data_json, actor, retired, created)`. Rows move to the weekly
archive with their thread and come back when it is revived. Upgrading needs
`fridica migrate` on the stopped daemon.

The contract lives in fridica-core 0.7 (`memory`, `store::PinnedMemory`,
`parent::context::prepare_pinned`, `fork::ContextBundle::memory`).
