# Fridica

Fridica answers Slack threads as you and delegates work to Claude Code or Codex on your machines. One daemon represents one Slack account. Its local parent agent decides when to reply and what to delegate. Each thread keeps its own conversation, decisions and workers, so a follow-up can continue a job on the same machine.

## Set up tokens on macOS or Linux

Install Fridica in a Python 3.11+ virtual environment with `python -m pip install fridica`. As the OS user who will run the daemon, store the Slack tokens and any worker tokens you already have. The same commands use **Keychain on macOS** and **Secret Service on Linux**. On Linux, run them in a user D-Bus session with an unlocked keyring. Each command prompts for the token with input hidden.

| Credential | Store in the OS keyring | Environment variable |
| --- | --- | --- |
| Slack app | `fridica secret set slack/app-token` | `SLACK_APP_TOKEN` |
| Slack user | `fridica secret set slack/user-token` | `SLACK_USER_TOKEN` |
| GitHub daemon reader (optional) | `fridica secret set github/read-prs` | Uses existing `gh` credentials when no reader keyring entry is configured |
| GitHub worker MCP | `fridica secret set github/mcp-token` | `GH_TOKEN` or `GITHUB_TOKEN` |
| Jira | `fridica secret set jira/token` | `JIRA_API_TOKEN` |
| alphaXiv MCP | `fridica secret set alphaxiv/token` | `ALPHAXIV_TOKEN` |
| NASA ADS (SciX) MCP | `fridica secret set ads/token` | `ADS_TOKEN` |
| Overleaf Git mode | `fridica secret set overleaf/git-token` | `OVERLEAF_GIT_TOKEN` |

Native Overleaf comments and pending Track Changes use one account login:

```sh
fridica overleaf-auth login --expected-email alice@example.com
```

Enter passwords/MFA yourself in the isolated Chrome/Chromium window. Later,
`fridica overleaf-auth login` reuses the saved account and valid session from the
same OS credential store. A browser is needed only for first sign-in or confirmed
expiry during this owner command; `--browser` optionally selects its executable.
Login needs no project, channel, worker UUID or model client and does not reload
or start a listener.

Native tools are bundled Rust through fridica-agent and Interleaf. Install a
matching Fridica build on registered workers; no Node, npm, Python adapter,
worker browser or Git token is needed for native comments and Track Changes.
Fridica attaches native tools only to admitted eligible jobs, retaining workspace,
channel, task-project and tool-approval guards. Supply the editor URL in the
requesting Slack thread to bind a project for writes. Unbound tasks can discover
and read projects within their grant. Existing logins retain seven operations.
Owners can enable the full native tool set with `fridica overleaf-auth grant --all`.
`native_compile` uses Overleaf's cloud compiler. Only `native_compile_local`
requires TeX Live and `latexmk` on the worker. Separate
Git mode keeps its existing token-based workflow.

Existing account/project/channel/recipient restrictions remain effective. See
[installation](docs/overleaf-native-source-install.md) and
[native operations](src/overleaf/README.md). These instructions describe
this source version; they do not imply a published release or runtime switch.

Slack automatically checks the standard environment variables first and then their keyring entries. You can delete the four standard Slack token assignments from an existing `[slack]` table. Keep any overrides that point to custom names.

To use an environment variable in Bash or Zsh, export it before running `fridica init` and supply it to the daemon at startup. For example, this prompts for an ADS token without putting its value in shell history:

```sh
export ADS_TOKEN="$(python3 -c 'import getpass; print(getpass.getpass("ADS token: "))')"
```

## Initialize Fridica

```sh
fridica init
```

On first setup, `init` enables GitHub, Jira, alphaXiv, ADS and Overleaf Git tools that have a nonblank environment token or a matching keyring entry. Scholar and Zotero always require an explicit opt-in. An existing local `gh` login also enables GitHub MCP. Discovery runs on the daemon machine and leaves workspace permissions intact. For credentials available only on an SSH worker, enable the corresponding MCP in `config.toml`. After configuring your workspaces, run `fridica doctor` to validate credentials on eligible workers. For Overleaf Git access, `OVERLEAF_PROJECT_ID` lets doctor check the Git token against one project. It is not a default target for native tools; native comments use the separate account login. With a native account scope, doctor checks installed tools without a Git token or session forwarding; live account validation waits for an admitted task.

For an isolated command-line installation, use `pipx install fridica` in place of the pip command. The wheel includes the native CLI and its credential helper. To install the version in this checkout, run `python -m pip install .` from the repository root with Rust 1.91 or newer.

`fridica init` creates four files under `~/.config/fridica/`:

| File | What to do with it |
| --- | --- |
| `config.toml` | Set the Slack identity, channels, backends and workspaces. |
| `manifest.yaml` | Import it when creating your Slack app. |
| `contract.md` | Customize how Fridica participates, replies and delegates. |
| `secrets.yml` | Use this optional mapping if your deployment uses Summon. |

For an existing installation with legacy state, stop the daemon, back up its configuration and database, and preview the migration with `fridica migrate --dry-run` before running `fridica migrate`.

### Prepare the machines

- **Daemon:** Install and sign in to the parent backend on this machine. The default is Claude Code. To use Codex, set `backend = "codex"` under `[parent]`.
- **Workers:** Install and sign in to every backend listed for that machine. Fridica's helpers use `/usr/bin/python3`. On SSH machines, the account must be reachable without a prompt, and the backend commands must be on its noninteractive `PATH`. Install Fridica there too when using the bundled GitHub, Jira, alphaXiv, ADS, Zotero or Overleaf tools.

Backend installation guides: [Claude Code](https://code.claude.com/docs/en/setup) and [Codex CLI](https://developers.openai.com/codex/cli).

### Linux worker sandbox

Install `bubblewrap` on every Linux worker host, including Codex-only hosts. Install `socat` as well if the host runs Claude. Use `sudo apt install bubblewrap socat` on Debian or Ubuntu, or `sudo dnf install bubblewrap socat` on Fedora.

Run Fridica’s sandbox check on the worker host as the worker user. Success produces no output and exits with status 0.

```sh
bwrap --unshare-user --unshare-net --ro-bind / / --dev /dev --proc /proc --die-with-parent -- /bin/true
```

<details>
<summary>Ubuntu 24.04 and later: AppArmor blocks user namespaces</summary>

If the check fails with a UID map or loopback permission error, run these on the affected host:

```sh
command -v bwrap
sysctl kernel.apparmor_restrict_unprivileged_userns
```

If the path is `/usr/bin/bwrap` and the setting is `1`, check the AppArmor profile for that executable. If the profile is missing, create `/etc/apparmor.d/bwrap` with the following contents. Preserve any existing site-specific rules.

```text
abi <abi/4.0>,
include <tunables/global>

profile bwrap /usr/bin/bwrap flags=(unconfined) {
  userns,
  include if exists <local/bwrap>
}
```

Run `sudo systemctl reload apparmor` and repeat the sandbox check as the worker user. [AppArmor setup for bubblewrap](https://code.claude.com/docs/en/sandboxing#add-an-apparmor-profile-for-bubblewrap)

</details>

## Configure Slack

1. In [Slack app management](https://api.slack.com/apps), choose **Create New App → From an app manifest**, select your workspace and import the generated `manifest.yaml`. Use one app per owner. The current manifest enables Socket Mode and subscribes to messages in public channels.
2. Under **Basic Information → App-Level Tokens**, generate an `xapp-` token with `connections:write`. For private channels, also add the `groups:read` and `groups:history` **user token scopes** and the `message.groups` **user event** before installing the app.
3. Under **OAuth & Permissions**, install the app to your workspace as the person Fridica will represent. Reinstall an existing app after changing its scopes to grant the new permissions. Copy the `xoxp-` **User OAuth Token**. If Slack issued a replacement token, update the daemon’s stored token or environment variable and restart Fridica. That Slack account must belong to each channel you configure.
4. As the OS user who will run the daemon, run `fridica doctor` to see which tokens are available and whether Slack accepts them. You can run it before `fridica init`. The starter configuration automatically uses existing environment or keyring tokens. Store any missing or newly issued tokens, then select your channels:

   ```sh
   fridica secret set slack/app-token
   fridica secret set slack/user-token
   fridica configure --detect
   ```

Detection reads your Slack identity and joined channels. For unattended setup, repeat `--channel-name NAME` with `--detect`. By default, **any member of a configured channel can request work on your machines**. Set `[slack].delegate_channels` to the channel IDs where you want to allow delegation. Fridica supports public and private channels. [Shipped Slack manifest](assets/slack-manifest.yaml)

If your installed CLI lacks the `secret` command, set `SLACK_APP_TOKEN` and `SLACK_USER_TOKEN` in your environment before running `fridica configure --detect`.

The generated configuration uses macOS Keychain or Linux Secret Service. On Linux, the daemon needs a user D-Bus session with an unlocked keyring. When using environment variables, supply them to the daemon process as well. They take precedence over stored entries. To rotate a stored token, repeat its `secret set` command and restart the daemon.

`fridica secret set slack/app-token` stores the token as a generic password in macOS Keychain or as a secret in the default Linux Secret Service collection (such as GNOME Keyring). Both use the current OS username as the account, `fridica:fridica/slack/app-token` as the service, and the token as the password. The entry has no website. Running `secret set` on an older Fridica entry moves it to this format.

`fridica secret get slack/app-token` writes the token to stdout. Both this command and the `fridica-secret` provider check the corresponding environment variable first for Slack credentials (`SLACK_APP_TOKEN` or `SLACK_USER_TOKEN`). For a custom token, use `fridica secret get example/api-token --env EXAMPLE_API_TOKEN`. If the variable is unset, Fridica reads the stored password.

### Copy stored credentials to another machine

macOS and Linux can each send or receive credentials. Install a version of Fridica with `secret copy` on both machines. The destination must accept SSH connections. The sender checks the remote PATH, then common user, Python environment and system install locations, including `~/pyenv/bin/fridica`. For a custom location, pass an absolute path from the source machine, for example `fridica secret copy --remote-bin /opt/fridica/bin/fridica user@linux-host`. Each Linux account involved needs a user D-Bus session with an unlocked Secret Service keyring. When sending to a Mac, enable Remote Login and make sure the SSH account can write to its unlocked Keychain.

#### Set up the Linux keyring

If the Linux machine needs a Secret Service provider, run the command for its distribution on that machine.

| Distribution | Install command |
| --- | --- |
| Red Hat Enterprise Linux 9 or 10 | `sudo dnf install gnome-keyring` |
| Ubuntu | `sudo apt update && sudo apt install gnome-keyring dbus-user-session` |

If Fridica is on the remote PATH, you can run this optional check from the source machine using the same SSH account you will use for the transfer.

```sh
ssh user@linux-host 'fridica secret copy --help && fridica secret list'
```

The first command verifies that SSH can find a compatible Fridica build. The second lists stored names and can succeed with an empty list on a new machine. If it reports a D-Bus error, check that the SSH account has an active user D-Bus session. If it reports a locked keyring, unlock that account's default keyring. An SSH key login can leave it locked on a headless server.

#### Transfer credentials

To copy from Linux to a Mac, run this command on Linux.

```sh
fridica secret copy user@mac-host
```

To send to Linux, run the same command from either macOS or Linux with the Linux destination.

```sh
fridica secret copy user@linux-host
```

With just a destination, Fridica copies all credentials it discovers from standard token environment variables and the source keyring. For each name, a nonempty exported token takes precedence over its keyring value. For GitHub MCP, the order is `GH_TOKEN`, then `GITHUB_TOKEN`, then the keyring. Custom keyring entries are included. Bulk and wildcard copies skip retired Jira credentials. To transfer Jira access, select `jira/token`. If the source keyring is unavailable and exported tokens are present, Fridica reports the keyring issue and continues with the available tokens.

To select a subset, pass exact names or quoted patterns, for example `fridica secret copy user@linux-host 'slack/*' ads/token`. A star matches any sequence of characters in the name, including slashes. Every pattern must match at least one available name. Use `--from-env` to restrict the copy to exported tokens.

The command sends the selected values over SSH standard input. It replaces matching entries in the destination account's keyring and lists each copied credential name after the transfer succeeds. If a keyring write fails partway through, earlier writes may have succeeded. You can rerun the same command. When moving the daemon, run `fridica doctor` on the destination to check its credentials. If the destination only runs SSH workers, select just the worker credentials you need.

## Configure machines

Edit the existing tables in `config.toml`. Choose only the backends installed on each machine and point each workspace at an **existing directory**. The starter lists both Claude and Codex and uses `~/project` as a placeholder. For example, a local Codex installation with one checkout can use:

```toml
[parent]
backend = "codex"

[machines.local]
transport = "local"
backends = ["codex"]

[machines.local.workspaces]
project = { path = "~/repos/my-project", subfolders = false }
```

To add an SSH machine, give it a host alias and at least one workspace. Tags let the parent place a request such as “run this on a CUDA machine.”

```toml
[machines.gpu]
transport = "ssh"
host = "gpu-box"
backends = ["codex"]
tags = ["cuda"]
resources = { gpus = [0] }
max_jobs = 1

[machines.gpu.workspaces]
experiments = "/data/experiments"
```

The generated template documents machine limits, load-aware placement, GPU confinement and policy overrides. Use local or SSH transport for jobs. Slurm entries can be configured, but job execution is unimplemented. [Configuration template](src/config/template.toml)

### Workspaces and permissions

- Writable workspaces normally give each slot its own `worker1/`, `worker2/`, and so on. Set `subfolders = false` for a shared checkout. Jobs there can touch the same files. In managed slot directories, Fridica cleans old scratch files before reuse. Place `.fridica-keep` in a directory to preserve its subtree.
- The default worker mode is `write`. Set `[policy].mode` to `read-only`, `write` or `full` and override it per machine or workspace as needed. For Codex's ordinary sandbox, a nonempty `network` list enables general network access. GPU confinement uses the host network and bounds filesystem writes. Declared GPUs are assigned by job slot.
- `approvals = "auto"` uses the backend reviewer. Choose `on-request` for owner decisions on escalation, `untrusted` for more frequent prompts, or `never` to deny escalation. Pending requests appear in the dashboard and in `fridica approvals`.
- For scoped access to a public GitHub ref, configure `fetch_repos`, `network = []` and `approvals = "on-request"` on a writable workspace without GPU confinement. The worker receives a bare repository and the fetched commit SHA.
- A worker job cannot leave a process running: its sandbox ends everything it started when the job ends. To let Fridica start a long run for you, register the exact command on the daemon's own machine:

  ```toml
  [launches.nightly]
  argv = ["/opt/runs/start_queue.py"]    # absolute path, no shell
  sha256 = "<sha256sum of argv[0]>"
  description = "Nine nightly runs on the GPU, about 9 h"
  ```

  Ask Fridica to start it. The daemon, not a worker, runs that command **outside the sandbox as you**, detached, and reports its exit code or that it is still running. Jobs can only name a launch; they cannot define or change one. Each name starts at most once, even after a failure or a crash. The claim and the output are `launches/<name>.json` and `.log` beside the state database. To allow another start, check what the last one left running, then delete the `.json` file. The hash covers only `argv[0]`, so keep the program and what it loads where workers cannot write, or have it verify those files itself. The command survives a daemon restart, except under the generated systemd service: its `KillMode=control-group` ends the command with the daemon.
- To let workers run things for hours or days without registering each command, turn on detached runs:

  ```toml
  [detached]
  max_hours = 24    # 0, the default, turns them off
  ```

  A worker writes and tests a script in its folder. Fridica then starts it **in that worker's sandbox**, waits without using a model, posts the notes the script writes, and wakes the thread with the exit code and the end of the output. The run continues if Fridica restarts: the parent sends the same request again and it attaches to the run. The same script starts at most once unless it changes, and runs take turns. Stopping or interrupting the worker ends its run. This needs a Linux workspace on the daemon's own machine in `write` mode with GPU confinement. Anyone who can start worker jobs can start these runs, so set `[slack].delegate_channels` if that is too broad. Under the generated systemd service, `KillMode=control-group` ends the run with the daemon.
- To spend less on workers, give them their own model and a session size limit:

  ```toml
  [workers]
  model = "sonnet"           # "" (the default) uses parent.model
  compact_tokens = 200000    # 0 (the default) leaves the CLI's threshold
  ```

  A worker re-reads its whole session on every model call, so a thread that keeps one session for days pays for all of it on each turn. `compact_tokens` makes a Claude worker summarize its session once the context passes that size; on a model with a 1M-token window the CLI's own threshold is several times higher. `model` and `reasoning_effort` apply to workers on the parent's backend and leave the parent as it is.
- To use an existing Python virtual environment for worker commands and MCP servers, set `python_env = "~/pyenv"` in the machine table. Fridica activates it on the execution machine.
- To keep working when a CLI login hits its usage limit, list the machine's logins in order: `profiles = [{ name = "a", backend = "claude" }, { name = "b", backend = "claude", home = "/home/me/.claude-b" }]`. `home` is that login's `CLAUDE_CONFIG_DIR` or `CODEX_HOME` on the execution host; leave it out to use the CLI's own default or your wrapper's choice. Credentials stay there. A new, unclaimed job skips a login whose usage limit has not reset, and starts a fresh session on the next one. Limits are remembered across restarts, per profile or per shared `pool = "name"`. A retry of a started attempt waits for its own login. A new job may also move to another backend listed on the machine only when both the machine and the job's workspace set `switch_backend = true`, for example `tasks = { path = "/data/tasks", switch_backend = true }`; the machine setting alone allows no task to switch. Leave `profiles` out if a wrapper chooses logins itself. When every eligible login is exhausted, jobs stay queued, and Fridica records a `worker_profiles_exhausted` health event naming the pools and the earliest reset. Without `profiles`, nothing changes. Under GPU confinement, only profiles without `home` are used.

## Run

```sh
fridica doctor
fridica start
```

`doctor` checks configuration, credentials, backend sign-in, workspaces and sandbox prerequisites. `start` runs in the foreground, verifies Slack access and begins answering threads. Use Ctrl-C to stop it.

| To do this | Run |
| --- | --- |
| Check startup prerequisites without connecting to Slack | `fridica start --check-ready` |
| Record Slack intake without calling models, starting workers or posting replies | `fridica start --observe-only` |
| Print a Linux systemd user unit for the configured daemon | `fridica service-print` |

## In Slack

From your configured Slack owner account, send `!f <instruction>` in a configured channel to start a thread, or reply with it to instruct an existing thread. Daemons configured for other Slack accounts ignore your `!f` messages, including commands that @mention their owners. For example, send `!f Use the project workspace to inspect <Overleaf project URL> and identify the main TeX file.`

Other channel members can mention the owner and ask for work in a named workspace. For the example workspace above, ask “Run the tests in the project workspace and summarize the failures.” Reply in the same thread to refine the request. The parent can reuse a worker, delegate to several machines, or ask for clarification. Set `[slack].general_messages = false` to turn off unsolicited participation in general conversation.

The parent reads thread history, selected text attachments and worker summaries. It can pass Slack files to a worker as read-only inputs. Workers report results, progress and requested artifacts back through the daemon. The Slack app needs `files:read` to download attachments and `files:write` to upload reports and figures.

Customize the owner's voice and delegation rules in `contract.md` beside the configuration. Keep the required `## Participation` and `## Replies` headings. Use `## Delegation` for parent instructions and `## Worker reports` for instructions given to workers. [Default contract](assets/contract.md)

The default **Scheduled follow-ups** policy lives under `## Replies`. It guides the parent to review due commitments together, send one reminder after 24 hours without an answer and escalate once after 48 hours from the initial request. For Jira issues, scale both intervals by priority (Highest 0.1×, High 0.2×, Medium 0.5×, Low 0.8×, Lowest 1×). New tasks default to Medium. Missing or unrecognized Jira priorities use the Medium interval. Agreed dates, holds and working hours take priority. These are instructions for handling wake-ups. Timing depends on the deadlines the parent records and when the daemon runs.

The default **Follow-through** policy asks the parent to check what each result unblocks, verify the current state and continue authorized work while decisions are pending.

Under **Campaign management**, the parent chooses routine steps within an assignment the owner has delegated. For example, it can ask a contributor to prepare a provisional comparison while permission to publish remains open. For a reserved decision, it gives a recommendation, the evidence or assumptions behind it and the consequences of waiting. The parent continues independent work, records the next check and leaves approval with the authorized person. When a role changes, it checks assignments and open reminders against the latest confirmed roster.

Upgrading preserves your local contract. To adopt these policies, copy the **Follow-through**, **Campaign management** and **Scheduled follow-ups** blocks from the [default contract](assets/contract.md) into your existing `## Replies` section. Fridica reads edits on the next model call. Omit the optional `## Delegation` and `## Worker reports` sections to inherit their installed defaults.

### Coordinate a research sprint

[Fridica Research](https://github.com/chengcli/fridica-research) provides the
sprint CLI, schedules and skills for owners, writers and adversaries.
It uses Fridica to coordinate Slack discussions, Jira tracking and manuscript
reviews. Follow its installation guide to configure a project.

### Track a project in Jira

With Jira enabled, the parent includes dependency checks in tracking jobs. For example, when a Task closes, the worker checks whether the parent Epic meets its own acceptance criteria and whether the sprint goal is complete. The board watcher also checks dependencies during scheduled sprint polls. Specify in your local contract which transitions, carryovers and sprint closures Fridica may perform without asking again.

Use **one Jira API token** for Fridica's MCP tools, read-only checks and story point setup. Set `JIRA_API_TOKEN` in the daemon environment or run `fridica secret set jira/token`. A nonempty environment variable takes precedence over the keyring. When upgrading, rename your `ATLASSIAN_MCP_TOKEN` export to `JIRA_API_TOKEN`. An existing `jira/token` keyring entry works unchanged.

1. Enable Jira with `enabled = true` under `[jira]`. Allow `mcp.atlassian.com` on the intended workspaces and enable API token access for Atlassian Rovo MCP.
2. For a personal token, set `JIRA_EMAIL` to the token owner's email. For a service account key, leave it unset. Set `JIRA_CLOUD_ID` for the project listing in `fridica doctor`.
3. Upgrade Fridica on SSH workers too. To provision the same credential on a worker, run `fridica secret copy user@host jira/token`. The bridge can read the execution account's keyring.
4. Run `fridica jira-mcp --probe` and `fridica jira-mcp --read-only --probe` to verify project access.

Create the token at [Atlassian API tokens](https://id.atlassian.com/manage-profile/security/api-tokens) with **Create API token with scopes**, and choose the **Rovo MCP** app (`mcp-v2`). The `agent-interface` scopes appear only under that app, not under Jira. [This link](https://id.atlassian.com/manage-profile/security/api-tokens?autofillToken&expiryDays=max&appId=mcp-v2&selectedScopes=all) opens the form with that app, the longest expiry and every MCP scope selected; clear the scopes Fridica does not need. A plain **Create API token** token connects but is offered only a search tool, so `--probe` fails. Atlassian's [Rovo MCP API token guide](https://developer.atlassian.com/cloud/rovo-mcp/guides/configuring-authentication-via-api-token/) lists every scope and the organization setting that enables API token access.

Choose the scopes on that single token according to what Fridica needs to do.

| Operation | Scopes |
|---|---|
| [Jira MCP tracking](https://developer.atlassian.com/cloud/rovo-mcp/guides/configuring-authentication-via-api-token/) | `read:jira:agent-interface`, `search:jira:agent-interface`, `write:jira:agent-interface` |
| [Automatic field setup](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issue-fields/) | Additionally `read:jira-work` and `manage:jira-configuration`, with **Administer Jira** permission for creation |

If the field already exists and is editable, the worker can record measurements with MCP access alone. Renaming a token variable leaves its scopes unchanged. To add scopes, create a replacement token with the combined permissions.

Only the Slack thread starter's Fridica can request Jira writes on a writable workspace. Other participants, threads with an unknown starter and read-only workspaces get the read-only MCP catalog. Both catalogs use the same token. The restriction applies to bridge calls. Anyone with access to the raw token retains its full Jira permissions, so use trusted workers and grant only the scopes you need.

In a delegation-enabled Slack channel, ask Fridica to track work in a named Jira site and project, or give it an existing issue URL. Fridica tracks a campaign as one Jira sprint. Use an Epic for each large PR milestone and a standard Task under that Epic for each independently trackable finding, fix, or ruling. Include the Tasks in the campaign sprint. Link dependencies between milestones. It tracks a standalone task as an issue. The worker returns the confirmed sprint or issue link to the thread and reuses it for updates. Ask in that thread for current status or to link a prerequisite. Jira holds the assignments, links, evidence and workflow status. Updates follow requests and work results.

Fridica fills missing Jira Start dates using the PR opening date for a PR Epic and the first recorded report or request for a finding, fix, or ruling. It uses the owner’s timezone and verifies the saved date.

**Track estimated and actual story points.** Enabling Jira also enables
story points for authorized tracking in CANOE. You can omit the entire
table or override individual values. The defaults are

```toml
[jira.story_points]
site = "https://fridica.atlassian.net"
project = "CANOE"
estimate = "customfield_10016"
actual = "Actual Story Points"
```

On active startup with a writable Jira workspace, Fridica checks the
configured site for a numeric **Actual Story Points** field. If missing,
it tries to create a searchable numeric Jira Cloud custom field. On
team-managed projects like CANOE, it also checks Epic and Task field
associations and requests a project association when needed. Jira can
list the field for a project before the field is editable on an issue.
If this happens, go to **Space settings → Work types**, select **Epic**,
add the existing **Actual Story Points** field to its layout, and save.
Repeat for **Task**. For company-managed projects, add the field to the
appropriate shared screens. Observer mode and diagnostics leave Jira unchanged.

Field setup uses the same Jira token as the worker tools. If Jira denies
setup, Fridica continues tracking with the fields it can access. Restart
the daemon after changing the token to retry setup.

For another board, set its site and project and check the estimate field
ID. Set `actual` to a specific `customfield_<number>` ID to skip automatic
setup. If the field is inaccessible, ambiguous or incompatible, the worker
reports measured points in the issue evidence comment and can still set
the estimate.

Ask Fridica to track work before delegating it. Fridica estimates new Epics
and Tasks during tracking. Enabling Jira alone does not scan the backlog.
The parent uses scope and the median workload of successful first
attempts in the same worker role
among the latest 64 jobs (active jobs first). With no history it makes a
tentative scope estimate. The Jira worker preserves existing estimates and
records measured points separately through the existing MCP workflow. It
checks the saved fields and records supporting metrics in issue comments.
If a retry has incomplete evidence, check the comments before using the total.

For Claude and Codex, SQLite job results store `annotations.ai_workload`
when the provider reports usage. One point represents 10,000 weighted tokens.
Fresh input and cache creation count once, cached reads count one tenth,
and output counts twice. Round to the nearest positive Fibonacci value,
breaking ties upward. These are initial calibration choices. Elapsed time
includes approval waits and is reported separately. Missing telemetry leaves
usage unknown. Only measured worker turns, including format repairs, count.
Parent calls and independently running subagents are outside this measurement.

**Share measured work in Slack.** Fridica appends the measured points and
normalized token count to completion reports, including when Jira is disabled.
An estimate appears only when a role forecast was available before the job
started. It can differ from the Jira estimate. For example, a report might end
with `Estimated 5 SP · Actual 8 SP · 76420 normalized tokens`. Jobs without
usage data and Jira tracking receipts add no workload summary.

In a thread already linked to a configured Jira issue or sprint, the starter’s
Fridica can process a peer report without an @mention. Both instances need
this version. Fridica checks the Slack sender, thread and report metadata
against the visible summary. The parent matches the work to an existing issue
before delegating an authorized update. The Jira worker checks the sender,
job and attempt against prior evidence to avoid double counting. Plain text
alone cannot trigger this workflow. If a batch exceeds the message or metadata
budget, its measurements go in the details attachment for manual review.

**Show bot work on a Jira dashboard.** Add four editable fields to the project's task layout: **Executing bot** (short text), **Pull request** (short text), **Latest progress** (short text) and **Last reported** (time stamp/date-time picker). Map their actual site-specific IDs in the thread starter's config. Example:

```toml
[jira.bot_table]
site = "https://example.atlassian.net"
project = "OPS"
bot = "customfield_10101"
pull_request = "customfield_10102"
progress = "customfield_10103"
reported_at = "customfield_10104"
```

In Jira, save a filter such as `project = OPS AND statusCategory != Done AND cf[10101] IS NOT EMPTY ORDER BY cf[10101] ASC, cf[10104] DESC`, substituting your project and field IDs. Add a **Filter Results** gadget to the PI dashboard and select **Executing bot**, **Summary**, **Pull request**, **Latest progress** and **Last reported**, in that order. Give dashboard viewers access to the filter and project.

Each row represents one independently tracked assignment. The bot column contains the originating Fridica instance and executing worker ID; an instance without a verified name appears as “Fridica”. The pull request column holds the PR URL followed by its full live head SHA, such as `https://github.com/acme/science/pull/34 @ <40-character SHA>`. This value contains spaces, so use a short-text field, not a URL field. Without a verified live head, the column holds the URL alone. In a tracked Slack thread, ask Fridica to sync current bot work to Jira. This captures queued jobs, started jobs and their latest progress notes. Subsequent work results go through the same reporting path automatically. Interim Slack notes alone do not trigger Jira writes. The timestamp is the source event time. Older tasks acquire values on their next attributable report. A task shared by multiple workers needs separately tracked assignments to display a row for each.

**Watching the board.** A thread you started that tracks a sprint is watched automatically. By default, every 30 minutes Fridica searches for sprint issues and open rulings without a model call. When an issue in progress has had no Jira activity beyond the [priority-weighted allowance](docs/jira-watcher.md#settings), the parent gets a turn and decides whether to update Jira, ask the assignee, ask you, or wait. The same poll flags Epics without active children, completed prerequisites, approaching To Do deadlines and sprints with no active implementation. The parent verifies these findings before acting. Threads tracking the same sprint share inactivity alerts. The watcher skips [known waits](docs/jira-watcher.md#known-waits-and-shared-sprints) such as visible open blockers, future start dates and work in review. Only a complete board observation can retire the watch. `fridica watch` lists watches, `fridica watch THREAD --check` reads the board now without changing anything, and `--pause` and `--resume` turn one off and on. Tune it under `[jira.watch]`. [Jira board watcher](docs/jira-watcher.md)

**PI decisions.** Assign each open issue labeled `ruling` to its PI. [Ruling checks](docs/jira-watcher.md#pi-decisions) run automatically without extra account settings. The watcher compares each responder’s Jira display name with the current assignee’s. The PI can reply `Agree` to the latest suggestion, give an alternative ruling or ask a question. The parent verifies the reply and any other required approvals.

**Upgrading from the local tracker.** Regenerate service units that pass `--with-roles` and remove `state.project_review_interval_seconds` from your config. Open local assignments are not imported into Jira.

## GitHub links

When a thread links a GitHub issue or pull request, the daemon reads up to three links per call through `gh api`. The parent receives the title, state and selected status lines. Pull requests also include the head commit, checks and reviews. Replies may repeat private repository information, so give the reader access only to repositories those channels may see.

The daemon can use its existing GitHub CLI credentials. A new configuration automatically selects an existing `github/read-prs` keyring entry. To add a dedicated read-only credential after initialization, run `fridica secret set github/read-prs` and enable the token line in the existing table:

```toml
[github]
enabled = true
token = "keyring://github/read-prs"
cache_seconds = 60
```

Fridica supplies the resolved secret to its `gh` process as `GH_TOKEN`. No interactive login is required. When upgrading an existing configuration, remove `token_env` from the top-level `[github]` table. Move any dedicated reader token to the keyring. Set `enabled = false` to disable these lookups.

## Worker integrations

**GitHub.** The bundled GitHub MCP server runs on eligible local and SSH workspaces with GitHub network access when enabled. Read-only workspaces expose read tools. Writable workspaces can also publish reviews, comments and task-branch changes. Enabling these tools authorizes their use without a second Fridica approval. GitHub enforces the worker credential's repository permissions and branch protections. Scoped-fetch placements receive no GitHub MCP server.

Authenticate as the worker's execution user with `gh auth login --hostname github.com`, or provide a worker `GH_TOKEN`. The daemon's dedicated GitHub reader secret stays with the daemon. Set `[github.mcp].enabled = false` to disable worker GitHub tools.

**alphaXiv.** Set `[alphaxiv].enabled = true`, allow `api.alphaxiv.org` in the workspace network policy, and provide `ALPHAXIV_TOKEN` to the daemon. On an authenticated worker, `fridica alphaxiv-mcp --probe` checks tool discovery without running a search.

**NASA ADS (SciX).** Set `[scix].enabled = true`, allow `api.adsabs.harvard.edu` in the workspace network policy, and provide `ADS_TOKEN`. Workers can search papers, export citations and manage ADS libraries. Because the bundled server includes library edits, Fridica attaches it to writable placements. Run `fridica scix-mcp --probe` on the worker to verify ADS accepts the token.

**Overleaf Git mode.** Set `[overleaf].enabled = true` and provide `OVERLEAF_GIT_TOKEN`. Use `network = ["*"]` because the server accepts general Git remotes. The default `write` mode confines Overleaf, Git and TeX writes to the assigned worker directory. The execution machine needs bubblewrap with user namespaces on Linux or the system sandbox on macOS. Install Git on the worker, plus TeX Live for compilation and PDF review. For Slack manuscript work, supply the project link or 24-character ID in the requesting thread. Fridica carries that selection into later jobs in the same thread and checks the Git destination before pushing. Standalone tools can use `OVERLEAF_PROJECT_ID` as their default. Citation checks use `ADS_TOKEN`. With the token in the worker environment, `fridica overleaf-mcp --probe` checks tool discovery and reads the default project’s Git references when a project ID is set.

**Scholar and Zotero.** Enable either library in `config.toml`. Fridica attaches it to local and SSH workspaces with `network = ["*"]` and no scoped fetch. Each execution host supplies its own endpoint and library. Keep these integrations disabled on deployments where those workers or their channels should not see private records.

```toml
[scholar]
enabled = true
allow_suggestions = false
semantic = false

[zotero]
enabled = true
allow_imports = false
```

For Scholar, install the [agent tools](https://github.com/chengcli/fridica-scholar/blob/main/docs/agent.md) on each execution host and ensure `fridica-scholar-mcp` is on its noninteractive `PATH`.

```sh
python -m pip install 'fridica-scholar[agent]==0.8.0'
fridica-scholar-mcp --help
```

Set `SCHOLAR_URL` to the private HTTPS or HTTP loopback base address without `/v1`. Supply `SCHOLAR_AGENT_TOKEN` from the worker host’s secret store. Fridica never forwards Scholar variables over SSH. Keep curator, database and ingestion credentials off workers. Metadata access covers every library on the service. Set `semantic = true` only where workers may receive excerpts and supply a separate `SCHOLAR_CONTENT_TOKEN` with a reader grant for one library. Fridica passes `--semantic` alone, so article search uses exact and lexical matches and reports `encoder_unavailable`. For hybrid search, use a trusted launcher on the execution host to supply the [matching encoder options](https://github.com/chengcli/fridica-scholar/blob/main/docs/agent.md#opt-into-article-search).

For Zotero, install `zotero-mcp-server` on each execution host and make `zotero-mcp` available on its `PATH`. The bundled `fridica zotero-mcp` bridge runs `zotero-mcp serve` against the local library. A disconnected library offers no tools. A connected library exposes search, metadata and available full text.

`allow_suggestions` enables evidence-backed authorship proposals for curator review. `allow_imports` enables publication imports after a Crossref DOI check when Zotero permits writes. Fridica only exposes these write tools on `write` or `full` placements in threads started by the owner. Both servers use the host’s normal approval policy. These settings control the MCP tool list. Shell access to an agent token or writable local library can permit direct changes. Use an isolated service account or trusted launcher where that access must be prevented.

Running `fridica doctor` checks each enabled research server on its eligible local and SSH workspaces. It verifies Scholar with a read-only metadata search and checks for a connected Zotero library. Its ADS check verifies authentication with a zero-result query. Its Overleaf check warns when a project ID is missing and verifies remote read access when one is supplied.

**Worker credentials.** Sign in to Claude Code or Codex as your own OS user on each machine that runs it. An SSH worker uses that machine’s CLI credentials and billing settings. Fridica forwards variables requested by attached MCP tools except target-local Scholar settings. A forwarded value takes precedence over the target’s existing value. If a script used to pick up a key from the daemon just because its name ended in `_KEY` or `_TOKEN`, configure that service on the execution host. A custom SSH proxy that needs its own credentials should load its profile on the SSH client host.

To keep an enabled tool’s key on each host, name the variable in your config:

```toml
[credentials]
host_only_env = ["GH_TOKEN"]
```

With this setting, sign in to GitHub on each worker host with `gh auth login`. For an environment-only tool such as SciX, add `ADS_TOKEN` to the list and supply it in the target’s noninteractive tool environment. Only variable names belong in the shared config. Fridica does not enable paid API fallback when a CLI hits its quota.

## Dashboard and CLI

With the daemon running, open a second terminal and run `fridica dashboard`. Open the printed loopback URL on the same machine. The dashboard shows thread conversations, worker relationships and job history. You can send instructions, decide approvals and retry failed posts there.

![Dashboard showing a parent and three workers on two servers](docs/images/dashboard-demo.jpg)

| Task | Command |
| --- | --- |
| Check current activity | `fridica status`, `fridica threads`, `fridica workers`, `fridica machines` |
| Follow the event feed | `fridica events --follow` |
| List outstanding mentions | `fridica obligations` |
| Send a thread an instruction | `fridica instruct THREAD_ID "Run the tests again"` |
| Decide a pending approval | `fridica approvals ID once` (also `session` or `deny`) |
| Retry a failed parent decision | `fridica threads THREAD_ID retry` |
| Inspect failed or ambiguous posts | `fridica outbox` |
| Retire an obsolete progress notice after checking Slack | `fridica outbox --acknowledge ID --attempt N --reason "Final report delivered"` |
| See what the Jira watcher sees | `fridica watch`, `fridica watch THREAD_ID --check` |
| Search archived threads | `fridica archive search "test failures"` |

The CLI and dashboard reach the daemon over its owner-only Unix socket. Use `fridica --help` for all commands. Local integrations can follow the event feed or drive a thread through the control API. [Events](docs/events.md) · [External drivers](docs/external-driver.md)

### Use the daemon from an MCP client

Register the following stdio server in a trusted desktop client. Start the
Fridica daemon as the same OS user. Tool discovery works while the daemon
is offline.

```json
{
  "mcpServers": {
    "fridica": { "command": "fridica", "args": ["mcp"] }
  }
}
```

**Controls are enabled by default.** This gives the client access to owner
actions including Slack posts, approvals, delegation, and live configuration
changes. Keep the server out of worker profiles. For inspection only, set
`args` to `["mcp", "--read-only"]`. Use `--config PATH` or `--socket PATH`
to choose the daemon and `--capability-file PATH` when the socket requires
a capability. The daemon enforces the supplied capability on every call.

All tool names start with `fridica_`. Call `tools/list` for argument schemas.

| Area | Tool names after the prefix |
| --- | --- |
| Overview | `status`, `machines`, `config`, `activity`, `attention`, `events` |
| Work | `threads`, `thread`, `workers`, `jobs`, `approvals`, `obligations`, `outbox` |
| Content | `files`, `get_file`, `search_archive` |
| Thread controls | `pause_thread`, `resume_thread`, `retry_thread`, `close_thread`, `clean_thread`, `archive_thread`, `restore_thread`, `restore_archive`, `set_driver`, `set_notes` |
| Coordination | `instruct_thread`, `instruct_channel`, `delegate`, `stop_thread_worker`, `interrupt_worker`, `stop_worker`, `decide_approval` |
| Delivery and settings | `post_thread`, `post_channel`, `retry_outbox`, `close_obligation`, `backfill_obligations`, `update_parent`, `update_limits` |

List responses use an `items` array. Pass the `next` cursor from
`fridica_events` as `after` to poll another page. File reads return bytes
encoded as hex and a SHA-256 digest. Use a stable `client_id` for instructions
and posts. Check state after a lost response before retrying.

The GitHub, Jira, alphaXiv, SciX, Scholar, Zotero and Overleaf MCP servers remain separate.
Credential management, installation, migrations and daemon startup stay in the CLI.

## State and recovery

Fridica stores messages, thread state, jobs and outgoing posts in SQLite. It records incoming Slack events before acknowledging them and commits each thread turn's effects together. After a restart, catch-up recovers missed messages and interrupted jobs are reported to their threads. Set `[limits].auto_resume = true` to rerun interrupted jobs once.

If delivery to Slack is uncertain, the post becomes `ambiguous`. Check the Slack thread before using `fridica outbox ID` to retry.

If a job has ended and its progress notice is obsolete, the owner can acknowledge the exact attempt shown in `fridica outbox`. This records a reason, prevents retries and removes the notice from the action list. The original delivery stays `ambiguous` in thread history, marked `acknowledged`. The status field `acknowledged_progress` counts these separately from `problem_posts`. Replies, files, approvals and notices with blocked dependents remain actionable.

Finished, quiet threads move to weekly archives beside the database after `state.archive_after_days` (default 7). A new message in an archived thread restores its history.

A parent rate limit pauses model calls across the daemon’s threads until the provider’s reset time, or for ten minutes when the backend supplies none. Slack intake continues and pending work survives restart. A single call probes the quota when the deadline passes. Daemons with separate databases that share a backend login can set `state.parent_quota_dir` to the same private directory on a filesystem that supports file locking. Each backend has its own cooldown there. By default the cooldown is stored beside the state database.

## Development

All Fridica dependencies are [published crates](docs/coordination-implementation.md#branch-and-compatibility). The [coordination roadmap](docs/coordination-roadmap.md) covers the proposed campaign protocol, TLA+ checks and staged rollout.

The daemon is written in Rust. Its Python distribution packages the executables with Maturin. From a source checkout, run:

```sh
cargo test --locked --all-targets
cargo test --locked --doc
python -m pip install -r requirements-dev.txt
python -m pytest -q
node --test tests/dashboard*.cjs
```

Build a wheel with `maturin build --release --locked --out dist`. The wheel smoke test exercises the installed command-line tools. [Wheel smoke test](scripts/smoke_wheel.sh) · [CI workflow](.github/workflows/ci.yml)

## License

[MIT](LICENSE)

The [native Overleaf backend](src/overleaf/README.md) is bundled Rust
through fridica-agent and MIT-licensed Interleaf. It preserves pending suggestions,
strict versions, scoped authorization and durable no-replay receipts.
