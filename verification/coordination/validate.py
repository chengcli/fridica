"""Run #212 against a checkout. The mutants exist only in a temporary source tree."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from time import monotonic

from check import CASES, JAR_HASH
from replay import HERE, SCRIPTS, projection, replay, validate
from reproduce import REGRESSIONS

ROOT = HERE.parents[1]
WATCH = Path("src/watch/mod.rs")
GUARD = "Ok(cursor(&current)?.accepts(claim, true).then_some(current))"
# Keep the target, thread and active-control checks. The second fault even
# keeps the nonzero sequence comparison. Only overlap can expose that fault.
MUTANTS = {
    "no_claim": "let _ = claim;\n        Ok(Some(current))",
    "no_generation": "Ok((claim.sequence != 0 && cursor(&current)?.sequence == claim.sequence).then_some(current))",
}
WATCH_ASSERTION = "obsolete_polls_cannot_commit_success_error_or_backoff"


class UnexpectedVerdict(ValueError):
    """A completed experiment contradicted an acceptance criterion."""


def require(condition, message):
    if not condition:
        raise ValueError(message)


def cargo(directory, suites, tests, capture=False):
    args = ["cargo", "test", "--locked", "--offline"]
    for suite in suites:
        args += ["--test", suite]
    args += ["--", "--exact", "--color", "never", "--format", "pretty", "--test-threads=1"]
    if capture:
        args.append("--nocapture")
    # Cargo also links the daemon for integration tests. Isolate those binaries
    # so a developer can never accidentally run a mutant from target/debug.
    target = ROOT / "target/coordination/build"
    # The temporary sources and the checkout share package identity. Returning
    # to an older mtime can otherwise reuse the last mutant as the baseline.
    # build.rs tracks this variable, leaving dependency builds reusable.
    build_id = "coordination-" + sha256((directory / WATCH).read_bytes()).hexdigest()
    return subprocess.run(args + list(tests), cwd=directory, timeout=1200, text=True,
                          env=dict(os.environ, CARGO_TARGET_DIR=str(target),
                                   FRIDICA_BUILD_ID=build_id,
                                   CARGO_PROFILE_TEST_DEBUG="0", CARGO_INCREMENTAL="0"),
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT)


def capture(directory, names):
    suites = ["watch", "coordination", "parent_compatibility"] if directory == ROOT else ["watch"]
    proc = cargo(directory, suites, ["trace_" + name for name in names], capture=True)
    require(proc.returncode == 0, "Rust capture failed")
    result = {}
    for line in proc.stdout.splitlines():
        _, marker, payload = line.partition("COORDINATION_TRACE ")
        if marker:
            trace = json.loads(payload)
            validate(trace)
            name = trace["case"]
            require(name in names and name not in result, "unexpected or duplicate capture")
            result[name] = trace
    require(result.keys() == set(names), "missing required Rust capture")
    return result


def existing_assertions(directory, tests):
    suites = ["watch", "parent_compatibility"] if directory == ROOT else ["watch"]
    proc = cargo(directory, suites, tests)
    if proc.returncode == 0:
        require(all(f"test {name} ... ok" in proc.stdout.splitlines() for name in tests),
                "missing Rust assertion")
        return "passed"
    # A compiler error or unrelated assertion must never count as detection.
    if (directory != ROOT and proc.returncode == 101
            and f"test {WATCH_ASSERTION} ... FAILED" in proc.stdout
            and "assertion failed: watcher.pass(&mut h.schedule).await.unwrap().is_empty()" in proc.stdout):
        return "detected"
    raise ValueError("Rust regression failed unexpectedly")


def measure(report, jar, label, trace, expected):
    start = monotonic()
    result = replay(jar, trace)
    result.update(elapsed_ms=round(1000 * (monotonic() - start)), expected=expected)
    report["runs"][label] = result
    print(f'{label}: {result["status"]} ({result["elapsed_ms"]} ms)', flush=True)
    if result["status"] != expected:
        error = ValueError if result["status"] == "inconclusive" else UnexpectedVerdict
        raise error(f"unexpected replay verdict for {label}")
    return result


def run(report, jar):
    require(report["tlc"]["sha256"] == JAR_HASH, "unexpected TLA+ tools JAR")
    report["stage"] = "bounded models"
    subprocess.run([sys.executable, "-u", str(HERE / "check.py"), str(jar)], check=True, timeout=1600)
    report["model_checks"] = {"passed": len(CASES), "detected": sum(map(len, CASES.values()))}
    report["stage"] = "Rust regressions"
    print("Checking original Rust assertions", flush=True)
    existing_assertions(ROOT, REGRESSIONS)
    report["rust"] = {test: "passed" for test in REGRESSIONS}
    report["stage"] = "Rust captures"
    traces = capture(ROOT, SCRIPTS)
    report["corpus"] = {"traces": len(traces), "events": sum(len(t["events"]) for t in traces.values())}
    for name, trace in traces.items():
        report["stage"] = name
        measure(report, jar, name, trace, "match")
    report["stage"] = "truncated"
    truncated = {**traces["late"], "events": traces["late"]["events"][:-1]}
    control = measure(report, jar, "truncated", truncated, "inconclusive")
    require(control.get("reason") == "incomplete or extra events", "truncated trace failed for wrong reason")

    report["stage"] = "mutation setup"
    source = (ROOT / WATCH).read_text()
    require(source.count(GUARD) == 1, "watch guard changed; review mutation site")
    with tempfile.TemporaryDirectory() as temp:
        tree = Path(temp)
        for name in ("Cargo.toml", "Cargo.lock", "build.rs"):
            shutil.copy(ROOT / name, tree)
        for name in ("src", "assets", "tests"):
            shutil.copytree(ROOT / name, tree / name)
        for fault, replacement in MUTANTS.items():
            report["stage"] = fault
            print(f"Testing implementation mutation {fault}", flush=True)
            mutated = source.replace(GUARD, replacement)
            (tree / WATCH).write_text(mutated)
            data = report["mutations"][fault] = {"watch_sha256": sha256(mutated.encode()).hexdigest()}
            cases = capture(tree, ["late", "overlap"])
            data["rust_assertion"] = existing_assertions(tree, [WATCH_ASSERTION])
            if fault == "no_claim" and data["rust_assertion"] != "detected":
                raise UnexpectedVerdict("Rust assertion missed the claim bypass")
            for name, trace in cases.items():
                expected = "match" if (fault, name) == ("no_generation", "late") else "mismatch"
                events = trace["events"]
                require(events[:-1] == traces[name]["events"][:-1], "mutation changed the schedule")
                result = measure(report, jar, f"{fault}/{name}", trace, expected)
                if expected == "mismatch":
                    if not (result["index"] == len(events) - 1 and result["action"] == "Finish"
                            and result["observed"]["outcome"] == "committed"
                            and result["observed"]["reports"] == 1 and result["observed"]["retired"]
                            and result["permitted"] == [projection(traces[name]["events"][-1])]):
                        raise UnexpectedVerdict("wrong mutation counterexample")
                    result["verified_counterexample"] = True
    # Exercise the same mutant-to-original transition that a warm rerun sees.
    report["stage"] = "restore original"
    original = capture(ROOT, ["late", "overlap"])
    if any(value != traces[name] for name, value in original.items()):
        raise UnexpectedVerdict("original watch captures changed after the mutation builds")
    report["original_recaptured"] = True
    report["stage"] = "complete"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("jar", type=Path)
    parser.add_argument("--report", type=Path, default=ROOT / "target/coordination/report.json")
    args = parser.parse_args()
    report = {"version": 1, "stage": "setup", "runs": {}, "mutations": {}, "status": "inconclusive"}
    try:
        sources = [*HERE.glob("*.tla"), *HERE.glob("*.cfg"), *HERE.glob("trace/*.tla*"),
                   HERE / "check.py", HERE / "replay.py", HERE / "validate.py",
                   ROOT / WATCH, ROOT / "Cargo.lock", ROOT / "tests/watch.rs",
                   ROOT / "tests/parent_compatibility.rs", ROOT / "tests/coordination.rs",
                   *ROOT.glob("tests/support/*trace*.rs")]
        report["files"] = {str(f.relative_to(ROOT)): sha256(f.read_bytes()).hexdigest() for f in sorted(sources)}
        report["tlc"] = {"release": "1.7.4", "sha256": sha256(args.jar.read_bytes()).hexdigest()}
        report["commit"] = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        run(report, args.jar.resolve())
        report["status"] = "passed"
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        # No exception text, child output, paths or unvalidated captures go
        # in artifacts. Only diagnosed fixed errors are safe on the console.
        report["failure"] = type(error).__name__
        if isinstance(error, UnexpectedVerdict):
            report["status"] = "failed"
        print(f'Failed during {report["stage"]}: {error}', file=sys.stderr)
    finally:
        runs = report["runs"]
        report["metrics"] = {
            "inconclusive": sum(r["status"] == "inconclusive" for r in runs.values()),
            "replay_ms": sum(r["elapsed_ms"] for r in runs.values()),
            "detected": [k for k, r in runs.items() if r.get("verified_counterexample")],
            "missed": [k for k, r in runs.items() if "/" in k and r["status"] == "match"],
        }
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(report, sort_keys=True, indent=2) + "\n")
        print(f'Report: {args.report}', flush=True)
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
