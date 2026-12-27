"""Own one detached run after the daemon let go of it.

Standard input is the run's lock: it stays held for as long as this process
lives, also while the daemon restarts. The confined command is a child whose
sandbox dies with this process, so nothing is ever left without an owner.
"""
import json
import os
import signal
import subprocess
import sys
import time

request, command = json.loads(sys.argv[1]), sys.argv[2:]
record, state = request["record"], dict(request["state"])
stopped = False


def save(**fields):
    state.update(fields)
    fd = os.open(record + ".tmp", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as output:
        json.dump(state, output)
        output.flush()
        os.fsync(output.fileno())
    os.replace(record + ".tmp", record)


def stop(*_):
    global stopped
    stopped = True


os.setsid()
signal.signal(signal.SIGTERM, stop)
save(state="running", pid=os.getpid())
begun = time.monotonic()
try:
    child = subprocess.Popen(command, stdin=subprocess.DEVNULL, start_new_session=True)
except OSError:
    save(state="not_started")
    sys.exit(1)
end = None
while child.poll() is None:
    if stopped:
        end = "stopped"
    elif time.monotonic() - begun > request["limit"]:
        end = "timed_out"
    if end:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        child.wait()
        break
    time.sleep(0.2)
save(state=end or "exited", exit_code=child.returncode, seconds=round(time.monotonic() - begun, 1))
