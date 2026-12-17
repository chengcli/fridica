# Set up your Mac as a Fridica AI worker

This guide is for team members who provide a Mac to execute AI tasks for OfferTrack, SalesMachine, or shared testing. If you only submit tasks in Lark or Slack, you do not need this setup.

You do not need the Fridica repository, a Lark App Secret, or the administrator's AI login. Use your own authorized Codex account. The administrator installs and runs the coordinator separately.

There are four separate milestones:

1. Codex works locally under the execution account.
2. The administrator can SSH into that same account.
3. Codex works through a non-interactive SSH command.
4. Fridica completes a test assignment and returns the result.

Completing the setup script reaches milestone 1 only. It does not create a Lark bot or enable assignments.

## 1. Use your actual Mac

Open **Terminal on your Mac** using Spotlight. Do not run these commands inside a ChatGPT cloud terminal, browser sandbox, or temporary container.

Run:

```bash
uname -s
uname -m
id -un
printf '%s\n' "$HOME"
printf '%s\n' "$SHELL"
```

Expected: `Darwin`, `arm64` for Apple Silicon (or `x86_64` for an Intel Mac), your chosen macOS username, and a home directory beginning with `/Users/`.

If you see `Linux`, `/home/agent`, or a container hostname, stop. You are not setting up the Mac described by this guide. A permanent Linux worker needs a separate Linux procedure.

## 2. Choose one execution account and keep it consistent

A dedicated **standard macOS user** is recommended for a shared worker. Create it in System Settings → Users & Groups, then log into that user's desktop and open Terminal there. Install Codex and sign in under that user.

An existing personal account can be used if you and the administrator explicitly agree to its access scope. Ordinary SSH grants the privileges of that account. A working-directory setting, `chmod 700`, or an instruction to avoid personal files does **not** make SSH a filesystem sandbox. For stronger separation, use a dedicated account or a separately managed machine.

Your member ID is a team label. Your SSH username is the result of `id -un`. They may differ. All of these must belong to the same execution account:

- SSH access and the installed administrator public key.
- Codex installation and authentication.
- AI login directory and worker directory.

Switching macOS users later requires repeating the installation/login and SSH checks for the new user. Do not copy authentication files from another user's home.

## 3. Check prerequisites

Run in the chosen account's local Terminal:

```bash
command -v codex
command -v node
command -v npm
command -v python3
```

If Codex is missing, install it using the [official Codex CLI instructions](https://developers.openai.com/codex/cli). If Node.js/npm are already installed, the npm option is:

```bash
npm install -g @openai/codex
```

Do not use `sudo npm install` to work around a permissions error. Ask for help choosing a user-owned installation. A standalone Codex installation does not necessarily need Node.js; an npm installation does.

Fridica also uses Python on remote workers. Have Python 3.11 or newer available as `python3`, and verify it:

```bash
python3 --version
```

## 4. Prepare the directories and sign in

Copy the **entire block** below into the execution account's local Terminal. Use the code block's Copy button to avoid rich-text formatting. Do not add backslashes at the end of each line.

The script creates two private directories, runs the official login flow, and prints a handoff report. It does not enable SSH, change shell startup files, or send information anywhere.

```bash
bash <<'BASH'
set -euo pipefail
umask 077

if [[ "$(uname -s)" != Darwin || "$HOME" != /Users/* ]]; then
  echo 'STOP: Run this in Terminal on your actual Mac.'
  exit 1
fi

printf 'Execution username: %s\nHome directory: %s\n' "$(id -un)" "$HOME"
printf 'Is this the account you will allow SSH to use? Type yes: '
read -r answer </dev/tty
[[ "$answer" == yes ]] || exit 1

printf 'Enter your unique member ID (example: alex): '
read -r member_id </dev/tty
if ! [[ "$member_id" =~ ^[a-z][a-z0-9_-]{0,23}$ ]]; then
  echo 'Use 1–24 characters, starting with a lowercase letter.'
  echo 'Allowed: lowercase letters, digits, underscores and hyphens.'
  exit 1
fi

codex_bin="$(type -P codex || true)"
python_bin="$(type -P python3 || true)"
if [[ "$codex_bin" != /* || ! -x "$codex_bin" ]]; then
  echo 'STOP: Install Codex and make it available in this Terminal first.'
  exit 1
fi
if [[ "$python_bin" != /* || ! -x "$python_bin" ]]; then
  echo 'STOP: Install Python 3.11 or newer first.'
  exit 1
fi
"$python_bin" -c 'import sys; sys.exit(0 if sys.version_info >= (3, 11) else "STOP: Python 3.11+ is required.")'

agent_dir="$HOME/.codex-fridica-$member_id"
work_dir="$HOME/Fridica/workers/$member_id"
if [[ -L "$agent_dir" || -L "$work_dir" ]]; then
  echo 'STOP: Ask the administrator to review these symlinked directories.'
  exit 1
fi
mkdir -p "$agent_dir" "$work_dir"
chmod 700 "$agent_dir" "$work_dir"
cd "$work_dir"

if ! env -u OPENAI_API_KEY CODEX_HOME="$agent_dir" "$codex_bin" login status; then
  env -u OPENAI_API_KEY CODEX_HOME="$agent_dir" "$codex_bin" login </dev/tty
fi
env -u OPENAI_API_KEY CODEX_HOME="$agent_dir" "$codex_bin" login status

printf '\n--- Send this report to your team administrator ---\n'
printf 'Member ID: %s\n' "$member_id"
printf 'Operating system: %s\nArchitecture: %s\n' "$(uname -s)" "$(uname -m)"
printf 'SSH username: %s\n' "$(id -un)"
printf 'Computer hostname (not necessarily reachable): %s\n' "$(hostname)"
printf 'Login shell: %s\n' "${SHELL:-unknown}"
printf 'Codex executable: %s\n' "$codex_bin"
"$codex_bin" --version
printf 'Node executable (if installed): %s\n' "$(type -P node || true)"
printf 'Python executable: %s\n' "$python_bin"
"$python_bin" --version
printf 'AI login directory: %s\n' "$agent_dir"
printf 'Worker directory: %s\n' "$work_dir"
printf 'Local login status: passed; confirm the intended account and login method\n'
printf 'SSH test: pending\nRemote Codex test: pending\nFridica assignment: pending\n'
BASH
```

Use your own approved ChatGPT sign-in in the browser. If the status indicates an unintended account or API-key login, stop and resolve it locally. Removing `OPENAI_API_KEY` from this command's environment does not change an existing saved login.

Never send passwords, one-time login codes, API keys, tokens, `auth.json`, or the contents of the AI login directory to the administrator or ChatGPT.

## 5. Make the tools available to SSH

Local Terminal success does not prove SSH success. Shell initialization differs, so tools installed through Homebrew, npm, or a Node version manager may disappear from a non-interactive SSH session.

Send the executable paths printed in step 4. The administrator needs the directories containing **Codex**, **Python**, and **Node if Codex uses Node**.

For the usual macOS `zsh` login shell, the member can add an explicit, silent PATH entry to their own `~/.zshenv`. This is a separate, approved setup change outside the worker directory. Preserve any existing contents. Do not replace the whole file, add output, or source `.zshrc` from it.

For example, **only if the reported tools are in these directories**:

```bash
export PATH="/opt/homebrew/bin:$HOME/.local/bin:$PATH"
```

Edit using `nano ~/.zshenv`, add the applicable line, then save with Control-O, Return, and exit with Control-X. If Node or Codex is in another directory, include its actual directory instead. Do not paste a placeholder path. If the shell is not zsh, or `ZDOTDIR` is customized, ask the administrator for a shell-specific fix.

A version-manager path may change after upgrades. Report new paths and rerun the SSH checks after changing Node, Python, or Codex. An absolute Codex path alone may not fix an npm launcher that still needs `node` on PATH.

The administrator must verify the normal non-interactive SSH invocation, not only `ssh -t`, `zsh -ic`, or a command that temporarily injects a different PATH.

## 6. Enable SSH for the execution user

On the Mac, open System Settings → General → Sharing → Remote Login. Turn it on and choose **Only these users**, then select the execution user. Leave “Allow full disk access for remote users” off for this setup. See [Apple's Remote Login guide](https://support.apple.com/guide/mac-help/allow-a-remote-computer-to-access-your-mac-mchlp1066/mac).

Ask the administrator for their **SSH public key**, a single line beginning with `ssh-ed25519`. Do not generate a substitute key on their behalf. The private key stays on the administrator's machine.

In the execution account's Terminal, prepare SSH's files:

```bash
mkdir -p "$HOME/.ssh"
chmod 700 "$HOME/.ssh"
touch "$HOME/.ssh/authorized_keys"
chmod 600 "$HOME/.ssh/authorized_keys"
nano "$HOME/.ssh/authorized_keys"
```

Append the provided public key on its own new line, without changing existing entries. Do not paste Markdown backticks. Save and exit. If the same key is already present, do not duplicate it.

These account setup files are outside the worker directory; the member performs these setup steps explicitly. They are not permission for future tasks to access personal files.

## 7. Exchange the address and verify the host identity

Find your current local IP in System Settings → Network → the active Wi-Fi/Ethernet connection → Details. Tell the administrator the address and SSH port (normally `22`). A computer hostname or a private IP alone does not guarantee reachability.

For initial testing, use the same reachable local network. Different Wi-Fi networks, guest-network isolation, sleep, or a changed IP can prevent access. For ongoing access from different locations, have the administrator arrange an approved private network. Do not expose SSH using router port forwarding as part of this guide.

The administrator also needs the Mac's **host fingerprint**, which is different from their login key fingerprint. On the worker Mac, run:

```bash
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub -E sha256
```

Send the `SHA256:...` fingerprint through your existing trusted conversation. If the file is missing or unreadable, ask for help; do not generate or replace host keys.

The administrator must compare it before trusting the host. A changed fingerprint later needs investigation, not disabling host-key checking.

## 8. Send one complete handoff

Send the step 4 report privately to the administrator, plus:

```text
Preferred display name:
Project: OfferTrack / SalesMachine / shared testing
Execution account: dedicated standard user / agreed personal account
SSH address:
SSH port:
Administrator SSH public key installed: yes / no
ED25519 host fingerprint: SHA256:...
Remote Login allowed for the execution user: yes / no
Available working hours and time zone:
Initial concurrency: 1 task
Authorized project work directory: [exact worker directory]
```

Clarify the runtime access agreement: project work stays in the worker directory, but Codex must use its designated login/state directory, execute installed tools, and Fridica may create temporary SSH runtime files. These are separate from permission to browse personal documents. If no access outside the worker directory is acceptable, stop before enrollment and agree on another deployment layout.

Do not put member addresses, fingerprints, personal names, or credential locations into a public repository. Keep the completed handoff in the team's private configuration records.

## 9. Administrator: test and enroll

The following steps run on the **administrator's computer**, not the member's Mac.

1. Confirm the agreed username, reachable address, public key installation, and host fingerprint. Enroll only the verified host key.
2. Create a dedicated SSH alias with the correct `User`, `IdentityFile`, `IdentitiesOnly yes`, `BatchMode yes`, `StrictHostKeyChecking yes`, and trusted known-hosts file. Do not enable agent forwarding.
3. Test login and the designated directory. Do not inspect the member's home directory or personal files.
4. With the member's permission to use the designated Codex login/state directory, test tools and login through a **fresh non-interactive SSH connection**.

Example after configuring the alias `fridica-alex` (replace the alias and paths with the handoff values):

```bash
ssh fridica-alex 'cd /Users/alex/Fridica/workers/alex && id -un && pwd -P && command -v codex && command -v python3 && codex --version && python3 --version && env -u OPENAI_API_KEY CODEX_HOME=/Users/alex/.codex-fridica-alex codex login status'
```

If this fails, fix the relevant milestone before adding assignments. Login status is not a successful model inference or a quota check.

5. Add the SSH machine to the coordinator's **private** configuration. Bind its Codex profile explicitly to the reported login directory, and its workspace to the agreed worker directory. Start with one job and one worker. Consult the repository's current configuration template rather than inventing executable-path settings.
6. Run `fridica start --check-ready --config /absolute/path/to/private-config.toml --timeout 30` against the intended configuration. A readiness pass does not validate model authentication, quota, or real task execution.
7. Prepare only an authorized project checkout or synthetic fixture inside the worker area. A member does not need this Fridica repository for basic enrollment; individual tasks may require approved product repositories and dependencies.
8. Run one bounded synthetic assignment, using the intended account. Verify the returned artifact, completion status, result delivery, and cancellation behavior before allowing product tasks. Get the appropriate permission before posting test results to a shared chat.
9. Record the worker as **enabled** only after this test passes. Keep failed or incomplete enrollments out of dispatch.

Current implementation boundaries: a workspace path is not read isolation; the documented Linux confinement mechanism is not a macOS guarantee. Fridica's macOS SSH watchdog also has weaker descendant-process termination than a transport with `setsid`. Test cancellation and do not promise that every spawned child process is terminated automatically. See [worker isolation](worker-isolation.md).

## 10. Keep the worker available and stop access when needed

- Keep the Mac powered and reachable during the agreed working hours. A sleeping Mac or closed laptop lid can interrupt work. Agree on availability rather than promising 24/7 execution.
- The local Terminal used to log in does not need to stay open after login. Stored authentication is not guaranteed to remain valid forever; revoked or expired login requires the member to authenticate again locally.
- Distinct role names and separate login directories do not create independent usage allowances. Tasks use the configured account's applicable limits. Do not copy one person's login to other machines as an enrollment shortcut.
- Before changing accounts, installation paths, networking, or restarting the Mac, pause assignments and tell the administrator. Repeat the relevant checks afterward.
- To leave the team, ask the administrator to stop assignments and active jobs. Remove only that administrator's public-key entry from `authorized_keys`, or disable Remote Login for this user if it is no longer needed. Revoking future SSH login alone does not terminate existing sessions or processes; coordinate stopping those too.

## Troubleshooting

| Symptom | Next action |
| --- | --- |
| Linux or `/home/agent` reported for a Mac | Open Terminal on the actual Mac and restart step 1. |
| `CODEX_HOME ... does not exist` | Create the designated directory before login, as in step 4. |
| SSH timeout | Check power, network reachability, address, port, and Remote Login. |
| `Permission denied (publickey)` | Check the SSH username, installed public key, selected identity, and file permissions. Do not send a password. |
| SSH succeeds but `codex` is missing | Fix the execution account's non-interactive PATH and retry step 9. |
| Codex path exists but `node` is missing | Make the matching Node installation available on the same SSH PATH. |
| Local login works but remote login does not | Compare account and exact `CODEX_HOME`; do not copy credential files. |
| Readiness fails | Resolve its specific refusal; do not mark the worker enabled. |
| Local and SSH checks pass but no assignments arrive | Enrollment, routing, and test dispatch are administrator steps, not completed by login. |

## Prompt for members who need ChatGPT's help

Copy this prompt into ChatGPT together with this guide:

> Help me set up my actual Mac as a Fridica execution worker using this guide. I am not technical. Guide me one step at a time and wait for my result before continuing. First ask me to open the macOS Terminal app and run uname -s, uname -m, id -un, and printf '%s\n' "$HOME". Do not run these in your own cloud terminal or claim that your environment is my Mac. Ask for my member ID and whether I am using a dedicated standard user or an agreed personal account. Keep SSH, Codex installation, authentication, and directories under that same execution account. Check Codex, Python 3.11+, and Node if needed; record their absolute executable paths. Explain why SSH's non-interactive PATH needs a separate test. Ask for the administrator's real SSH public key before installing it; preserve existing authorized_keys entries. Do not ask for passwords, tokens, auth.json, private keys, or login codes. Ask before changing account settings, shell startup files, or SSH settings. Do not expose SSH publicly or promise that a working directory is a security sandbox. Help me send a complete handoff report. Report the four milestones separately and never claim Fridica enrollment is complete until the administrator has run a real test assignment.
