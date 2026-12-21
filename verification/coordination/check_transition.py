"""Check advisory steps in FollowUp and Dispatch. Isolate sweep fairness in FollowUp."""
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from check import HERE, JAR_HASH


def replace_once(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"expected exactly one {old!r}")
    return text.replace(old, new)


def generate_monitor(model, soft_actions, advisory_variables):
    """Instrument a flat module with one VARIABLES line, vars tuple and Next disjunction."""
    def names(items):
        items = (items,) if isinstance(items, str) else tuple(items)
        if (not items or any(not isinstance(s, str) or not re.fullmatch(r"[A-Za-z]\w*", s, re.ASCII)
                             for s in items) or len(set(items)) != len(items)):
            raise ValueError("expected distinct TLA+ identifiers")
        return items

    declaration, = re.findall(r"^VARIABLES (.*)$", model, re.M)
    variables = names(declaration.split(", "))
    actions, = re.findall(r"^Next == (.*)$", model, re.M)
    branches = names(actions.split(r" \/ "))
    soft = names(soft_actions)
    advisory = names(advisory_variables)
    if (f"vars == <<{declaration}>>" not in model.splitlines()
            or not set(advisory) < set(variables) or not set(soft) <= set(branches)
            or re.search(r"^(Hard|SoftStutters) ==", model, re.M)):
        raise ValueError("invalid state or action partition")
    hard = ", ".join(v for v in variables if v not in advisory)
    condition = soft[0] if len(soft) == 1 else "(" + r" \/ ".join(sorted(soft)) + ")"
    monitor = f"Hard == <<{hard}>>\nSoftStutters == [][{condition} => UNCHANGED Hard]_vars\n"
    end, = re.findall(r"^={4,}$", model, re.M)
    return replace_once(model, end, monitor + end)


def cases(model, config):
    # TLC reports liveness failures without naming the temporal property.
    # Require the intended original checks before attributing a counterexample.
    checks = ("INVARIANTS TypeOK NoSilentLoss CurrentEvidence ReviewOnFirstSweep\n"
              "PROPERTY EventuallyAccounted\nCHECK_DEADLOCK FALSE")
    if (not config.rstrip().endswith(checks) or config.count("PROPERT") != 1
            or r"EventuallyAccounted == <>[](retired \/ review)" not in model.splitlines()
            or r"Spec == Init /\ [][Next]_vars /\ WF_vars(Tick) /\ WF_vars(Sweep)"
            not in model.splitlines()):
        raise ValueError("unexpected FollowUp checks")
    monitored = generate_monitor(model, ["Propose"], ["checkpoint"])
    checked = config + "\nPROPERTY SoftStutters\n"
    # Add a generation write to Propose only. All original choices remain.
    hard, = re.findall(r"^Hard == (.*)$", monitored, re.M)
    frame = f"UNCHANGED {hard}"
    altered = r"generation' \in {generation, 2} /\ " + replace_once(frame, "generation, ", "")
    mutant = replace_once(monitored, frame, altered)
    unfair = replace_once(monitored, r" /\ WF_vars(Sweep)", "")
    safety = replace_once(checked, "PROPERTY EventuallyAccounted\n", "")
    yield "protected", monitored, checked, None
    yield "generation_original_checks", mutant, config, None
    yield "generation_monitored", mutant, checked, "SoftStutters"
    yield "unfair_safety", unfair, safety, None
    yield "unfair_liveness", unfair, checked, "EventuallyAccounted"


def run(jar, module, model, config):
    with tempfile.TemporaryDirectory() as directory:
        (Path(directory) / f"{module}.tla").write_text(model)
        (Path(directory) / f"{module}.cfg").write_text(config)
        return subprocess.run(
            ["java", "-XX:+UseParallelGC", "-Xmx512m", "-cp", str(jar), "tlc2.TLC",
             "-workers", "1", "-fp", "0", "-seed", "1", module],
            cwd=directory, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            timeout=90, text=True, check=False,
        )


ERRORS = {
    None: [],
    "SoftStutters": ["Action property SoftStutters is violated.",
                     "The behavior up to this point is:"],
    "EventuallyAccounted": ["Temporal properties were violated.",
                            "The following behavior constitutes a counter-example:"],
}


def verify(result, expected):
    out = result.stdout
    stats = re.findall(r"^(\d+) states generated, (\d+) distinct states found, "
                       r"(\d+) states left on queue\.$", out, re.M)
    # TLC 1.7.4 uses exit 13 for both action and temporal property violations.
    if (result.returncode != (13 if expected else 0) or len(stats) != 1
            or re.findall(r"^Error: (.*)$", out, re.M) != ERRORS[expected]
            or not re.search(r"^Finished in .* at \(.*\)\s*\Z", out, re.M)):
        raise ValueError(f"unexpected TLC outcome for {expected or 'protected checks'}:\n{out}")
    generated, distinct, queued = map(int, stats[0])
    if not 0 < distinct <= generated or (queued and expected != "SoftStutters"):
        raise ValueError("incomplete exploration")
    report = dict(generated=generated, distinct=distinct, queued=queued, violation=expected)
    if expected is None:
        if "Model checking completed. No error has been found." not in out:
            raise ValueError("missing TLC success")
        return report
    states = re.findall(r"^State (\d+): <(\w+).*>\n((?:/\\ .*\n)+)", out, re.M)
    if [int(i) for i, _, _ in states] != list(range(1, len(states) + 1)):
        raise ValueError("incomplete counterexample")
    actions = [action for _, action, _ in states]
    report["actions"] = actions[1:]
    if expected == "SoftStutters":
        generations = re.findall(r"^/\\ generation = (\d+)$", out, re.M)
        if actions != ["Initial", "Propose"] or generations != ["1", "2"]:
            raise ValueError("expected a proposal changing generation from 1 to 2")
    else:
        # An actual infinite suffix at the deadline, with neither outcome.
        back = re.findall(r"^Back to state (\d+): <(\w+)", out, re.M)
        if (len(back) != 1 or not 1 <= int(back[0][0]) <= len(states)
                or actions[0] != "Initial" or "Tick" not in actions):
            raise ValueError("missing liveness cycle")
        start = int(back[0][0])
        for _, _, body in states[start - 1:]:
            if any(f"/\\ {field}\n" not in body for field in
                   ("now = 2", "retired = FALSE", "review = FALSE")):
                raise ValueError("expected an unresolved cycle at the deadline")
        report.update(back_to_state=start, closing_action=back[0][1])
    return report


def check(jar):
    jar = Path(jar).resolve()
    if sha256(jar.read_bytes()).hexdigest() != JAR_HASH:
        raise ValueError("Expected the pinned TLA+ 1.7.4 JAR. See README.md.")
    variants = cases((HERE / "FollowUp.tla").read_text(), (HERE / "FollowUp.cfg").read_text())
    report = {name: verify(run(jar, "FollowUp", model, config), expected)
              for name, model, config, expected in variants}
    model = generate_monitor((HERE / "Dispatch.tla").read_text(), ["Read"], ["readAt"])
    config = (HERE / "Dispatch.cfg").read_text() + "\nPROPERTY SoftStutters\n"
    report["dispatch_protected"] = verify(run(jar, "Dispatch", model, config), None)
    return report


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: python3 check_transition.py /path/to/tla2tools.jar")
    print(json.dumps(check(sys.argv[1]), indent=2))
