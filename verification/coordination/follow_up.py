"""Read-only pilot. Emit aggregate counts from retained actor commits, never raw traces."""
import argparse
from collections import Counter
from contextlib import closing
from datetime import datetime, timezone
import json
import math
from pathlib import Path
import sqlite3


# Sensitivity analysis in hours, not a reconstruction of any campaign's SLA.
HOURS = (4.8, 24, 48)


def disposition(trigger, obligations, decision):
    """Classify only the triggering duty. Other work cannot discharge it."""
    ref = trigger["ref"]
    matches = [o for o in obligations if o["id"] == ref]
    if len(matches) != 1 or matches[0]["state"] not in ("open", "deferred"):
        return "unknown", None
    due = matches[0]["due"]
    changes = [x for x in decision["dispositions"] if x["id"] == ref]
    reply = decision["reply"] or {}
    answers = (reply.get("answers", []) if reply.get("send") else []).count(ref)
    answers += sum(h.get("answers", []).count(ref) for h in decision["handoffs"]
                   if h["kind"] == "post")
    if len(changes) + answers > 1:
        return "unknown", None
    if answers:
        return "answer_requested", None
    if not changes:
        return "omitted", None
    change = changes[0]
    if change["state"] == "declined":
        return "declined", None
    if change["state"] == "deferred":
        until = change["until"]
        if all(type(x) in (float, int) and math.isfinite(x) for x in (due, until)) and until > due:
            return "deferred", (due, until)
    return "unknown", None


def audit(db, start, end):
    # A completed actor_commit holds the applied decision even after a repair.
    # Never count retries, triage or inbox observations as extra decisions.
    rows = db.execute("""
        SELECT time,complete,payload_json FROM replay_events
        WHERE kind='actor_commit' AND time>=? AND time<? ORDER BY seq
    """, (start, end))
    turns = Counter()
    due = Counter()
    delays = []
    for at, complete, raw in rows:
        if not complete:
            turns["incomplete"] += 1
            continue
        try:
            event = json.loads(raw)
            request, decision = event["request"], event["decision"]
            trigger = request["trigger"]
            kind = trigger["kind"]
            turns["committed"] += 1
            reply = decision["reply"] or {}
            jobs = bool(event["jobs"])
            if kind == "message" and reply.get("send"):
                turns["message_reply_requested"] += 1
                if not (jobs or decision["asks"] or decision["handoffs"]
                        or decision["worker_control"] or decision["dispositions"]):
                    turns["reply_only_candidates"] += 1
                    # A thread-level timer may concern an entirely different duty.
                    if any(o["kind"] == "ask" and o["state"] in ("open", "deferred")
                           and o["id"] not in reply.get("answers", []) and o["due"] > at
                           for o in request["obligations"]):
                        turns["candidates_with_future_ask"] += 1
            if kind != "obligation_due":
                continue
            status, span = disposition(trigger, request["obligations"], decision)
            due[status] += 1
            if span:
                original, until = span
                delays.append((at - original, until - original))
                turns["deferral_with_job"] += int(jobs)
        except (KeyError, TypeError, ValueError, AttributeError, OverflowError):
            # Keep private payload fragments out of logs even on malformed captures.
            raise ValueError("Unsupported actor commit. Check the schema and retention.") from None
    if not turns["committed"]:
        raise ValueError("No complete actor commits in this window.")

    # Independent per-turn probes. Compare the same accepted checkpoint with
    # the due date visible to that turn. A late turn cannot recover lost time.
    probes = {}
    for hours in HOURS:
        offset = 3600 * hours
        probes[str(hours)] = {
            "already_due_at_commit": sum(age >= offset for age, _ in delays),
            "crosses_review_time": sum(age < offset < span for age, span in delays),
            "within_review_time": sum(age < offset and span <= offset for age, span in delays),
        }
    def utc(ts):
        return datetime.fromtimestamp(ts, timezone.utc).isoformat()

    return {
        "start_utc": utc(start), "end_exclusive_utc": utc(end),
        "turns": {k: turns[k] for k in ("committed", "incomplete", "message_reply_requested",
                                       "reply_only_candidates", "candidates_with_future_ask",
                                       "deferral_with_job")},
        "due_turns": {k: due[k] for k in ("deferred", "declined", "answer_requested",
                                         "omitted", "unknown")},
        "deferred_probes_hours": probes,
    }


def run(path, start, end):
    if not (math.isfinite(start) and math.isfinite(end) and start < end):
        raise ValueError("Supply a nonempty, finite time interval.")
    with closing(sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("PRAGMA query_only=ON")
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("BEGIN")
        return audit(db, start, end)


def instant(value):
    dt = datetime.fromisoformat(value)
    if dt.tzinfo is None:
        raise argparse.ArgumentTypeError("Include a UTC offset or Z.")
    return dt.timestamp()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("state", type=Path, help="authorized Fridica SQLite file")
    parser.add_argument("--start", type=instant, required=True)
    parser.add_argument("--end", type=instant, required=True, help="exclusive ISO 8601 instant")
    args = parser.parse_args()
    try:
        print(json.dumps(run(args.state, args.start, args.end), indent=2))
    except (ValueError, sqlite3.Error) as exc:
        parser.error(str(exc))
