"""Run the bounded models and require one named counterexample per removed guard."""
from hashlib import sha256
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
JAR_HASH = "936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88"
CASES = {
    "Campaign": {
        "CheckManager": "ManagerAtAssignment",
        "CheckHead": "CurrentReviews",
        "CheckVote": "CurrentRuling",
    },
    "WatchWake": {
        "CheckCoverage": "SoundRetirement",
        "Fence": "FreshCommit",
        "KeepWake": "WakeRecoverable",
    },
    "Dispatch": {
        "Revalidate": "FreshReservation",
        "BlindRetry": "AtMostOneApplication",
    },
    "Handover": {
        "CheckGrant": "AuthorizedAtCommit",
        "CheckVacancy": "SingleAssignment",
        "ReuseReceipt": "StableReceipts",
        "RetainPending": "RequestsRecoverable",
        "CheckVersion": "MonotoneProjection",
    },
    "FollowUp": {
        "RequireEvidence": "NoSilentLoss",
        "CheckGeneration": "CurrentEvidence",
        "KeepHorizon": "ReviewOnFirstSweep",
    },
}


def check(jar, module, guard=None, invariant=None):
    config = (HERE / f"{module}.cfg").read_text()
    if guard:
        config, n = re.subn(rf"({guard} = )(TRUE|FALSE)",
                           lambda m: m[1] + ("TRUE" if m[2] == "FALSE" else "FALSE"), config)
        assert n == 1
    with tempfile.TemporaryDirectory() as directory:
        shutil.copy(HERE / f"{module}.tla", directory)
        (Path(directory) / f"{module}.cfg").write_text(config)
        run = subprocess.run(
            ["java", "-XX:+UseParallelGC", "-Xmx512m", "-cp", str(jar), "tlc2.TLC",
             "-workers", "1", "-fp", "0", "-seed", "1", module],
            cwd=directory, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            timeout=90, text=True, check=False,
        )
    out = run.stdout
    if guard:
        if run.returncode == 12 and f"Invariant {invariant} is violated" in out:
            trace = re.findall(r"^State \d+: <(\w+)", out, flags=re.M)
            print(f"{module} flip {guard}: {invariant} violated ({' -> '.join(trace)})")
            return
    elif run.returncode == 0 and "No error has been found" in out:
        stats = re.findall(r"^\d+ states generated, .*$", out, flags=re.M)
        print(f"{module}: {stats[-1]}")
        return
    raise SystemExit(out)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: python3 check.py /path/to/tla2tools.jar")
    jar = Path(sys.argv[1]).resolve()
    if sha256(jar.read_bytes()).hexdigest() != JAR_HASH:
        raise SystemExit("Expected the pinned TLA+ 1.7.4 JAR. See README.md.")
    for name, variants in CASES.items():
        check(jar, name)
        for switch, expected in variants.items():
            check(jar, name, switch, expected)
