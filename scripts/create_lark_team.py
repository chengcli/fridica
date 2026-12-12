#!/usr/bin/env python3
"""Create an offline, isolated Lark team configuration; never copy credentials."""
import argparse
import json
import os
from pathlib import Path
import re
import shlex
import shutil


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("name", "output", "workspace", "app-id", "bot-id", "admin-id", "chat-id", "agent-home"):
        parser.add_argument("--" + key, required=True)
    parser.add_argument("--backend", choices=("codex", "claude"), default="codex")
    parser.add_argument("--contract", type=Path, help="Department contract with a Role/Responsibility table")
    args = parser.parse_args()
    if not re.fullmatch(r"[a-z][a-z0-9_-]{0,23}", args.name):
        parser.error("name must be 1-24 lowercase letters, digits, underscores or hyphens")
    for value, prefix in ((args.app_id, "cli_"), (args.bot_id, "ou_"), (args.admin_id, "ou_"), (args.chat_id, "oc_")):
        if not re.fullmatch(prefix + r"[A-Za-z0-9_]{1,128}", value):
            parser.error("invalid Lark identity; use actual app-scoped IDs")
    if args.bot_id == args.admin_id:
        parser.error("the administrator must be a human distinct from the bot")
    output = Path(args.output).expanduser().resolve()
    workspace = Path(args.workspace).expanduser().resolve()
    agent_home = Path(args.agent_home).expanduser().resolve()
    if output.exists():
        parser.error("output already exists; refusing to overwrite a team")
    if not agent_home.is_dir():
        parser.error("agent-home must exist; sign in as the team's authorized AI user first")
    if output == workspace or output.is_relative_to(workspace) or agent_home == workspace or agent_home.is_relative_to(workspace):
        parser.error("configuration and AI login must be outside the writable workspace")
    template = args.contract or Path(__file__).resolve().parents[1] / "assets/lark-team-contract.md"
    contract = template.read_text()
    roles = re.findall(r"^\| ([^|]+?) \|", contract, re.MULTILINE)
    roles = [role for role in roles if role not in ("Role", "---")]
    if (not 1 <= len(roles) <= 64 or len(set(roles)) != len(roles)
            or any(role == "general" or not re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,31}", role) for role in roles)):
        parser.error("contract must describe 1-64 unique lowercase specialist roles; general is reserved")
    if any(not re.search(r"^## " + section + r"\s*\n\s*\S", contract, re.MULTILINE)
           for section in ("Participation", "Replies")):
        parser.error("contract requires nonempty Participation and Replies sections")
    q = lambda value: json.dumps(str(value), ensure_ascii=False)
    env_name = "FRIDICA_" + args.name.upper().replace("-", "_") + "_LARK_SECRET"
    secret = "lark/" + args.name + "/app-secret"
    login_var = "CODEX_HOME" if args.backend == "codex" else "CLAUDE_CONFIG_DIR"
    config = f'''# Generated offline. Credentials are supplied separately by the team owner.
[owner]
profile = {q(args.name + ': coordinator of a ' + str(len(roles) + 1) + '-role AI team; report verified results in the requester language.')}
contract = "contract.md"
worker_roles = {json.dumps(roles)}

[lark]
app_id = {q(args.app_id)}
bot_open_id = {q(args.bot_id)}
admin_open_id = {q(args.admin_id)}
chats = [{q(args.chat_id)}]
delegate_chats = [{q(args.chat_id)}]
history_enabled = true
general_messages = false
peers = []
app_secret = {q('keyring://' + secret)}
app_secret_env = {q(env_name)}

[parent]
backend = {q(args.backend)}

[limits]
max_workers_per_thread = {len(roles)}
max_delegations_per_turn = 3
max_jobs = 2
worker_idle = 300
# A team result always returns to the coordinator, which assigns an independent
# reviewer before replying; the runtime default would post a lone result directly.
report_fast_path = false

[machines.local]
transport = "local"
backends = [{q(args.backend)}]
max_workers = 4
max_jobs = 2
profiles = [{{ name = {q(args.name)}, backend = {q(args.backend)}, home = {q(agent_home)}, pool = {q(args.name)} }}]

[machines.local.workspaces]
project = {{ path = {q(workspace)}, subfolders = true }}

[github]
enabled = false

[state]
path = "state/state.sqlite3"
'''
    output.mkdir(parents=True, mode=0o700)
    workspace.mkdir(parents=True, exist_ok=True)
    (output / "state").mkdir(mode=0o700)
    (output / "config.toml").write_text(config)
    shutil.copyfile(template, output / "contract.md")
    # Parent and worker use the same explicit login. Remove ambient API keys so
    # an unrelated shell credential cannot silently override subscription login.
    launcher = f'''#!/bin/sh
set -eu
unset OPENAI_API_KEY ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN
export {login_var}={shlex.quote(str(agent_home))}
exec fridica "$@" --config {shlex.quote(str(output / 'config.toml'))}
'''
    (output / "fridica-team").write_text(launcher)
    os.chmod(output / "fridica-team", 0o700)
    os.chmod(output / "config.toml", 0o600)
    print(f"Created {output}: one coordinator + {len(roles)} specialist roles; up to 2 concurrent jobs.")
    print(f"Store the Lark credential: fridica secret set {secret}")
    print(f"Check: {shlex.quote(str(output / 'fridica-team'))} doctor")
    print(f"Check isolation: {shlex.quote(str(output / 'fridica-team'))} start --check-ready")
    print("No application was created, no credentials copied, and no service started.")
    print("Use a different authorized AI account per team to separate provider usage; pool names alone do not separate billing.")


if __name__ == "__main__":
    main()
