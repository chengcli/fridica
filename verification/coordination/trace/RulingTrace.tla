----------------------------- MODULE RulingTrace ----------------------------
EXTENDS Naturals
\* Campaign.Revise alone cannot express confirmed closure vs disappearance.
\* One unchanged proposal, one old vote and two open generations. The same
\* agreement is supplied on both later reads, with no new PI response.
VARIABLES generation, closed, basis, asks, reports
TraceInit ==
    /\ generation = 0 /\ closed = FALSE /\ basis = 0 /\ asks = 0 /\ reports = 0
TraceStep(edge, cmd) ==
    /\ reports' = reports + 1
    /\ CASE edge = "Agree" ->
                /\ generation = 0 /\ generation' = 1 /\ basis' = 1
                /\ asks' = asks + 1 /\ UNCHANGED closed
         [] edge = "Missing" -> UNCHANGED <<generation, closed, basis, asks>>
         [] edge = "Close" ->
                /\ ~closed /\ closed' = TRUE /\ UNCHANGED <<generation, basis, asks>>
         [] edge \in {"Reopen","Repeat"} ->
                /\ generation' = IF closed THEN generation + 1 ELSE generation
                /\ asks' = IF closed THEN asks + 1 ELSE asks
                /\ closed' = FALSE /\ UNCHANGED basis
         [] OTHER -> FALSE
Snapshot(edge) ==
    LET result == IF edge = "Init" THEN "observed" ELSE "committed"
        vote == IF basis = 0 THEN "none" ELSE IF basis = generation THEN "agree" ELSE "review"
    IN <<generation, result, closed, vote, asks, reports>>
=============================================================================
