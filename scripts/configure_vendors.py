#!/usr/bin/env python3
"""Render a private AI member roster into an existing Slack or Lark contract."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tomllib
import uuid

START = '<!-- fridica-vendors:start -->'
END = '<!-- fridica-vendors:end -->'


def require_private(path):
    if any((parent / '.git').exists() for parent in path.parents):
        result = subprocess.run(['git', '-C', str(path.parent), 'check-ignore', '--quiet', '--', str(path)],
                                capture_output=True)
        if result.returncode != 0:
            raise ValueError('private roster, contract and backups must be outside Git or explicitly ignored: ' + str(path))


def render(roster, roles):
    if (not isinstance(roster, dict) or set(roster) != {'version', 'members'}
            or type(roster['version']) is not int or roster['version'] != 1
            or not isinstance(roster['members'], list) or not 1 <= len(roster['members']) <= 65):
        raise ValueError('expected version 1 and 1-65 members')
    ids, names, assigned = set(), set(), set()
    for member in roster['members']:
        if not isinstance(member, dict) or set(member) != {'id', 'name', 'roles'}:
            raise ValueError('each member requires only id, name and roles')
        member_id, name, selected = member['id'], member['name'], member['roles']
        if (not isinstance(member_id, str) or not re.fullmatch(r'[a-z][a-z0-9_-]{0,31}', member_id)
                or member_id in ids):
            raise ValueError('member IDs must be unique lowercase identifiers of 1-32 characters')
        if (not isinstance(name, str) or not 1 <= len(name) <= 80 or name != name.strip()
                or not any(c.isalnum() for c in name)
                or not all(c.isalnum() or c in " ._'-" for c in name) or name.casefold() in names):
            raise ValueError('names must be unique plain labels (letters, digits, spaces, period, underscore, apostrophe, hyphen)')
        if not isinstance(selected, list) or not selected:
            raise ValueError('each member needs at least one role')
        for role in selected:
            if not isinstance(role, str) or role not in roles | {'coordinator'} or role in assigned:
                raise ValueError('roles must exist in owner.worker_roles and be assigned at most once; coordinator is also allowed')
            assigned.add(role)
        ids.add(member_id)
        names.add(name.casefold())
    lines = [START, '## Local AI member roster', '',
             'This roster is authoritative for AI display names, overriding names in the',
             'profile or other contract sections. Names identify AI personas, not humans.',
             'The coordinator uses the coordinator entry. Workers use the entry matching',
             'their assigned role; unlisted roles retain their role names.',
             'Resolve a named request to the matching member and choose the appropriate',
             'listed role for the task. Delegate using the role ID, never the display name.',
             'Include the member name and role in briefs and progress reports. Keep',
             'implementation and independent verification in separate workers.',
             'These aliases grant no new access, accounts, quota, persistent memory, or',
             'platform mention identities. Existing participation and permission rules apply.',
             '', '| Member ID | AI display name | Roles |', '| --- | --- | --- |']
    for member in roster['members']:
        lines.append(f"| {member['id']} | {member['name']} | {', '.join(member['roles'])} |")
    return '\n'.join(lines + ['', END])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--config', type=Path, required=True)
    parser.add_argument('--vendors', type=Path, required=True)
    parser.add_argument('--apply', action='store_true', help='Apply to local contract; default is preview')
    args = parser.parse_args()
    try:
        config_path = args.config.expanduser().resolve()
        config = tomllib.loads(config_path.read_text())
        owner = config['owner']
        contract = Path(owner['contract']).expanduser()
        if not contract.is_absolute():
            contract = config_path.parent / contract
        contract = contract.resolve()
        roles = set(owner.get('worker_roles', ['implementer', 'reviewer', 'tester']))
        vendors = args.vendors.expanduser().resolve()
        roster = json.loads(vendors.read_text())
        block = render(roster, roles)
        original = contract.read_text()
        if START in original or END in original:
            if original.count(START) != 1 or original.count(END) != 1 or original.index(START) >= original.index(END):
                raise ValueError('malformed vendor block; contract was not changed')
            before, rest = original.split(START)
            _, after = rest.split(END)
            updated = before + block + after
        else:
            updated = original.rstrip() + '\n\n' + block + '\n'
        if len(updated.encode()) > 64 * 1024:
            raise ValueError('contract exceeds 64 KiB')
        if not args.apply:
            print(block)
            return
        require_private(vendors)
        require_private(contract)
        if updated == original:
            print('Roster already applied; no changes.')
            return
        suffix = uuid.uuid4().hex
        backup = contract.with_name(contract.name + '.before-vendors-' + suffix)
        temporary = contract.with_name(contract.name + '.vendors-tmp-' + suffix)
        require_private(backup)
        require_private(temporary)
        backup_fd = os.open(backup, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(backup_fd, 'w') as stream:
            stream.write(original)
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        try:
            with os.fdopen(fd, 'w') as stream:
                stream.write(updated)
            os.replace(temporary, contract)
        finally:
            Path(temporary).unlink(missing_ok=True)
        print(f'Updated local contract: {contract}\nBackup: {backup}\nNames load on the next parent turn or worker job; no message was sent.')
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.error(str(error))


if __name__ == '__main__':
    main()
