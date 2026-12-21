-------------------------- MODULE CampaignTrace --------------------------
EXTENDS Campaign, FiniteSets

TraceInit == Init
TraceStep(edge, cmd) ==
    CASE edge = "Offer" -> Offer
      [] edge = "Assign" -> Assign
      [] edge \in {"Accept1", "Accept2", "Accept3"} -> Accept(cmd - 1)
      [] edge \in {"Review1", "Review2", "Review3"} -> Review(cmd - 4)
      [] edge = "RunCUDA" -> RunCUDA
      [] edge = "Agree" -> Agree
      [] edge = "Decide" -> Decide
      [] OTHER -> FALSE

\* One charter, one head and one proposal. The whole-roster transaction
\* appends one row per seat. Each later command adds one decision row.
Snapshot(edge) ==
    LET reviewed == Cardinality({s \in Seats : reviews[s] = head})
        agreed == vote = proposal
        ready == accepted = Seats /\ OnHead /\ agreed
        revision == 1 + (IF assigned THEN Cardinality(Seats) ELSE 0)
                      + Cardinality(accepted) + reviewed
                      + (IF cuda = head THEN 1 ELSE 0)
                      + (IF agreed THEN 1 ELSE 0)
                      + (IF decided THEN 1 ELSE 0)
        outcome == CASE edge = "Init" -> "observed"
                     [] edge = "Offer" -> "requested"
                     [] OTHER -> "committed"
    IN <<revision, outcome, assigned, Cardinality(accepted), reviewed,
         cuda = head, agreed, ready, decided>>
==========================================================================
