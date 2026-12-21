------------------------------ MODULE WakeTrace -----------------------------
EXTENDS WatchWake
\* Begin at the reachable cut after a complete open-board poll. The timer
\* fixture creates an equivalent pending obligation directly, without Jira.
TraceInit ==
    /\ epoch = 0 /\ paused = FALSE /\ poll = Idle /\ boardOpen = TRUE /\ retired = FALSE
    /\ due = "open" /\ token = "none" /\ stale = FALSE /\ crash = 0
TraceStep(edge, cmd) ==
    CASE edge \in {"Pause", "Resume"} -> Toggle
      [] edge = "Sweep" -> Sweep
      [] edge = "Park" -> paused /\ token = "queued" /\ ~(ENABLED Claim) /\ UNCHANGED vars
      [] edge = "Restart" -> Restart
      [] edge = "Claim" -> Claim
      [] edge = "Settle" -> Settle
      [] OTHER -> FALSE
Snapshot(edge) ==
    LET result == CASE edge = "Init" -> "observed"
                    [] edge = "Park" -> "idle"
                    [] edge = "Restart" -> "recovered"
                    [] edge = "Claim" -> "claimed"
                    [] OTHER -> "committed"
    IN <<epoch + (IF due = "handled" THEN 1 ELSE 0), result, paused, due, token>>
=============================================================================
