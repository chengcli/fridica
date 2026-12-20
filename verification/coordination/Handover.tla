---------------------------- MODULE Handover ----------------------------
EXTENDS Naturals, FiniteSets
CONSTANTS CheckGrant, CheckVacancy, ReuseReceipt, RetainPending, CheckVersion

\* The Jira writer stays fixed. During a partition the manager grant moves
\* from the peer to the writer. Both request the same vacant seat at its
\* initial revision. Each installation chose local command ID 1.
Hosts == {"peer", "writer"}
Old == <<"peer", 1>>
New == <<"writer", 1>>
Commands == {Old, New}
Grant(c) == IF c = Old THEN 0 ELSE 1
Empty == [epoch |-> 0, outcome |-> "none"]
Blank == [c \in Commands |-> Empty]
Winners(j) == {c \in Commands : j[c].outcome = "accepted"}
View(g, j) == [epoch |-> g, seats |-> Winners(j),
               version |-> g + Cardinality(Winners(j))]

VARIABLES phase, pending, ledger, wire, received, history, replica, high
vars == <<phase, pending, ledger, wire, received, history, replica, high>>
Epoch == IF phase \in {"rotated", "healed"} THEN 1 ELSE 0
Issued == IF Epoch = 0 THEN {Old} ELSE Commands
Connected == phase \in {"linked", "healed"}
Reachable(c) == c[1] = "writer" \/ Connected
Current == View(Epoch, ledger)

Init ==
    /\ phase = "linked" /\ pending = {Old}
    /\ ledger = Blank /\ wire = Blank /\ received = Blank
    /\ history = {View(0, Blank)} /\ replica = View(0, Blank) /\ high = 0

Disconnect ==
    /\ phase = "linked" /\ phase' = "isolated"
    /\ UNCHANGED <<pending, ledger, wire, received, history, replica, high>>
Rotate ==
    /\ phase = "isolated" /\ phase' = "rotated"
    /\ pending' = pending \cup {New}
    /\ history' = history \cup {View(1, ledger)}
    /\ UNCHANGED <<ledger, wire, received, replica, high>>
Reconnect ==
    /\ phase = "rotated" /\ phase' = "healed"
    /\ UNCHANGED <<pending, ledger, wire, received, history, replica, high>>

\* The first receipt is durable at the decision point. A duplicate must
\* return it before consulting today's manager or vacancy. Requests may
\* arrive in any order, including a delayed copy after acknowledgement.
Decide(c) ==
    [epoch |-> Epoch,
     outcome |-> IF CheckGrant /\ Grant(c) # Epoch THEN "stale"
                 ELSE IF CheckVacancy /\ Winners(ledger) # {} THEN "occupied"
                 ELSE "accepted"]
Process(c) ==
    /\ c \in Issued /\ Reachable(c)
    /\ LET first == ledger[c] = Empty
           reply == IF first \/ ~ReuseReceipt THEN Decide(c) ELSE ledger[c]
       IN /\ ledger' = IF first THEN [ledger EXCEPT ![c] = reply] ELSE ledger
          /\ wire' = [wire EXCEPT ![c] = reply]
          /\ history' = history \cup {View(Epoch, ledger')}
    /\ UNCHANGED <<phase, pending, received, replica, high>>
Acknowledge(c) ==
    /\ c \in pending /\ Reachable(c) /\ wire[c] # Empty
    /\ received' = [received EXCEPT ![c] = wire[c]]
    /\ pending' = pending \ {c}
    /\ UNCHANGED <<phase, ledger, wire, history, replica, high>>

\* Either host may repeatedly restart before the final reliable period.
\* Lose volatile replies, keeping the writer's ledger and both outboxes.
Restart(host) ==
    /\ phase # "healed"
    /\ wire' = [c \in Commands |-> IF host \in {"writer", c[1]} THEN Empty ELSE wire[c]]
    /\ pending' = IF RetainPending THEN pending ELSE {c \in pending : c[1] # host}
    /\ UNCHANGED <<phase, ledger, received, history, replica, high>>

\* The peer can receive old snapshots long after a newer one. high is an
\* observer recording the greatest delivered version, never a protocol input.
Publish(s) ==
    /\ Connected /\ s \in history
    /\ replica' = IF ~CheckVersion \/ s.version > replica.version THEN s ELSE replica
    /\ high' = IF s.version > high THEN s.version ELSE high
    /\ UNCHANGED <<phase, pending, ledger, wire, received, history>>
Next ==
    \/ Disconnect \/ Rotate \/ Reconnect
    \/ \E c \in Commands : Process(c) \/ Acknowledge(c)
    \/ \E h \in Hosts : Restart(h)
    \/ \E s \in history : Publish(s)
Spec ==
    /\ Init /\ [][Next]_vars
    /\ WF_vars(Disconnect) /\ WF_vars(Rotate) /\ WF_vars(Reconnect)
    /\ \A c \in Commands : WF_vars(Process(c)) /\ WF_vars(Acknowledge(c))
    /\ WF_vars(Publish(Current))

AuthorizedAtCommit == \A c \in Winners(ledger) : ledger[c].epoch = Grant(c)
SingleAssignment == Cardinality(Winners(ledger)) <= 1
StableReceipts ==
    \A c \in Commands :
        /\ wire[c] \in {Empty, ledger[c]}
        /\ received[c] \in {Empty, ledger[c]}
RequestsRecoverable == \A c \in Issued : c \in pending \/ received[c] # Empty
MonotoneProjection == replica.version = high /\ replica \in history
Convergence == <>[](phase = "healed" /\ replica = Current /\ pending = {}
                     /\ received = ledger /\ Cardinality(Winners(ledger)) = 1)
=========================================================================
