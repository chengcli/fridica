"""Exercise the production startup helper against an installed Codex, without inference."""
import json
import os
from pathlib import Path
import shutil
import selectors
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
CODEX = shutil.which("codex")


@unittest.skipUnless(CODEX, "requires an installed Codex CLI")
class CodexStartupTests(unittest.TestCase):
    def test_discovered_but_unloaded_mcp_has_valid_disabled_transport(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            home = root / "home"
            state = home / ".codex"
            workspace = root / "workspace"
            state.mkdir(parents=True)
            workspace.mkdir()
            marker = workspace / "mcp-started"
            config = state / "config.toml"
            layered = state / "unused.config.toml"
            config.write_text(
                '[mcp_servers.web]\nurl="http://127.0.0.1:9/mcp"\n'
                '[mcp_servers.local]\ncommand="/usr/bin/touch"\n'
                f'args=[{json.dumps(str(marker))}]\n'
            )
            layered.write_text('[mcp_servers.computer-use]\ncommand="unused-server"\n'
                               '[mcp_servers.web]\nenabled=true\n')
            original = {p: p.read_bytes() for p in (config, layered)}
            helper = "\n".join((ROOT / "src/exec" / name).read_text() for name in
                               ("settings_paths.py", "isolation_settings.py", "mcp_startup.py"))
            request = json.dumps(dict(home=str(home), workspace=str(workspace),
                                      create=False, excluded_env=[]))
            initialize = json.dumps({"id": 1, "method": "initialize", "params": {
                "clientInfo": {"name": "fridica-regression", "version": "1"}}}) + "\n"
            process = subprocess.Popen(
                [sys.executable, "-c", helper, request, CODEX, "app-server"],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                env=dict(os.environ, HOME=str(home), CODEX_HOME=str(state)), cwd=workspace,
            )
            try:
                with selectors.DefaultSelector() as selector:
                    selector.register(process.stdout, selectors.EVENT_READ)
                    def receive(expected_id):
                        for _ in range(30):
                            self.assertTrue(selector.select(10), "Codex response timed out")
                            line = process.stdout.readline()
                            self.assertTrue(line, "Codex exited before responding")
                            message = json.loads(line)
                            if message.get("id") == expected_id:
                                self.assertNotIn("error", message)
                                return message["result"]
                        self.fail("Too many unexpected notifications")
                    process.stdin.write(initialize.encode())
                    process.stdin.flush()
                    receive(1)
                    process.stdin.write(b'{"method":"initialized"}\n')
                    process.stdin.write(b'{"id":2,"method":"mcpServerStatus/list","params":{}}\n')
                    process.stdin.flush()
                    servers = receive(2)["data"]
                    self.assertEqual({s["name"] for s in servers}, {"computer-use", "local", "web"})
                    for server in servers:
                        self.assertIsNone(server["runtimeStatus"])
                        self.assertEqual(server["tools"], {})
                    process.stdin.write(b'{"id":3,"method":"config/read","params":{"includeLayers":false}}\n')
                    process.stdin.flush()
                    configured = receive(3)["config"]["mcp_servers"]
                    for alias in ("computer-use", "local", "web"):
                        self.assertFalse(configured[alias]["enabled"])
                _, stderr = process.communicate(timeout=10)
                self.assertEqual(process.returncode, 0, stderr.decode())
                self.assertNotIn(b"Invalid configuration", stderr)
            finally:
                if process.poll() is None:
                    process.kill()
                process.communicate()
            self.assertFalse(marker.exists())
            for path, data in original.items():
                self.assertEqual(path.read_bytes(), data)


if __name__ == "__main__":
    unittest.main()
