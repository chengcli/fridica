# Local AI member names (Lark and Slack)

A vendor list is a local AI member roster, not an API provider list. It maps
stable member IDs and existing role IDs to editable display names. One member
may cover several roles. Unmapped roles keep their role names. These names are
AI aliases, not claims that the named humans operate the workers.

The repository contains only the anonymous template
[`vendors.example.json`](../assets/vendors.example.json), the configuration tool,
and tests. Keep your personal copy and generated contract outside Git checkouts,
for example under `~/.config/fridica-lark/` or `~/.config/fridica-slack/`.
If your home directory is itself a Git repository, explicitly exclude the private
configuration directory in that repository's `.git/info/exclude` first. The tool
refuses unignored or tracked private roster, contract, backup and temporary paths.
Names will appear in AI instructions, local runtime records and relevant chat
replies; "local" means excluded from the public repository, not hidden from the
model provider or chat participants.

## Configure your roster

Requires Python 3.11+. Run from the repository root, using your actual daemon
configuration directory (the same commands work for Slack):

```sh
team_config_dir="$HOME/.config/fridica-lark"
cp -n assets/vendors.example.json "$team_config_dir/vendors.local.json"
chmod 600 "$team_config_dir/vendors.local.json"
```

Edit `name` in your private copy. Keep `id` stable. Assign roles using the actual
`[owner].worker_roles` in your config. The template uses the expanded team catalog;
stock Slack defaults only offer `implementer`, `reviewer`, and `tester`. Remove
unsupported roles from the roster or explicitly configure the intended catalog
before applying it. The tool does not add roles, permissions, accounts or quotas.
`coordinator` names the parent assistant and is not an executable worker role.

The config must have `[owner].contract` pointing to an existing local contract
outside Git or explicitly ignored as above. Use an absolute path or a path relative to the config file. Copy a
contract template there first if necessary; preserve its Participation and Replies
sections. A generated roster overrides display names in the owner profile or old
contract wording, but does not change the profile's other responsibilities.

Preview, then apply:

```sh
python3 scripts/configure_vendors.py \
  --config "$team_config_dir/config.toml" \
  --vendors "$team_config_dir/vendors.local.json"

python3 scripts/configure_vendors.py \
  --config "$team_config_dir/config.toml" \
  --vendors "$team_config_dir/vendors.local.json" --apply

fridica start --check-ready --timeout 30 --config "$team_config_dir/config.toml"
```

Apply creates a private backup and replaces only its marked contract block.
Repeated application is idempotent. After editing the JSON, apply it again;
the daemon reads the generated contract on the next parent turn or worker job.
No restart, application rename, chat message or deployment is performed by this tool.
To undo, restore the printed backup path to the contract path.

## What naming does

Both platforms use the shared parent/worker contract. The coordinator resolves a
name in an already received request to the appropriate existing role, includes
that name in the job brief, and identifies the role in progress reports. Actual
delegation still uses role IDs and runtime worker/job IDs. This is instruction-based
name resolution, not a new deterministic routing API, separate bot identity, login,
quota pool, persistent worker process or personal memory store. Existing platform
mention rules still apply: mention the actual bot/account to reach the coordinator.

The CLI tests cover rendering for both config types, renaming, idempotence and
invalid configuration refusal. Live named delegation requires a separate chat test.
