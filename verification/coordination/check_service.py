"""Check two-duty service policies and recovery controls using the pinned TLC release."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re

from check import HERE, JAR_HASH
from check_transition import replace_once, run, verify


def cases(config):
    if (config.count("PROPERT") != 1 or
            not config.rstrip().endswith("INVARIANT TypeOK\nPROPERTY EachDutyServed\nCHECK_DEADLOCK FALSE")):
        raise ValueError("expected EachDutyServed as the only temporal property")
    arbitrary = replace_once(config, "RoundRobin = TRUE", "RoundRobin = FALSE")
    yield "global_only", arbitrary, True
    yield "per_duty", replace_once(arbitrary, "PerDuty = FALSE", "PerDuty = TRUE"), False
    yield "round_robin", config, False
    yield "reset_cursor", replace_once(config, "KeepCursor = TRUE", "KeepCursor = FALSE"), True


def starvation(out, reset):
    """Replay the prefix and closing edge. Every state must include pending B."""
    states = re.findall(r'^State (\d+): <(\w+).*>\n/\\ pending = \{("A", )?"B"\}\n'
                        r'/\\ cursor = "([AB])"$', out, re.M)
    back, = re.findall(r"^Back to state (\d+): <(\w+)", out, re.M)
    start = int(back[0]) - 1
    if (not 0 <= start < len(states) or states[0][1:] != ("Initial", '"A", ', "A")
            or [int(s[0]) for s in states] != list(range(1, out.count("State ") + 1))):
        raise ValueError("expected a complete trace with B always pending")
    steps = []
    closing = (back[0], back[1], *states[start][2:])
    for before, (_, action, enrolled, cursor) in zip(states, states[1:] + [closing]):
        active, previous = bool(before[2]), before[3]
        if action == "Serve" and active and previous == "A":
            expected = (False, "B" if reset else "A")
            action = "Serve(A)"
        elif action == "ReenrollA" and not active:
            expected = (True, previous)
        elif action == "Restart" and reset and previous == "B":
            expected = (active, "A")
        else:
            raise ValueError("unexpected service transition")
        if (bool(enrolled), cursor) != expected:
            raise ValueError("wrong pending set or cursor")
        steps.append(action)
    cycle = steps[start:]
    if not {"Serve(A)", "ReenrollA"} <= set(cycle) or ("Restart" in cycle) != reset:
        raise ValueError("missing expected starvation cycle")
    return dict(prefix=steps[:start], cycle=cycle)


def outcome(result, name, fail):
    out = result.stdout
    if "Finished checking temporal properties" not in out:
        raise ValueError(f"{name}: incomplete temporal check\n{out}")
    if not fail:
        return verify(result, None)
    stats = re.findall(r"^(\d+) states generated, (\d+) distinct states found, "
                       r"0 states left on queue\.$", out, re.M)
    if (result.returncode != 13 or len(stats) != 1 or re.findall(r"^Error: (.*)$", out, re.M) != [
            "Temporal properties were violated.", "The following behavior constitutes a counter-example:"]
            or not re.search(r"^Finished in .* at \(.*\)\s*\Z", out, re.M)):
        raise ValueError(f"{name}: unexpected TLC result\n{out}")
    generated, distinct = map(int, stats[0])
    if not 0 < distinct <= generated:
        raise ValueError("invalid exploration counts")
    return dict(generated=generated, distinct=distinct, queued=0, violation="EachDutyServed",
                **starvation(out, name in ("reset_cursor", "reset_per_duty")))


def reset_fairness_cases(model, config):
    """Keep recovery and both guards fixed. Only B can be starved in this ring."""
    reset = replace_once(config, "KeepCursor = TRUE", "KeepCursor = FALSE")
    weak = replace_once(reset, "PerDuty = FALSE", "PerDuty = TRUE")
    strong_b = replace_once(model, "WF_vars(ServeB)", "SF_vars(ServeB)")
    yield "reset_per_duty", model, weak, True
    yield "reset_strong_b", strong_b, weak, False


def verify_parked(result):
    """A durable cursor at B can park while A is pending but disabled."""
    out = result.stdout
    stats = re.findall(r"^(\d+) states generated, (\d+) distinct states found, "
                       r"(\d+) states left on queue\.$", out, re.M)
    errors = re.findall(r"^Error: (.*)$", out, re.M)
    if (result.returncode != 12 or len(stats) != 1 or errors != [
            "Invariant WorkConserving is violated.", "The behavior up to this point is:"]
            or not re.search(r"^Finished in .* at \(.*\)\s*\Z", out, re.M)):
        raise ValueError("unexpected result for idle-slot control\n" + out)
    generated, distinct, queued = map(int, stats[0])
    states = re.findall(r'^State (\d+): <(\w+).*>\n/\\ pending = \{(.*)\}\n'
                        r'/\\ cursor = "([AB])"$', out, re.M)
    if (not 0 < distinct <= generated or not states or states[0][1:] != ("Initial", '"A", "B"', "A")
            or states[-1][2:] != ('"A"', "B")
            or [int(s[0]) for s in states] != list(range(1, out.count("State ") + 1))):
        raise ValueError("expected a complete trace ending on an idle slot")
    return dict(generated=generated, distinct=distinct, queued=queued,
                violation="WorkConserving", actions=[s[1] for s in states[1:]],
                pending=["A"], cursor="B")


def eligibility(jar, model, config):
    # Fairness cannot force a disabled action. Test enablement separately.
    model = replace_once(model, "TypeOK ==", "WorkConserving == (pending # {}) => ENABLED Service\nTypeOK ==")
    safety = replace_once(config, "PROPERTY EachDutyServed", "INVARIANT WorkConserving")
    parked = replace_once(model, r" \/ cursor \notin pending", "")
    reset = replace_once(safety, "KeepCursor = TRUE", "KeepCursor = FALSE")
    # Allow any finite number of cursor-changing resets. A restart that
    # leaves the cursor unchanged is still permitted as stuttering.
    finite = replace_once(model, "Spec == Init", r"Spec == <>[][~Restart]_vars /\ Init")
    return {
        "skipping": verify(run(jar, "DutyService", model, safety), None),
        "parked": verify_parked(run(jar, "DutyService", parked, safety)),
        "reset_safety": verify(run(jar, "DutyService", model, reset), None),
        "finite_resets": outcome(run(jar, "DutyService", finite, reset + "\nPROPERTY EachDutyServed\n"),
                                 "finite_resets", False),
    }


def extension_fixture(module, model, config):
    """Explore safety alone. A decreasing path can end in fair stuttering."""
    if module == "FollowUp":
        spec = r"Spec == Init /\ [][Next]_vars /\ WF_vars(Tick) /\ WF_vars(Sweep)"
        prop = "EventuallyAccounted"
        fair = r"Tick \/ Sweep"
        rank = "(Horizon - now) + (IF swept THEN 0 ELSE 1)"
        bound = "Horizon + 1"
    elif module == "DutyService":
        spec = r"""Spec == Init /\ [][Next]_vars /\ WF_vars(Service)
             /\ (PerDuty => (WF_vars(ServeA) /\ WF_vars(ServeB)))"""
        prop = "EachDutyServed"
        fair = "Service"
        # Disabling the union also disables both individual actions.
        if r"Service == ServeA \/ ServeB" not in model.splitlines():
            raise ValueError("expected the union of both service actions")
        rank = r'(IF "A" \in pending THEN 1 ELSE 0) + (IF "B" \in pending THEN 1 ELSE 0)'
        bound = "2"
    else:
        raise ValueError("unknown fairness obligations")
    if "\n" + spec + "\n\n" not in model:
        raise ValueError("review fairness obligations before checking extensions")
    witness = rf"""Rank == {rank}
FairStep == {fair}
Drainable == /\ Rank \in 0..({bound})
             /\ (ENABLED <<FairStep>>_vars) => ENABLED (Next /\ (Rank' < Rank))"""
    cfg = replace_once(config, "SPECIFICATION Spec", "INIT Init\nNEXT Next")
    return replace_once(model, spec, witness), replace_once(cfg, "PROPERTY " + prop, "INVARIANT Drainable")


def fair_extensions(jar, model, config):
    follow = extension_fixture("FollowUp", (HERE / "FollowUp.tla").read_text(),
                               (HERE / "FollowUp.cfg").read_text())
    results = {"follow_up": verify(run(jar, "FollowUp", *follow), None)}
    for name, variant, _ in cases(config):
        fixture = extension_fixture("DutyService", model, variant)
        results[name] = verify(run(jar, "DutyService", *fixture), None)

    # After A, B stays enabled in the fairness predicate but cannot run.
    broken = replace_once(model, "Next == Service", "Next == ServeA")
    result = run(jar, "DutyService", *extension_fixture("DutyService", broken, config))
    out = result.stdout
    if (result.returncode != 12 or re.findall(r"^Error: (.*)$", out, re.M) != [
            "Invariant Drainable is violated.", "The behavior up to this point is:"]
            or re.findall(r'^State (\d+): <(\w+).*>\n/\\ pending = \{(.*)\}\n'
                          r'/\\ cursor = "([AB])"$', out, re.M) != [
                ("1", "Initial", '"A", "B"', "A"), ("2", "Serve", '"B"', "B")]
            or not re.search(r"^Finished in .* at \(.*\)\s*\Z", out, re.M)):
        raise ValueError("unexpected fair extension control\n" + out)
    results["missing_service_b"] = dict(violation="Drainable", actions=["Serve(A)"])
    return results


def check(jar):
    jar = Path(jar).resolve()
    if sha256(jar.read_bytes()).hexdigest() != JAR_HASH:
        raise ValueError("Expected the pinned TLA+ 1.7.4 JAR. See README.md.")
    model = (HERE / "DutyService.tla").read_text()
    config = (HERE / "DutyService.cfg").read_text()
    report = {name: outcome(run(jar, "DutyService", model, variant), name, fail)
              for name, variant, fail in cases(config)}
    report["reset_fairness"] = {
        name: outcome(run(jar, "DutyService", source, cfg), name, fail)
        for name, source, cfg, fail in reset_fairness_cases(model, config)
    }
    report["eligibility"] = eligibility(jar, model, config)
    report["fair_extensions"] = fair_extensions(jar, model, config)
    return report


SCHEDULE = ("Init", "Service", "Restart", "ReenrollA", "Service")


def observation(state):
    """Whitelist the entire projection before writing any TLA+ literals."""
    if (not isinstance(state, dict) or state.keys() != {"pending", "cursor"}
            or state["pending"] not in ([], ["A"], ["B"], ["A", "B"])
            or state["cursor"] not in ("A", "B")):
        raise ValueError("unknown duty snapshot")
    members = ", ".join(map(json.dumps, state["pending"]))
    return '<<{' + members + '}, ' + json.dumps(state["cursor"]) + '>>'


def replay_module(model, config, states):
    if not isinstance(states, list) or len(states) != len(SCHEDULE):
        raise ValueError("incomplete or extra service observations")
    observations = ", ".join(map(observation, states))
    steps = "\n".join(f"        \\/ (pc = {index} /\\ {action})"
                      for index, action in enumerate(SCHEDULE[1:], start=1))
    end, = re.findall(r"^={4,}$", model, re.M)
    # Every snapshot fixes both variables. There is at most one state per
    # program counter, even when a restart is a stutter in the base model.
    replay = rf"""VARIABLE pc
Observed == <<{observations}>>
ReplayInit == Init /\ pc = 1 /\ vars = Observed[1]
ReplayNext ==
    /\ pc < {len(SCHEDULE)}
    /\
{steps}
    /\ pc' = pc + 1
    /\ vars' = Observed[pc']
"""
    cfg = replace_once(config, "SPECIFICATION Spec", "INIT ReplayInit\nNEXT ReplayNext")
    cfg = replace_once(cfg, "PROPERTY EachDutyServed\n", "")
    return replace_once(model, end, replay + end), cfg


def check_rust(jar):
    from validate import ROOT, cargo

    capture = cargo(ROOT, ["duty_service"], [], capture=True)
    if capture.returncode:
        raise RuntimeError("duty capture failed\n" + capture.stdout[-2000:])
    model = (HERE / "DutyService.tla").read_text()
    config = (HERE / "DutyService.cfg").read_text()
    report = {}
    for line in capture.stdout.splitlines():
        _, marker, data = line.partition("DUTY_TRACE ")
        if not marker:
            continue
        trace = json.loads(data)
        case = trace["case"]
        if case not in ("durable", "reset") or case in report:
            raise ValueError("unexpected duty trace")
        instrumented, cfg = replay_module(model, config, trace["states"])
        checked = verify(run(jar, "DutyService", instrumented, cfg), None)
        length = checked["distinct"]
        expected = len(SCHEDULE) if case == "durable" else SCHEDULE.index("Restart")
        if length != expected:
            raise ValueError(f"{case}: matched {length} observations, expected {expected}")
        report[case] = dict(matched_prefix=length, states=trace["states"],
                            mismatch=None if length == len(SCHEDULE) else SCHEDULE[length])
    if report.keys() != {"durable", "reset"}:
        raise ValueError("missing Rust duty capture")
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("jar", type=Path)
    parser.add_argument("--with-rust", action="store_true", help="also replay SQLite duty captures")
    args = parser.parse_args()
    results = check(args.jar)
    if args.with_rust:
        results["rust_replay"] = check_rust(args.jar)
    print(json.dumps(results, indent=2))
