"""Offline checks for the capture boundary and finite TLC dump reader."""
import json
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

import replay


def capture():
    events = []
    for i, (action, revision, outcome, journal, sends) in enumerate([
        ("Init", 0, "observed", "free", 0),
        ("Observe", 0, "requested", "free", 0),
        ("Reserve", 1, "committed", "inflight", 1),
        ("Remote", 2, "unknown", "unknown", 1),
        ("Restart", 2, "recovered", "unknown", 1),
        ("Resolve", 3, "confirmed", "confirmed", 1),
    ]):
        events.append(dict(seq=i, id=f"dispatch/{i}", cause=f"dispatch/{i-1}" if i else None,
                           object="dispatch", command=int(i > 0), action=action, revision=revision,
                           outcome=outcome, state=dict(journal=journal, sends=sends)))
    return dict(version=1, case="dispatch", events=events)


def dump(events):
    return "".join(
        f'State {i}:\n/\\ pc = {i}\n/\\ seen = <<{e["revision"]}, "{e["outcome"]}", '
        f'"{e["state"]["journal"]}", {e["state"]["sends"]}>>\n'
        for i, e in enumerate(events, 1)
    )


class ReplayTest(unittest.TestCase):
    @patch("replay.subprocess.run")
    def test_invalid_capture_is_inconclusive_before_tlc(self, run):
        self.assertEqual(replay.validate(capture()), "dispatch")
        for edit in (
            lambda t: t.update(version=True),
            lambda t: t.update(case="other"),
            lambda t: t["events"].pop(),
            lambda t: t["events"].pop(2),
            lambda t: t["events"][2].update(cause="dispatch/0"),
            lambda t: t["events"][2].update(command=2),
            lambda t: t["events"][2].update(revision=4),
            lambda t: t["events"][2]["state"].pop("journal"),
            lambda t: t["events"][2]["state"].update(sends=True),
            lambda t: t["events"][2]["state"].update(sends=3),
            lambda t: t["events"][2]["state"].update(journal="PRIVATE"),
            lambda t: t["events"][2].update(body="PRIVATE"),
        ):
            trace = capture()
            edit(trace)
            with self.subTest(trace=trace):
                result = replay.replay(Path("fake.jar"), trace)
                self.assertEqual(result["status"], "inconclusive")
                self.assertNotIn("PRIVATE", json.dumps(result))
        run.assert_not_called()

    def test_first_divergence_including_initial_and_terminal_observation(self):
        events = capture()["events"]
        for i in (0, 3, len(events) - 1):
            with self.subTest(index=i):
                observed = capture()["events"]
                observed[i]["state"]["sends"] = 2
                result = replay.compare(observed, dump(events[:i+1]), i + 1)
                self.assertEqual(result["status"], "mismatch")
                self.assertEqual(result["index"], i)
                self.assertEqual(result["prefix"], observed[:i+1])
                self.assertEqual(result["observed"]["sends"], 2)
                self.assertEqual(result["permitted"], [replay.projection(events[i])])

    def test_alternatives_and_disabled_last_action(self):
        events = capture()["events"]
        blocked = replay.compare(events, dump(events[:-1]), 5)
        self.assertEqual(blocked["status"], "mismatch")
        self.assertEqual(blocked["permitted"], [])
        alternative = 'State 6:\n/\\ pc = 6\n/\\ seen = <<3, "manual", "manual", 1>>\n'
        choices = dump(events).replace("State 6:", alternative + "State 7:")
        result = replay.compare(events, choices, 7)
        self.assertEqual(result, {"status": "match", "consumed": 6, "states": 7})

    @patch("replay.subprocess.run")
    def test_tool_failure_never_counts_as_a_counterexample(self, run):
        for error in (OSError("PRIVATE"), subprocess.TimeoutExpired("PRIVATE", 90), None):
            with self.subTest(error=error):
                run.side_effect = error
                run.return_value = subprocess.CompletedProcess([], 12, stdout="PRIVATE")
                result = replay.replay(Path("fake.jar"), capture())
                self.assertEqual(result["status"], "inconclusive")
                self.assertNotIn("PRIVATE", json.dumps(result))
        self.assertEqual(run.call_count, 3)

    def test_incomplete_dump_is_not_a_disabled_action(self):
        events = capture()["events"]
        for broken in (dump(events[:-1]), dump(events).replace("State 3:", "State 2:"),
                       dump(events).replace("pc = 2", "pc = 3"),
                       dump(events).replace('"free"', '"unknown"')):
            with self.assertRaises(ValueError):
                replay.compare(events, broken, 6)
