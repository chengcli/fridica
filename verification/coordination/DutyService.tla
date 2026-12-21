----------------------------- MODULE DutyService -----------------------------
EXTENDS Naturals
CONSTANTS RoundRobin, KeepCursor, PerDuty
VARIABLES pending, cursor
vars == <<pending, cursor>>
Duties == {"A", "B"}

\* Both duties are already due. One atomic service records one private review.
\* Only A can enroll another due instance, strictly after its previous review.
Init == pending = Duties /\ cursor = "A"
ReenrollA ==
    /\ "A" \notin pending
    /\ pending' = pending \cup {"A"}
    /\ UNCHANGED cursor

Serve(d) ==
    /\ d \in pending
    /\ ~RoundRobin \/ cursor = d \/ cursor \notin pending
    /\ pending' = pending \ {d}
    /\ cursor' = IF RoundRobin THEN (IF d = "A" THEN "B" ELSE "A") ELSE cursor
ServeA == Serve("A")
ServeB == Serve("B")
Service == ServeA \/ ServeB

\* Atomic restarts can recur indefinitely. Durable restarts stutter here.
Restart ==
    /\ cursor' = IF KeepCursor THEN cursor ELSE "A"
    /\ UNCHANGED pending
Next == Service \/ ReenrollA \/ Restart
Spec == Init /\ [][Next]_vars /\ WF_vars(Service)
             /\ (PerDuty => (WF_vars(ServeA) /\ WF_vars(ServeB)))

TypeOK == pending \subseteq Duties /\ cursor \in Duties
EachDutyServed == \A d \in Duties : (d \in pending) ~> (d \notin pending)
==============================================================================
