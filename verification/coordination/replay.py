"""Schema v1 and finite-prefix TLC replay for the synthetic Rust fixtures."""
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
# Fixed scripts describe inputs and correlation, never the expected results.
# They are independent of the captured length, so a prefix cannot certify itself.
SCRIPTS = {
    "late": ("watch", "Init Start Pause Resume Finish", [0, 1, 2, 3, 1]),
    "overlap": ("watch", "Init Start Pause Resume Reclaim Finish", [0, 1, 2, 3, 4, 1]),
    "incomplete": ("watch", "Init Start Finish Start Finish", [0, 1, 1, 2, 2]),
    "wake": ("wake", "Init Pause Sweep Park Resume Restart Claim Settle", [0, 2, 1, 1, 3, 4, 1, 1]),
    "ruling": ("ruling", "Init Agree Missing Close Reopen Repeat", range(6)),
    "campaign": ("campaign", "Init Offer Assign Accept1 Accept2 Accept3 Review1 Review2 Review3 RunCUDA Agree Decide",
                 [0, 1, *range(1, 11)]),
    "dispatch": ("dispatch", "Init Observe Reserve Remote Restart Resolve", [0, 1, 1, 1, 1, 1]),
    "handover": ("handover", "Init Disconnect Rotate Reconnect ProcessOld ProcessNew ProcessNew", [0, 1, 2, 1, 1, 3, 3]),
}
# Field order is the tuple order of each TLA+ Snapshot, after revision and outcome.
# Integer limits are supported observation bounds, not verdicts. Never accept
# arbitrary strings, identifiers or extra payloads into TLC or the report.
SCHEMA = {
    "watch": dict(sequence=2, paused=bool, retired=bool, checkpoint=bool,
                  reports=2, failures=2, claim=3, claim_seq=2),
    "wake": dict(paused=bool, due=("none", "open", "handled"), token=("none", "queued", "claimed", "spent")),
    "ruling": dict(closed=bool, vote=("none", "agree", "review"), asks=5, reports=5),
    "campaign": dict(assigned=bool, accepted=3, reviewed=3, cuda=bool, agreed=bool, ready=bool, decided=bool),
    "dispatch": dict(journal=("free", "inflight", "unknown", "confirmed", "manual"), sends=2),
    "handover": dict(epoch=1, assigned=bool, version=2),
}
MAX_REVISION = dict(watch=2, wake=3, ruling=2, campaign=13, dispatch=3, handover=3)
OUTCOMES = ("observed", "requested", "committed", "rejected", "recovered", "idle", "claimed",
            "replayed", "unknown", "confirmed", "manual")
EVENT_KEYS = {"seq", "id", "cause", "object", "command", "action", "revision", "outcome", "state"}


def allowed(value, domain):
    if domain is bool:
        return type(value) is bool
    if type(domain) is int:
        return type(value) is int and 0 <= value <= domain
    return isinstance(value, str) and value in domain


def validate(trace):
    """An incomplete, unrecognized or out-of-bounds trace cannot be evidence."""
    if (not isinstance(trace, dict) or trace.keys() != {"version", "case", "events"}
            or type(trace["version"]) is not int or trace["version"] != 1
            or not isinstance(trace["case"], str) or trace["case"] not in SCRIPTS):
        raise ValueError("unsupported trace schema or schedule")
    case = trace["case"]
    obj, actions, commands = SCRIPTS[case]
    events = trace["events"]
    if not isinstance(events, list) or len(events) != len(commands):
        raise ValueError("incomplete or extra events")
    for index, (row, action, cmd) in enumerate(zip(events, actions.split(), commands, strict=True)):
        if (not isinstance(row, dict) or row.keys() != EVENT_KEYS
                or type(row["seq"]) is not int or row["seq"] != index
                or row["id"] != f"{case}/{index}"
                or row["cause"] != (f"{case}/{index - 1}" if index else None)
                or row["object"] != obj or row["action"] != action
                or type(row["command"]) is not int or row["command"] != cmd):
            raise ValueError("event identity, order or correlation missing")
        state = row["state"]
        if (not allowed(row["revision"], MAX_REVISION[obj]) or row["outcome"] not in OUTCOMES
                or not isinstance(state, dict) or state.keys() != SCHEMA[obj].keys()
                or not all(allowed(state[k], domain) for k, domain in SCHEMA[obj].items())):
            raise ValueError("unsupported fields, types or bounds")
    return obj


def projection(row):
    return {"revision": row["revision"], "outcome": row["outcome"],
            **{k: row["state"][k] for k in SCHEMA[row["object"]]}}


def render(row):
    def literal(value):
        return str(value).upper() if type(value) is bool else json.dumps(value)
    values = ", ".join(map(literal, projection(row).values()))
    return f'    [edge |-> "{row["action"]}", command |-> {row["command"]}, observation |-> <<{values}>>]'


def prepare(directory, obj, trace):
    module = obj.capitalize() + "Trace"
    shutil.copy(HERE / "trace" / f"{module}.tla", directory)
    config = "INIT ReplayInit\nNEXT ReplayNext\nCHECK_DEADLOCK FALSE\n"
    if obj != "ruling":
        base = "WatchWake" if obj in ("watch", "wake") else obj.capitalize()
        shutil.copy(HERE / f"{base}.tla", directory)
        # Share the protected constants and safety invariants. Infinite-run
        # fairness properties do not apply to a finite observation prefix.
        for line in (HERE / f"{base}.cfg").read_text().splitlines():
            if line.startswith(("CONSTANTS", "    ", "INVARIANTS")):
                config += line + "\n"
    if obj == "watch":
        config += f'CONSTANT Scenario = "{trace["case"]}"\n'
    template = (HERE / "trace/Replay.tla.in").read_text()
    rows = ",\n".join(map(render, trace["events"]))
    (directory / "Replay.tla").write_text(template.replace("@MAPPING@", module).replace("@ROWS@", rows))
    (directory / "Replay.cfg").write_text(config)


def compare(events, dump, count):
    """Each TLC dump row is reachable via an already matched prefix."""
    parts = re.split(r"^State (\d+):\s*$", dump, flags=re.M)
    if not count or list(map(int, parts[1::2])) != list(range(1, count + 1)):
        raise ValueError("incomplete TLC state dump")
    fields = tuple(projection(events[0]))
    choices = [[] for _ in events]
    depth = 0
    for block in parts[2::2]:
        pc = re.search(r"^/\\ pc = (\d+)$", block, re.M)
        seen = re.search(r"^/\\ seen = <<([^<>]+)>>", block, re.M)
        if not pc or not seen or not 1 <= int(pc[1]) <= min(depth + 1, len(events)):
            raise ValueError("invalid TLC state dump")
        depth = max(depth, int(pc[1]))
        values = json.loads("[" + seen[1].replace("TRUE", "true").replace("FALSE", "false") + "]")
        candidate = dict(zip(fields, values, strict=True))
        obj = events[0]["object"]
        if not all(allowed(candidate[k], domain) for k, domain in
                   dict(revision=MAX_REVISION[obj], outcome=OUTCOMES, **SCHEMA[obj]).items()):
            raise ValueError("unsupported model projection")
        permitted = choices[int(pc[1]) - 1]
        if candidate not in permitted:
            permitted.append(candidate)
    for i, (row, permitted) in enumerate(zip(events, choices, strict=True)):
        observed = projection(row)
        if observed not in permitted:
            if depth > i + 1:
                raise ValueError("TLC advanced past a mismatched prefix")
            return {"status": "mismatch", "index": i, "action": row["action"],
                    "prefix": events[:i+1], "observed": observed, "permitted": permitted}
    return {"status": "match", "consumed": len(events), "states": count}


def replay(jar, trace):
    try:
        obj = validate(trace)
    except ValueError as error:
        return {"status": "inconclusive", "reason": str(error)}
    try:
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            prepare(directory, obj, trace)
            proc = subprocess.run(
                ["java", "-XX:+UseParallelGC", "-Xmx512m", "-cp", str(jar.resolve()), "tlc2.TLC",
                 "-workers", "1", "-fp", "0", "-seed", "1", "-dump", "graph", "Replay"],
                cwd=temp, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=90, text=True,
            )
            stats = re.search(r"(\d+) distinct states found, 0 states left on queue", proc.stdout)
            if proc.returncode or "No error has been found" not in proc.stdout or not stats:
                return {"status": "inconclusive", "reason": "TLC did not finish successfully", "exit": proc.returncode}
            return compare(trace["events"], (directory / "graph.dump").read_text(), int(stats[1]))
    except subprocess.TimeoutExpired:
        return {"status": "inconclusive", "reason": "TLC timeout"}
    except (OSError, ValueError):
        return {"status": "inconclusive", "reason": "unavailable tool or invalid TLC output"}
