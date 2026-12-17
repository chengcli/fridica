# Lark teams and Slack alignment

To create the OfferTrack and SalesMachine delivery organization (one coordinator,
two product teams, independent verification and operations support), run
`python3 scripts/company.py init --output ~/Fridica/company` from the checkout.
Open `方案说明.md` and `开始使用.md` in that directory; `company.json` holds the
hierarchy, project-specific roles and deployment fields. This generates an offline
setup bundle, not live Lark applications or a recursive execution scheduler.

## Platform choice

Slack and Lark share the parent, worker scheduler, local/SSH placements, durable
jobs, approvals, control socket and dashboard. Switching transports does not add
a hierarchical organization scheduler. Slack posts as the authorized human;
Lark posts as an application bot with a separate human administrator. Lark is a
good fit for explicitly named team assistants. Keep the current Lark deployment.

Lark already supports authenticated, allowlisted peer mentions and same-chat
native cross-thread references. Actual two-bot interoperability still requires
two configured applications and approved include-bot permissions. Encrypted
client links, message edits/deletes, reactions and interactive cards remain outside
the adapter's support. See [migration coverage](lark-parity.md).

## One coordinator and 19 specialists

`assets/lark-team-contract.md` defines a 20-role engineering team. The parent is
the coordinator; 19 specialist names are available for delegation. A role is a
worker responsibility, not a separate Lark account, always-running process or
provider subscription. The current runtime also retains its `general` fallback.

Configure `owner.worker_roles` as 1–64 distinct lowercase names (letters, digits,
hyphens, underscores; at most 32 characters each). `general` is reserved. Omitting
the list preserves `implementer`, `reviewer`, `tester`, including on Slack. Role
names are enforced by both parent and external-driver delegation validation;
responsibilities and review sequencing are instructions in the owner contract.
They do not create new permissions or a hard-enforced task dependency graph.

The template asks the coordinator to track task IDs, dependencies, evidence and
handoffs in thread summaries, to independently verify substantial work, and to
escalate after two failed repair cycles. Persistent thread/job records support
continuation; this is not a separate organization-wide task board or memory store.

## Generate another team offline

Use actual IDs from the receiving Lark app. Open IDs are app-scoped: do not blindly
copy human or peer open IDs from another app's configuration.

First have the account owner sign in to the selected CLI in a dedicated directory
outside the writable workspaces. For example:

```sh
CODEX_HOME="$HOME/.codex-team-a" codex login
# Or: CLAUDE_CONFIG_DIR="$HOME/.claude-team-a" claude
```

Then, from the source checkout:

```sh
python3 scripts/create_lark_team.py \
  --name team-a \
  --output "$HOME/.config/fridica-team-a" \
  --workspace "$HOME/Fridica/team-a" \
  --agent-home "$HOME/.codex-team-a" \
  --app-id cli_ACTUAL_APP \
  --bot-id ou_ACTUAL_BOT \
  --admin-id ou_ACTUAL_HUMAN \
  --chat-id oc_ACTUAL_CHAT
```

The generator refuses to overwrite a directory. It writes a config, contract and
`fridica-team` launcher; it neither creates an application nor starts a service.
Store the app secret using the command it prints. Run the generated launcher with
`doctor`, then `start --check-ready`, then `start`. For a service, use this launcher
with `start` as its program so the parent also uses the team's AI login.

Defaults are mention-driven intake, an explicit delegation chat allowlist, 19
worker records per thread, 4 live worker processes and 2 active jobs per instance.
Generated teams also set `report_fast_path = false`, so every worker result
returns to the coordinator to schedule independent review instead of being
posted directly. Keep it when editing the config.
Workspace subfolders keep worker slots apart. Do not point different teams at the
same writable checkout. Parent scheduling and validation also consume AI usage.

The launcher selects a dedicated login and clears ambient OpenAI/Anthropic API
credentials. Worker profiles select that same login. This is intended for CLI
account login; API-billed deployments need deliberately configured provider
credentials. Separate directories containing the same provider account still
share its quota. `pool` names only label scheduler quota tracking, not billing.
For mutually untrusted teams use separate OS users or hosts: configuration and
login separation alone is not a strong tenant security boundary.

## Connect team coordinators

Use one shared coordination group for management and cross-team native references;
give teams separate work groups where appropriate. Add each coordinator to its
allowed chats and configure reciprocal `lark.peers` with the app and bot IDs as
visible to each receiver. Grant and publish the include-bot scope from
[Lark setup](lark.md#bot-cooperation). Unknown bots remain denied.

Each instance permits up to 32 peer entries. A management coordinator with 10
team coordinators fits; a fully connected network of 220 platform bots does not.
Keep most specialist roles behind their coordinator. Each bot currently has one
human `admin_open_id`; peer status does not confer administrative authority.
Multi-human administration and organization-wide budget/concurrency enforcement
are not implemented. A per-instance 2-job limit across 11 instances can still
produce 22 simultaneous jobs; size hosts and provider accounts accordingly.

## Acceptance before expansion

1. `doctor` verifies credentials, backend login and the `im:chat:read` chat probe
   that history catch-up needs; `start --check-ready` checks
   startup/isolation. Neither sends a model request or proves task completion.
2. In Lark, explicitly request a small task requiring an artifact and an independent
   check. Verify worker roles, actual artifact, validation evidence and final reply.
3. With a second real bot, send one explicit cross-team handoff and verify receipt,
   task execution and result return. Check unknown peers cannot trigger work.
4. Restart an idle instance and verify persisted state and continued connection.
5. Confirm each team's actual provider account/usage dashboard before expanding.

Do not label mocked event fixtures as a live two-bot acceptance test. Additional
apps, grants and account-owner logins must be supplied before that test can run.
