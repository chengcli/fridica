-------------------------- MODULE DispatchTrace --------------------------
EXTENDS Dispatch

\* Count journal phase changes separately from the planner's revision.
\* Keep both possibilities for applied after a timeout. A later readback
\* may rule out one of them.
VARIABLE journalVersion
TraceInit == Init /\ journalVersion = 0
TraceStep(edge, cmd) ==
    /\ CASE edge = "Observe" -> Observe("a")
         [] edge = "Reserve" -> Reserve("a")
         [] edge = "Remote" -> Remote
         [] edge = "Restart" -> Restart
         [] edge = "Resolve" -> Resolve
         [] OTHER -> FALSE
    /\ journalVersion' = journalVersion + (IF journal' # journal THEN 1 ELSE 0)

Snapshot(edge) ==
    LET outcome == CASE edge = "Init" -> "observed"
                     [] edge = "Observe" -> "requested"
                     [] edge = "Reserve" -> "committed"
                     [] edge = "Restart" -> "recovered"
                     [] OTHER -> journal
    IN <<journalVersion, outcome, journal, sends>>
==========================================================================
