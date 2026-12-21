"""Offline checks for the generated obligations and TLC evidence parser."""
import subprocess
import unittest
from unittest.mock import patch

from check_transition import HERE, cases, check, generate_monitor, verify


MODEL = (HERE / "FollowUp.tla").read_text()
CONFIG = (HERE / "FollowUp.cfg").read_text()
ACTION = r"""Error: Action property SoftStutters is violated.
Error: The behavior up to this point is:
State 1: <Initial predicate>
/\ generation = 1
State 2: <Propose line 20>
/\ generation = 2
"""
TEMPORAL = r"""Error: Temporal properties were violated.
Error: The following behavior constitutes a counter-example:
State 1: <Initial predicate>
/\ now = 0
State 2: <Tick line 14>
/\ now = 1
State 3: <Tick line 14>
/\ now = 2
/\ review = FALSE
/\ retired = FALSE
Back to state 3: <Propose line 20>
"""


def outcome(text, code=13):
    return subprocess.CompletedProcess([], code, stdout=text + (
        "10 states generated, 3 distinct states found, 0 states left on queue.\n"
        "Finished in 01s at (2026-12-21 12:00:00)\n"))


class TransitionTest(unittest.TestCase):
    def test_derives_the_complement_and_handles_multiple_actions(self):
        dispatch = generate_monitor((HERE / "Dispatch.tla").read_text(), ["Read"], ["readAt"])
        self.assertIn("Hard == <<rev, journal, applied, sends, stale, crash>>", dispatch)
        self.assertIn("SoftStutters == [][Read => UNCHANGED Hard]_vars", dispatch)
        paired = generate_monitor(MODEL, ["Propose", "Tick"], ["checkpoint", "now"])
        self.assertIn("Hard == <<generation, proof, retired, review, swept, restarted>>", paired)
        self.assertIn(r"(Propose \/ Tick) => UNCHANGED Hard", paired)

    def test_rejects_unknown_ambiguous_or_empty_partitions(self):
        for actions, advisory in [
            ([], ["checkpoint"]), (["Propose"], []), (["Typo"], ["checkpoint"]),
            (["Propose", "Propose"], ["checkpoint"]), (["Propose"], ["typo"]),
            (["Propose => TRUE"], ["checkpoint"]), (["Propose"], ["now, checkpoint"]),
            (["Propose"], MODEL.split("VARIABLES ")[1].splitlines()[0].split(", ")),
        ]:
            with self.assertRaises(ValueError):
                generate_monitor(MODEL, actions, advisory)

    def test_controls_change_only_the_intended_obligation(self):
        protected, original, monitored, safety, liveness = cases(MODEL, CONFIG)
        self.assertIn("Hard == <<now, generation, proof, retired, review, swept, restarted>>",
                      protected[1])
        self.assertIn("SoftStutters == [][Propose => UNCHANGED Hard]_vars", protected[1])
        self.assertEqual(original[2], CONFIG)
        self.assertEqual(original[1], monitored[1])
        self.assertEqual(protected[2], monitored[2])
        self.assertIn(r"generation' \in {generation, 2}", monitored[1])
        self.assertEqual(safety[1], protected[1].replace(r" /\ WF_vars(Sweep)", ""))
        self.assertEqual(liveness[1], safety[1])
        self.assertEqual(safety[2], liveness[2].replace("PROPERTY EventuallyAccounted\n", ""))

    def test_changed_inputs_do_not_silently_weaken_checks(self):
        for model, config in [
            (MODEL, CONFIG + "PROPERTY Other\n"),
            (MODEL, CONFIG.replace("CurrentEvidence", "")),
            (MODEL.replace("WF_vars(Tick)", "TRUE"), CONFIG),
            (MODEL.replace("VARIABLES now", "VARIABLES extra, now"), CONFIG),
        ]:
            with self.assertRaises(ValueError):
                list(cases(model, config))

    def test_distinguishes_action_and_liveness_despite_shared_exit_code(self):
        self.assertEqual(verify(outcome(ACTION), "SoftStutters")["actions"], ["Propose"])
        self.assertEqual(verify(outcome(TEMPORAL), "EventuallyAccounted")["back_to_state"], 3)
        for expected, result in [
            ("SoftStutters", outcome(ACTION, 12)),
            ("SoftStutters", outcome(TEMPORAL)),
            ("SoftStutters", outcome(ACTION.replace("SoftStutters", "Other"))),
            ("SoftStutters", outcome(ACTION.replace("Propose", "Rebind"))),
            ("SoftStutters", outcome(ACTION.replace("generation = 2", "generation = 1"))),
            ("EventuallyAccounted", outcome(ACTION)),
            ("EventuallyAccounted", outcome(TEMPORAL.replace("state 3:", "state 4:"))),
            ("EventuallyAccounted", outcome(TEMPORAL.replace("review = FALSE", "review = TRUE"))),
            (None, outcome("", 0)),
            (None, outcome("Error: TLC threw an unexpected exception.\n", 255)),
        ]:
            with self.assertRaises(ValueError):
                verify(result, expected)

    @patch("check_transition.run")
    def test_wrong_jar_never_runs(self, run):
        with self.assertRaisesRegex(ValueError, "pinned"):
            check(HERE / "FollowUp.cfg")
        run.assert_not_called()
