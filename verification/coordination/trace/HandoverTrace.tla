-------------------------- MODULE HandoverTrace --------------------------
EXTENDS Handover

\* The original and duplicate success leave the same visible roster. Keep
\* the pre-state receipt test across the step to distinguish the replies.
VARIABLE replayed
TraceInit == Init /\ replayed = FALSE
TraceStep(edge, cmd) ==
    /\ replayed' = (edge = "ProcessNew" /\ ledger[New] # Empty)
    /\ CASE edge = "Disconnect" -> Disconnect
         [] edge = "Rotate" -> Rotate
         [] edge = "Reconnect" -> Reconnect
         [] edge = "ProcessOld" -> Process(Old)
         [] edge = "ProcessNew" -> Process(New)
         [] OTHER -> FALSE

\* The writer projection begins at revision one with an empty charter.
\* A rejected command leaves it unchanged. Peer outboxes are unobserved.
Snapshot(edge) ==
    LET command == IF edge = "ProcessOld" THEN Old ELSE New
        outcome == CASE edge \in {"Init", "Reconnect"} -> "observed"
                     [] edge = "Disconnect" -> "requested"
                     [] edge = "Rotate" -> "committed"
                     [] OTHER -> IF wire[command].outcome # "accepted" THEN "rejected"
                                 ELSE IF replayed THEN "replayed" ELSE "committed"
    IN <<Current.version + 1, outcome, Epoch, Current.seats # {}, Current.version>>
==========================================================================
