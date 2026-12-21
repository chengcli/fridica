"""Offline tests for the two-duty controls and lasso replay."""
import subprocess
import unittest

from check_service import HERE, cases, outcome, starvation


RESET = r"""Error: Temporal properties were violated.
Error: The following behavior constitutes a counter-example:
State 1: <Initial predicate>
/\ pending = {"A", "B"}
/\ cursor = "A"
State 2: <Serve line 17>
/\ pending = {"B"}
/\ cursor = "B"
State 3: <Restart line 27>
/\ pending = {"B"}
/\ cursor = "A"
State 4: <ReenrollA line 12>
/\ pending = {"A", "B"}
/\ cursor = "A"
Back to state 2: <Serve line 17>
Finished checking temporal properties in 00s
19 states generated, 8 distinct states found, 0 states left on queue.
Finished in 00s at (2026-12-21 12:21:03)
"""


class ServiceTest(unittest.TestCase):
    def test_paired_fairness_and_restart_controls(self):
        base = (HERE / "DutyService.cfg").read_text()
        configs = {name: cfg for name, cfg, _ in cases(base)}
        self.assertEqual(configs["round_robin"], base)
        self.assertEqual(configs["reset_cursor"], base.replace("KeepCursor = TRUE", "KeepCursor = FALSE"))
        self.assertEqual(configs["global_only"], base.replace("RoundRobin = TRUE", "RoundRobin = FALSE"))
        self.assertEqual(configs["per_duty"], configs["global_only"].replace("PerDuty = FALSE", "PerDuty = TRUE"))
        with self.assertRaises(ValueError):
            list(cases(base + "\nPROPERTY Other\n"))

    def test_replays_the_closing_edge_and_rejects_non_starvation(self):
        result = outcome(subprocess.CompletedProcess([], 13, RESET), "reset_cursor", True)
        self.assertEqual(result["prefix"], ["Serve(A)"])
        self.assertEqual(result["cycle"], ["Restart", "ReenrollA", "Serve(A)"])
        for bad in [
            RESET.replace('{"B"}', '{}'),
            RESET.replace('cursor = "B"', 'cursor = "A"'),
            RESET.replace("Back to state 2", "Back to state 3"),
            RESET.replace("Back to state 2", "Back to state 5"),
            RESET.replace("Restart", "Serve"),
        ]:
            with self.assertRaises(ValueError):
                starvation(bad, True)
        with self.assertRaises(ValueError):
            starvation(RESET, False)

    def test_tool_errors_cannot_pass_as_liveness_violations(self):
        for code, text in [
            (12, RESET), (13, RESET.replace("Temporal properties were violated.", "Other error.")),
            (13, RESET.replace("0 states left", "1 states left")), (255, "TLC failed"),
        ]:
            with self.assertRaises(ValueError):
                outcome(subprocess.CompletedProcess([], code, text), "reset_cursor", True)


class ServiceTraceTest(unittest.TestCase):
    def test_replay_is_finite_and_uses_durable_policy(self):
        from check_service import replay_module
        state = {"pending": ["A", "B"], "cursor": "A"}
        model = (HERE / "DutyService.tla").read_text()
        config = (HERE / "DutyService.cfg").read_text()
        tlaplus, cfg = replay_module(model, config, [state] * 5)
        self.assertIn("pc = 2 /\\ Restart", tlaplus)
        self.assertIn("KeepCursor = TRUE", cfg)
        self.assertNotIn("PROPERTY", cfg)
        for bad in ([], [state] * 4, [state] * 6, [state] * 4 + [None],
                    [dict(state, cursor="C")] * 5, [dict(state, pending=["A", "A"])] * 5):
            with self.assertRaises(ValueError):
                replay_module(model, config, bad)
