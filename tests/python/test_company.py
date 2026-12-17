import json
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import unittest

REPO = Path(__file__).resolve().parents[2]


class TeamConfigurationTests(unittest.TestCase):
    def test_company_initialization_and_department_generation(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / 'company'
            cli = [sys.executable, str(REPO / 'scripts/company.py')]
            result = subprocess.run(cli + ['init', '--output', str(root)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            path = root / 'company.json'
            manifest = json.loads(path.read_text())
            self.assertEqual(len(manifest['units']), 5)
            self.assertIn('5 个负责人配置、55 个 AI 角色', result.stdout)
            # Add a second human-owned team to exercise the same collaboration interface.
            engineering = json.loads(json.dumps(next(u for u in manifest['units'] if u['id'] == 'offertrack')))
            engineering.update(id='engineering', name='另一位负责人的团队', reports_to='hq', enabled=True)
            manifest['units'].append(engineering)
            path.write_text(json.dumps(manifest))
            engineering = next(u for u in manifest['units'] if u['id'] == 'engineering')
            self.assertEqual(engineering['reports_to'], 'hq')
            self.assertIn('| frontend |', (root / 'contracts/offertrack.md').read_text())
            args = cli + ['generate', '--company', str(root), '--unit', 'engineering']
            result = subprocess.run(args, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse((root / 'deployments/engineering').exists())
            login = Path(tmp) / 'login'
            login.mkdir()
            engineering['deployment'].update(app_id='cli_eng', bot_id='ou_eng', admin_id='ou_person',
                                              chat_id='oc_company', agent_home=str(login))
            # Standalone bootstrap must be explicit when peer identities are missing.
            path.write_text(json.dumps(manifest))
            result = subprocess.run(args + ['--standalone'], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            config = tomllib.loads((root / 'deployments/engineering/config.toml').read_text())
            self.assertEqual(len(config['owner']['worker_roles']), 19)
            self.assertIn('frontend', config['owner']['worker_roles'])
            self.assertEqual(config['lark']['peers'], [])
            # A lone worker result must still return to the coordinator for review.
            self.assertIs(config['limits']['report_fast_path'], False)
            original = (root / 'deployments/engineering/config.toml').read_bytes()
            result = subprocess.run(args + ['--standalone'], capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual((root / 'deployments/engineering/config.toml').read_bytes(), original)
            hq = next(u for u in manifest['units'] if u['id'] == 'hq')
            hq['deployment']['app_id'] = 'cli_hq'
            engineering['peer_open_ids'] = {'hq': 'ou_hq_seen_by_engineering'}
            path.write_text(json.dumps(manifest))
            linked = root / 'deployments/engineering-linked'
            result = subprocess.run(args + ['--output', str(linked)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            linked_config = tomllib.loads((linked / 'config.toml').read_text())
            self.assertEqual(linked_config['lark']['peers'],
                             [{'app_id': 'cli_hq', 'open_id': 'ou_hq_seen_by_engineering'}])
            hq['reports_to'] = 'engineering'
            path.write_text(json.dumps(manifest))
            result = subprocess.run(cli + ['status', '--company', str(root)], capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)


    def test_custom_department_roles_generate_and_invalid_roles_write_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'login').mkdir()
            contract = root / 'contract.md'
            contract.write_text('## Participation\nListen.\n## Replies\nCoordinate.\n'
                                '## Specialist roles\n| analyst | Analyze requirements |\n'
                                '| reviewer | Verify evidence |\n')
            args = [sys.executable, str(REPO / 'scripts/create_lark_team.py'),
                    '--name', 'finance', '--output', str(root / 'team'),
                    '--workspace', str(root / 'work'), '--agent-home', str(root / 'login'),
                    '--app-id', 'cli_finance', '--bot-id', 'ou_bot', '--admin-id', 'ou_human',
                    '--chat-id', 'oc_company', '--contract', str(contract)]
            result = subprocess.run(args, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            config = tomllib.loads((root / 'team/config.toml').read_text())
            self.assertEqual(config['owner']['worker_roles'], ['analyst', 'reviewer'])
            self.assertEqual(config['limits']['max_workers_per_thread'], 2)
            self.assertIs(config['limits']['report_fast_path'], False)
            self.assertEqual((root / 'team/contract.md').read_text(), contract.read_text())
            for bad in ['general', 'analyst', 'BadRole']:
                contract.write_text('## Participation\nListen.\n## Replies\nCoordinate.\n'
                                    f'| analyst | Analyze |\n| {bad} | Invalid |\n')
                invalid_args = args.copy()
                invalid_args[invalid_args.index('--output') + 1] = str(root / 'invalid')
                result = subprocess.run(invalid_args, capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse((root / 'invalid').exists())


if __name__ == '__main__':
    unittest.main()
