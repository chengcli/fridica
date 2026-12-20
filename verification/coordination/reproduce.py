"""Run the four coordination regressions with the real Rust test fixtures."""
from pathlib import Path
import subprocess


REGRESSIONS = (
    "paused_due_work_reaches_the_parent_once_after_resume_and_restart",
    "obsolete_polls_cannot_commit_success_error_or_backoff",
    "incomplete_reads_preserve_last_good_checkpoint_and_recover",
    "confirmed_reopening_wakes_once_and_invalidates_old_agreement",
)


if __name__ == "__main__":
    result = subprocess.run(
        [
            "cargo", "test", "--locked", "--offline",
            "--test", "watch", "--test", "parent_compatibility",
            "--", "--exact", "--format", "pretty", "--color", "never", *REGRESSIONS,
        ],
        cwd=Path(__file__).resolve().parents[2],
        stdout=subprocess.PIPE,
        text=True,
        check=False,
    )
    print(result.stdout, end="")
    result.check_returncode()
    # libtest exits successfully if a filter matches zero tests.
    for name in REGRESSIONS:
        if f"test {name} ... ok" not in result.stdout.splitlines():
            raise SystemExit(f"Missing coordination regression: {name}")
