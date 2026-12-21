----------------------------- MODULE Campaign -----------------------------
EXTENDS Naturals
CONSTANT CheckManager, CheckHead, CheckVote
\* One illustrative charter. Three distinct eligible reviewers, with
\* reviewer 1 qualified for CUDA. The PI and manager have separate roles.
Seats == {1,2,3}
None == 2
VARIABLES manager, offer, assigned, accepted, head, reviews, cuda,
          proposal, vote, decided, staleManager, staleReview, staleVote
vars == <<manager,offer,assigned,accepted,head,reviews,cuda,
          proposal,vote,decided,staleManager,staleReview,staleVote>>
Init == /\ manager = 0 /\ offer = None /\ assigned = FALSE
        /\ accepted = {} /\ head = 0 /\ reviews = [s \in Seats |-> None]
        /\ cuda = None /\ proposal = 0 /\ vote = None /\ decided = FALSE
        /\ staleManager = FALSE /\ staleReview = FALSE /\ staleVote = FALSE

\* Authorized manager signs a roster. A delayed command may arrive after
\* handover. Existing accepted seats survive both handover and head changes.
Offer == /\ ~decided /\ ~assigned /\ offer # manager /\ offer' = manager
         /\ UNCHANGED <<manager,assigned,accepted,head,reviews,cuda,proposal,
                         vote,decided,staleManager,staleReview,staleVote>>
Handover == /\ ~decided /\ manager = 0 /\ manager' = 1
            /\ UNCHANGED <<offer,assigned,accepted,head,reviews,cuda,proposal,
                            vote,decided,staleManager,staleReview,staleVote>>
Assign == /\ ~decided /\ ~assigned /\ offer # None /\ (~CheckManager \/ offer = manager)
          /\ assigned' = TRUE /\ staleManager' = (offer # manager)
          /\ UNCHANGED <<manager,offer,accepted,head,reviews,cuda,proposal,
                          vote,decided,staleReview,staleVote>>
Accept(s) == /\ ~decided /\ assigned /\ s \notin accepted /\ accepted' = accepted \cup {s}
             /\ UNCHANGED <<manager,offer,assigned,head,reviews,cuda,proposal,
                             vote,decided,staleManager,staleReview,staleVote>>
Push == /\ ~decided /\ head = 0 /\ head' = 1
        /\ UNCHANGED <<manager,offer,assigned,accepted,reviews,cuda,proposal,
                        vote,decided,staleManager,staleReview,staleVote>>
Review(s) == /\ ~decided /\ s \in accepted /\ reviews[s] # head
             /\ reviews' = [reviews EXCEPT ![s] = head]
             /\ UNCHANGED <<manager,offer,assigned,accepted,head,cuda,proposal,
                             vote,decided,staleManager,staleReview,staleVote>>
RunCUDA == /\ ~decided /\ 1 \in accepted /\ cuda # head /\ cuda' = head
           /\ UNCHANGED <<manager,offer,assigned,accepted,head,reviews,proposal,
                           vote,decided,staleManager,staleReview,staleVote>>

\* proposal is the generation of (ruling, assignee, suggestion). This
\* example has a design ruling independent of code revision. An approval
\* that depends on the code would also require head in the vote basis.
Revise == /\ ~decided /\ proposal = 0 /\ proposal' = 1
          /\ UNCHANGED <<manager,offer,assigned,accepted,head,reviews,cuda,
                          vote,decided,staleManager,staleReview,staleVote>>
Agree == /\ ~decided /\ vote # proposal /\ vote' = proposal
         /\ UNCHANGED <<manager,offer,assigned,accepted,head,reviews,cuda,proposal,
                         decided,staleManager,staleReview,staleVote>>
OnHead == cuda = head /\ (\A s \in Seats : reviews[s] = head)
Decide == /\ ~decided /\ accepted = Seats /\ cuda # None /\ (\A s \in Seats : reviews[s] # None)
          /\ vote # None /\ (~CheckHead \/ OnHead) /\ (~CheckVote \/ vote = proposal)
          /\ decided' = TRUE /\ staleReview' = ~OnHead /\ staleVote' = (vote # proposal)
          /\ UNCHANGED <<manager,offer,assigned,accepted,head,reviews,cuda,proposal,
                          vote,staleManager>>

Next ==
    \/ (Offer)
    \/ (Handover)
    \/ (Assign)
    \/ (Push)
    \/ (RunCUDA)
    \/ (Revise)
    \/ (Agree)
    \/ (Decide)
    \/ (\E s \in Seats : Accept(s))
    \/ (\E s \in Seats : Review(s))
Spec == Init /\ [][Next]_vars
ManagerAtAssignment == ~staleManager
CurrentReviews == ~staleReview
CurrentRuling == ~staleVote
SeatsAccepted == decided => (assigned /\ accepted = Seats)
=============================================================================
