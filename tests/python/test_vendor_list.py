import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[2] / 'scripts/configure_vendors.py'


class VendorListTests(unittest.TestCase):
    def test_git_checkout_requires_explicit_ignore_for_private_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            subprocess.run(['git', 'init', '-q', str(root)], check=True)
            config = root / 'config.toml'
            config.write_text('[owner]\ncontract="contract.md"\n')
            contract = root / 'contract.md'
            contract.write_text('## Participation\nListen.\n## Replies\nCoordinate.\n')
            vendors = root / 'vendors.local.json'
            vendors.write_text(json.dumps({'version': 1, 'members': [
                {'id': 'qa', 'name': 'Example Tester', 'roles': ['tester']}]}))
            cmd = [sys.executable, str(SCRIPT), '--config', str(config), '--vendors', str(vendors), '--apply']
            before = contract.read_bytes()
            refused = subprocess.run(cmd, capture_output=True, text=True)
            self.assertNotEqual(refused.returncode, 0)
            self.assertEqual(contract.read_bytes(), before)
            (root / '.git/info/exclude').write_text('/contract.md\n/contract.md.*\n/vendors.local.json\n')
            applied = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(applied.returncode, 0, applied.stderr)
            self.assertIn('Example Tester', contract.read_text())

    def test_invalid_roster_leaves_contract_and_config_unchanged(self):
        invalid = [
            [{'id': 'qa', 'name': 'Example Tester', 'roles': ['unknown']}],
            [{'id': 'qa', 'name': 'Example Tester', 'roles': ['tester']},
             {'id': 'qa2', 'name': 'Second Tester', 'roles': ['tester']}],
            [{'id': 'qa', 'name': 'Bad\n## Replies', 'roles': ['tester']}],
            [{'id': 'qa', 'name': 'Example Tester', 'roles': []}],
            [{'id': 'qa', 'name': 'Example Tester', 'roles': ['tester'], 'secret': 'not-supported'}],
        ]
        for members in invalid:
            with self.subTest(members=members), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                config = root / 'config.toml'
                config.write_text('[owner]\ncontract="contract.md"\n')
                contract = root / 'contract.md'
                contract.write_text('## Participation\nListen.\n## Replies\nCoordinate.\n')
                vendors = root / 'vendors.local.json'
                vendors.write_text(json.dumps({'version': 1, 'members': members}))
                before = {p.name: p.read_bytes() for p in root.iterdir()}
                result = subprocess.run([sys.executable, str(SCRIPT), '--config', str(config),
                                         '--vendors', str(vendors), '--apply'], capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual({p.name: p.read_bytes() for p in root.iterdir()}, before)

    def test_platform_neutral_names_preview_apply_and_rename(self):
        for platform in ('lark', 'slack'):
            with self.subTest(platform=platform), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                contract = root / 'contract.md'
                original = '## Participation\nListen.\n## Replies\nCoordinate.\n'
                contract.write_text(original)
                config = root / 'config.toml'
                config.write_text('[owner]\ncontract="contract.md"\n'
                                  'worker_roles=["tester", "backend", "frontend"]\n'
                                  f'[{platform}]\n')
                vendors = root / 'vendors.local.json'
                roster = {'version': 1, 'members': [
                    {'id': 'lead', 'name': 'Example Lead', 'roles': ['coordinator']},
                    {'id': 'engineering', 'name': 'Example Builder', 'roles': ['backend', 'frontend']},
                    {'id': 'qa', 'name': 'Example Tester', 'roles': ['tester']}]}
                vendors.write_text(json.dumps(roster))
                cmd = [sys.executable, str(SCRIPT), '--config', str(config), '--vendors', str(vendors)]
                preview = subprocess.run(cmd, capture_output=True, text=True)
                self.assertEqual(preview.returncode, 0, preview.stderr)
                self.assertIn('Example Builder', preview.stdout)
                self.assertEqual(contract.read_text(), original)
                result = subprocess.run(cmd + ['--apply'], capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                first = contract.read_text()
                self.assertIn('Example Tester', first)
                self.assertIn('backend, frontend', first)
                self.assertTrue(first.startswith(original))
                again = subprocess.run(cmd + ['--apply'], capture_output=True, text=True)
                self.assertEqual(again.returncode, 0, again.stderr)
                self.assertEqual(contract.read_text(), first)
                roster['members'][1]['name'] = 'Renamed Builder'
                vendors.write_text(json.dumps(roster))
                changed = subprocess.run(cmd + ['--apply'], capture_output=True, text=True)
                self.assertEqual(changed.returncode, 0, changed.stderr)
                self.assertNotIn('Example Builder', contract.read_text())
                self.assertEqual(contract.read_text().count('Renamed Builder'), 1)
                self.assertEqual(contract.stat().st_mode & 0o777, 0o600)


if __name__ == '__main__':
    unittest.main()
