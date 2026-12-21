----------------------------- MODULE WatchTrace -----------------------------
EXTENDS WatchWake
CONSTANT Scenario
\* The schedule provides board truth and page coverage, never a verdict.
\* Observe the claim slot independently of the cursor, which resets on Toggle.
VARIABLES serial, outstanding, failures
TraceInit ==
    /\ Init /\ boardOpen = (Scenario = "incomplete")
    /\ serial = 0 /\ outstanding = 0 /\ failures = 0

TraceStep(edge, cmd) ==
    CASE edge = "Start" ->
            /\ Start /\ serial' = serial + 1 /\ outstanding' = serial + 1
            /\ UNCHANGED failures
      [] edge \in {"Pause", "Resume"} ->
            /\ Toggle /\ serial' = 0 /\ UNCHANGED <<outstanding, failures>>
      [] edge = "Reclaim" ->
            \* A second adapter is canceled on entry. Only its durable cursor
            \* survives. The original response is still in flight.
            /\ ~paused /\ poll # Idle /\ epoch # poll /\ serial = 0
            /\ serial' = serial + 1 /\ UNCHANGED <<vars, outstanding, failures>>
      [] edge = "Finish" ->
            LET full == Scenario # "incomplete" \/ cmd # 1
            IN /\ Finish(full) /\ outstanding' = 0 /\ UNCHANGED serial
               /\ failures' = IF ~full /\ poll = epoch THEN failures + 1 ELSE 0
      [] OTHER -> FALSE

Snapshot(edge) ==
    LET saved == due = "open"
        result == CASE edge = "Init" -> "observed"
                    [] edge \in {"Start", "Reclaim"} -> "requested"
                    [] edge = "Finish" /\ ~saved -> "rejected"
                    [] OTHER -> "committed"
    IN <<epoch, result, serial, paused, retired, saved \/ failures > 0,
         IF saved THEN 1 ELSE 0, failures, poll, outstanding>>
=============================================================================
