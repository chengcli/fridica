"""Offline tests for the two-duty controls and lasso replay."""
import subprocess
import unittest

from check_service import HERE, cases, extension_fixture, outcome, reset_fairness_cases, starvation, verify_parked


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
    def test_reset_fairness_changes_only_b_obligation(self):
        model = (HERE / "DutyService.tla").read_text()
        base = (HERE / "DutyService.cfg").read_text()
        weak, strong = reset_fairness_cases(model, base)
        cfg = base.replace("KeepCursor = TRUE", "KeepCursor = FALSE").replace("PerDuty = FALSE", "PerDuty = TRUE")
        self.assertEqual(weak, ("reset_per_duty", model, cfg, True))
        self.assertEqual(strong, ("reset_strong_b", model.replace("WF_vars(ServeB)", "SF_vars(ServeB)"), cfg, False))
        with self.assertRaises(ValueError):
            list(reset_fairness_cases(strong[1], base))

    def test_reset_can_disable_b_after_reenrollment(self):
        reordered = RESET.replace("Restart line 27", "ReenrollA line 12", 1).replace(
            'pending = {"B"}\n/\\ cursor = "A"\nState 4: <ReenrollA line 12>',
            'pending = {"A", "B"}\n/\\ cursor = "B"\nState 4: <Restart line 27>')
        result = outcome(subprocess.CompletedProcess([], 13, reordered), "reset_per_duty", True)
        self.assertEqual(result["cycle"], ["ReenrollA", "Restart", "Serve(A)"])
        with self.assertRaises(ValueError):
            outcome(subprocess.CompletedProcess([], 13, reordered), "per_duty", True)

    def test_extensions_explore_unfiltered_prefixes_and_pin_fairness(self):
        for module, action in (("DutyService", "Service"), ("FollowUp", "Sweep")):
            model = (HERE / f"{module}.tla").read_text()
            config = (HERE / f"{module}.cfg").read_text()
            fixture, cfg = extension_fixture(module, model, config)
            self.assertIn("INIT Init\nNEXT Next", cfg)
            self.assertIn("INVARIANT Drainable", cfg)
            self.assertNotIn("PROPERTY", cfg)
            self.assertNotIn("WF_vars", fixture)
            self.assertIn("ENABLED <<FairStep>>_vars", fixture)
            self.assertIn("Rank' < Rank", fixture)
            with self.assertRaises(ValueError):
                extension_fixture(module, model.replace(f"WF_vars({action})", "TRUE"), config)
        with self.assertRaises(ValueError):
            extension_fixture("DutyService", (HERE / "DutyService.tla").read_text().replace(
                r"Service == ServeA \/ ServeB", "Service == ServeA"), (HERE / "DutyService.cfg").read_text())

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

    def test_idle_guard_needs_the_named_invariant_and_an_idle_cursor(self):
        out = """Error: Invariant WorkConserving is violated.
Error: The behavior up to this point is:
"""
        rows = [
            ("Initial", '"A", "B"', "A"), ("Serve", '"B"', "B"),
            ("Serve", "", "A"), ("ReenrollA", '"A"', "A"),
            ("Serve", "", "B"), ("ReenrollA", '"A"', "B"),
        ]
        for i, (action, pending, cursor) in enumerate(rows, 1):
            out += f'State {i}: <{action}>\n/\\ pending = {{{pending}}}\n/\\ cursor = "{cursor}"\n'
        out += "13 states generated, 7 distinct states found, 0 states left on queue.\nFinished in 01s at (now)\n"
        result = verify_parked(subprocess.CompletedProcess([], 12, out))
        self.assertEqual(result["cursor"], "B")
        for bad in (out.replace("WorkConserving", "Other"), out.replace('cursor = "B"', 'cursor = "A"'),
                    out.replace("State 6:", "State 7:"), out.replace("Finished", "Timeout")):
            with self.assertRaises(ValueError):
                verify_parked(subprocess.CompletedProcess([], 12, bad))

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
