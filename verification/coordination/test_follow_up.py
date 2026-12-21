"""Synthetic fixtures only. No daemon, credentials or user files."""
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

from follow_up import run


def turn(kind="obligation_due", **changes):
    decision = dict(reply=None, asks=[], dispositions=[], handoffs=[], worker_control=[])
    decision.update(changes)
    return dict(request=dict(trigger=dict(kind=kind, ref="a"),
                             obligations=[dict(id="a", state="open", kind="ask", due=100)]),
                decision=decision, jobs=[], summary="private content")


class FollowUpTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "test #1.sqlite3"
        with closing(sqlite3.connect(self.path)) as db:
            db.execute("CREATE TABLE replay_events(seq INTEGER PRIMARY KEY, time, kind, complete, payload_json)")

    def add(self, event, at=100, kind="actor_commit", complete=1):
        with closing(sqlite3.connect(self.path)) as db:
            db.execute("INSERT INTO replay_events VALUES(NULL,?,?,?,?)",
                       (at, kind, complete, json.dumps(event)))
            db.commit()

    def test_duty_identity_and_ambiguous_evidence(self):
        self.add(turn(asks=[dict(due=200)], dispositions=[dict(id="b", state="declined")]))
        self.add(turn(reply=dict(send=False, answers=["a"])))
        self.add(turn(handoffs=[dict(kind="post", answers=["a"])]))
        self.add(turn(dispositions=[dict(id="a", state="declined")]))
        self.add(turn(dispositions=[dict(id="a", state="declined")],
                      reply=dict(send=True, answers=["a"])))
        self.add(turn(dispositions=[dict(id="a", state="deferred", until=99)]))
        event = turn()
        event["request"]["obligations"] = []
        self.add(event)
        self.assertEqual(run(self.path, 100, 200)["due_turns"],
                         dict(omitted=2, declined=1, deferred=0, answer_requested=1, unknown=3))

    def test_same_proposals_different_horizons(self):
        for at, hours in [(100, 24), (120, 25), (86500, 26)]:
            event = turn(dispositions=[dict(id="a", state="deferred", until=100 + hours * 3600)])
            event["jobs"] = [dict(brief="private job")]
            self.add(event, at)
        report = run(self.path, 100, 90000)
        self.assertEqual(report["turns"]["deferral_with_job"], 3)
        self.assertEqual(report["deferred_probes_hours"]["24"],
                         dict(already_due_at_commit=1, crosses_review_time=1, within_review_time=1))
        self.assertEqual(report["deferred_probes_hours"]["48"]["within_review_time"], 3)

    def test_reply_is_a_candidate_even_when_an_unrelated_ask_exists(self):
        event = turn("message", reply=dict(send=True, answers=["a"]))
        self.add(event)
        event["request"]["obligations"].append(dict(id="b", kind="ask", state="deferred", due=250))
        self.add(event)
        event["decision"]["asks"] = [dict(due=270)]
        self.add(event)
        self.add({}, complete=0)
        self.add({}, kind="parent_call")
        self.add({}, at=200)
        before = self.path.read_bytes()
        report = run(self.path, 100, 200)
        self.assertEqual(self.path.read_bytes(), before)
        self.assertNotIn("private", json.dumps(report))
        self.assertEqual(report["turns"], dict(committed=3, incomplete=1, message_reply_requested=3,
                                               reply_only_candidates=2, candidates_with_future_ask=1,
                                               deferral_with_job=0))

    def test_missing_and_invalid_evidence_fail_closed(self):
        with self.assertRaises(sqlite3.OperationalError):
            run(self.path.with_suffix(".absent"), 100, 200)
        self.assertFalse(self.path.with_suffix(".absent").exists())
        with self.assertRaisesRegex(ValueError, "No complete"):
            run(self.path, 100, 200)
        self.add({"private": "sensitive data"})
        with self.assertRaisesRegex(ValueError, "Unsupported") as caught:
            run(self.path, 100, 200)
        self.assertNotIn("private", str(caught.exception))
