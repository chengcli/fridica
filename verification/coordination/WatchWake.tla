---------------------------- MODULE WatchWake ----------------------------
EXTENDS Naturals
CONSTANT Fence, CheckCoverage, KeepWake
VARIABLES epoch, paused, poll, boardOpen, retired, due, token, stale, crash
vars == <<epoch, paused, poll, boardOpen, retired, due, token, stale, crash>>
Idle == 3
Init == /\ epoch = 0 /\ paused = FALSE /\ poll = Idle
        /\ boardOpen \in BOOLEAN /\ retired = FALSE
        /\ due = "none" /\ token = "none" /\ stale = FALSE /\ crash = 0

\* One target, one pause/resume cycle. URL and content may look identical
\* after resume. epoch is the spec's ghost counter in the unfenced variant.
Toggle == /\ epoch < 2
          /\ epoch' = epoch + 1 /\ paused' = ~paused
          /\ UNCHANGED <<poll, boardOpen, retired, due, token, stale, crash>>
Start == /\ poll = Idle /\ ~paused /\ due = "none"
         /\ poll' = epoch
         /\ UNCHANGED <<epoch, paused, boardOpen, retired, due, token, stale, crash>>

\* The partial page contains only a Done row, even when an open row
\* exists. Retirement here means stop watching, never close remote Jira.
Finish(full) ==
    LET commit == ~paused /\ (~Fence \/ poll = epoch)
                  /\ (~CheckCoverage \/ full)
    IN /\ poll # Idle /\ poll' = Idle
       /\ stale' = (stale \/ (commit /\ poll # epoch))
       /\ retired' = (commit /\ (~boardOpen \/ ~full))
       /\ due' = IF commit THEN "open" ELSE due
       /\ UNCHANGED <<epoch, paused, boardOpen, token, crash>>

Sweep == /\ due = "open" /\ token = "none"
         /\ token' = "queued"
         /\ UNCHANGED <<epoch, paused, poll, boardOpen, retired, due, stale, crash>>
Claim == /\ token = "queued" /\ (~paused \/ ~KeepWake)
         /\ token' = "claimed"
         /\ UNCHANGED <<epoch, paused, poll, boardOpen, retired, due, stale, crash>>
Settle == /\ token = "claimed"
          /\ token' = IF paused /\ KeepWake THEN "queued" ELSE "spent"
          /\ due' = IF paused THEN due ELSE "handled"
          /\ UNCHANGED <<epoch, paused, poll, boardOpen, retired, stale, crash>>
Restart == /\ crash = 0 /\ crash' = 1 /\ poll' = Idle
           /\ token' = IF token = "claimed" THEN "queued" ELSE token
           /\ UNCHANGED <<epoch, paused, boardOpen, retired, due, stale>>

Next == Toggle \/ Start \/ Finish(TRUE) \/ Finish(FALSE) \/ Sweep \/ Claim \/ Settle \/ Restart
Spec == Init /\ [][Next]_vars
        /\ WF_vars(Start) /\ SF_vars(Finish(TRUE))
        /\ WF_vars(Sweep) /\ WF_vars(Claim) /\ WF_vars(Settle)

TypeOK == /\ epoch \in 0..2 /\ poll \in 0..Idle /\ crash \in 0..1
          /\ due \in {"none","open","handled"}
          /\ token \in {"none","queued","claimed","spent"}
          /\ {paused, boardOpen, retired, stale} \subseteq BOOLEAN
SoundRetirement == retired => ~boardOpen
FreshCommit == ~stale
WakeRecoverable == (due = "open" /\ ~paused) => token # "spent"
EventuallyHandled == (<>[](~paused)) => <>(due = "handled")
=============================================================================
