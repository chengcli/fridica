---------------------------- MODULE FollowUp ----------------------------
EXTENDS Naturals
CONSTANTS Horizon, RequireEvidence, CheckGeneration, KeepHorizon
VARIABLES now, checkpoint, generation, proof, retired, review, swept, restarted
vars == <<now, checkpoint, generation, proof, retired, review, swept, restarted>>

\* One enrolled duty. Clock saturation represents all times at or after
\* the owner's horizon. No public actions. swept is an observer only.
Init ==
    /\ now = 0 /\ checkpoint = 0 /\ generation = 1 /\ proof = 0
    /\ retired = FALSE /\ review = FALSE /\ swept = FALSE /\ restarted = FALSE

Tick ==
    /\ now < Horizon /\ now' = now + 1
    /\ UNCHANGED <<checkpoint, generation, proof, retired, review, swept, restarted>>

\* Arbitrary proposals, including changing the plan without a date (0).
\* Silence is stuttering. A bare model claim is never verified evidence.
Propose ==
    /\ ~retired /\ checkpoint' \in {0, now + 1, now + 2}
    /\ UNCHANGED <<now, generation, proof, retired, review, swept, restarted>>
ClaimDone ==
    /\ ~retired /\ ~RequireEvidence /\ retired' = TRUE /\ proof' = 0
    /\ UNCHANGED <<now, checkpoint, generation, review, swept, restarted>>

\* A trusted read can race one rebind. Commit retains the accepted proof.
ReadEvidence ==
    /\ ~retired /\ proof' = generation
    /\ UNCHANGED <<now, checkpoint, generation, retired, review, swept, restarted>>
Rebind ==
    /\ ~retired /\ generation = 1 /\ generation' = 2
    /\ UNCHANGED <<now, checkpoint, proof, retired, review, swept, restarted>>
Commit ==
    /\ ~retired /\ proof # 0 /\ (~CheckGeneration \/ proof = generation)
    /\ retired' = TRUE
    /\ UNCHANGED <<now, checkpoint, generation, proof, review, swept, restarted>>
Restart ==
    /\ ~restarted /\ restarted' = TRUE /\ proof' = IF retired THEN proof ELSE 0
    /\ UNCHANGED <<now, checkpoint, generation, retired, review, swept>>

\* A single durable private flag records that review was raised. An open
\* duty must trigger it on the first due sweep even with a later proposal.
Sweep ==
    /\ ~retired /\ now >= Horizon /\ swept' = TRUE
    /\ review' = (review \/ KeepHorizon \/ checkpoint <= now)
    /\ UNCHANGED <<now, checkpoint, generation, proof, retired, restarted>>
Next == Tick \/ Propose \/ ClaimDone \/ ReadEvidence \/ Rebind \/ Commit \/ Restart \/ Sweep
Spec == Init /\ [][Next]_vars /\ WF_vars(Tick) /\ WF_vars(Sweep)

TypeOK == /\ now \in 0..Horizon /\ checkpoint \in 0..(Horizon + 2)
          /\ generation \in 1..2 /\ proof \in 0..2
          /\ {retired, review, swept, restarted} \subseteq BOOLEAN
NoSilentLoss == retired => proof # 0
CurrentEvidence == (retired /\ proof # 0) => proof = generation
ReviewOnFirstSweep == review = swept
EventuallyAccounted == <>[](retired \/ review)
=========================================================================
