------------------------------ MODULE Dispatch ------------------------------
EXTENDS Naturals
CONSTANT Revalidate, BlindRetry
VARIABLES rev, readAt, journal, applied, sends, stale, crash
Workers == {"a", "b"}
Empty == 2
vars == <<rev, readAt, journal, applied, sends, stale, crash>>

\* One logical command (e.g. one Jira comment), two planners, one gateway.
\* A reassignment or head change increments the locally observed revision.
Init == /\ rev = 0 /\ readAt = [w \in Workers |-> Empty]
        /\ journal = "free" /\ sends = 0 /\ applied = 0
        /\ stale = FALSE /\ crash = 0

Observe(w) ==
    /\ readAt[w] # rev
    /\ readAt' = [readAt EXCEPT ![w] = rev]
    /\ UNCHANGED <<rev, journal, applied, sends, stale, crash>>

Invalidate ==
    /\ rev = 0 /\ rev' = 1
    /\ UNCHANGED <<readAt, journal, applied, sends, stale, crash>>

\* Linearization point for the right to make one remote attempt. A
\* crash after reservation can leave no observable remote operation.
Reserve(w) ==
    /\ readAt[w] # Empty /\ journal = "free" /\ sends < 2
    /\ (~Revalidate \/ readAt[w] = rev)
    /\ journal' = "inflight" /\ sends' = sends + 1
    /\ stale' = (stale \/ readAt[w] # rev)
    /\ UNCHANGED <<rev, readAt, applied, crash>>

\* Three possible worlds: timeout before application, timeout after
\* application, or an acknowledged effect. Applied is invisible on timeout.
Remote ==
    /\ journal = "inflight"
    /\ \/ /\ journal' = "unknown" /\ applied' \in {applied, applied + 1}
       \/ /\ journal' = "confirmed" /\ applied' = applied + 1
    /\ UNCHANGED <<rev, readAt, sends, stale, crash>>

Restart ==
    /\ crash = 0 /\ crash' = 1
    /\ readAt' = [w \in Workers |-> Empty]
    /\ journal' = IF journal = "inflight" THEN "unknown" ELSE journal
    /\ UNCHANGED <<rev, applied, sends, stale>>

\* A matching receipt is positive evidence. Absence is inconclusive.
\* Manual blocks replay; it does not assert that the remote call failed.
Resolve ==
    /\ journal = "unknown"
    /\ journal' \in (IF BlindRetry /\ sends < 2 THEN {"free"}
                     ELSE IF applied > 0 THEN {"confirmed", "manual"} ELSE {"manual"})
    /\ UNCHANGED <<rev, readAt, applied, sends, stale, crash>>

Read == \E w \in Workers : Observe(w)
Send == \E w \in Workers : Reserve(w)
Next == Read \/ Invalidate \/ Send \/ Remote \/ Restart \/ Resolve
Spec == Init /\ [][Next]_vars /\ WF_vars(Read) /\ WF_vars(Send)
        /\ WF_vars(Remote) /\ WF_vars(Resolve)

TypeOK == /\ rev \in 0..1 /\ readAt \in [Workers -> 0..Empty]
          /\ sends \in 0..2 /\ applied \in 0..sends
          /\ crash \in 0..1 /\ stale \in BOOLEAN
          /\ journal \in {"free","inflight","unknown","manual","confirmed"}
FreshReservation == ~stale
AtMostOneApplication == applied <= 1
ConfirmedHasEvidence == journal = "confirmed" => applied > 0
EventualDisposition == <>(journal \in {"confirmed","manual"})
=============================================================================
