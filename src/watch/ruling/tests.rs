use super::*;

const SPRINT: &str = "https://example.atlassian.net/issues/?jql=sprint%20%3D%207";

fn item(comments: Vec<Value>) -> Value {
    json!({"key":"TEST-7","fields":{"labels":["ruling"],
        "assignee":{"displayName":"PI","accountId":"pi"},
        "comment":{"total":comments.len(),"comments":comments}}})
}

fn agreement(proposal: u64) -> Value {
    item(vec![
        json!({"id":proposal.to_string(),"author":{"displayName":"writer"},
            "body":"Suggested ruling [TEST-7]\nChoose one."}),
        json!({"id":(proposal+1).to_string(),"author":{"displayName":"PI"},"body":"Agree"}),
    ])
}

fn done() -> Issue {
    Issue::parse(
        &json!({"key":"TEST-7","fields":{"labels":["ruling"],
            "created":"2026-12-12","updated":"2026-12-15",
            "status":{"statusCategory":{"name":"Done"}}}}),
        "points",
        "start",
    )
    .unwrap()
}

fn poll(state: &mut Value, row: Option<&Value>, sprint: &[Issue]) -> Option<Value> {
    let target = Target::parse(SPRINT).unwrap();
    let mut found: Vec<_> = row
        .map(|r| inspect(r, None, "TEST").unwrap())
        .into_iter()
        .collect();
    reconcile(state, &target, &mut found);
    let (saved, asks) = enqueue_with_sprint("thread", &target, state, &found, sprint, 100.);
    assert!(asks.len() <= 1);
    *state = json!({"sprint":SPRINT,"rulings":saved});
    asks.first().map(|ask| {
        let source: Value = serde_json::from_str(&ask.source).unwrap();
        assert_eq!(source["action"], json!(found[0].action));
        source
    })
}

#[test]
fn disappearance_is_inconclusive_but_verified_reopening_wakes_once() {
    let mut state = Value::Null;
    let row = item(vec![]);
    let open = Some(&row);
    assert_eq!(poll(&mut state, open, &[]).unwrap()["action"], "suggest");
    assert_eq!(poll(&mut state, None, &[]), None);
    assert_eq!(poll(&mut state, open, &[]), None);
    for generation in [2, 3] {
        assert_eq!(poll(&mut state, None, &[done()]), None);
        assert_eq!(poll(&mut state, None, &[done()]), None);
        assert_eq!(poll(&mut state, None, &[]), None);
        let reopened = poll(&mut state, open, &[]).unwrap();
        assert_eq!(reopened["action"], "suggest");
        assert_eq!(reopened["open_generation"], generation);
        assert_eq!(poll(&mut state, open, &[]), None);
    }
}

#[test]
fn old_agreement_never_counts_after_reopening_even_across_a_vacancy() {
    let mut state = Value::Null;
    let row = agreement(10);
    assert_eq!(
        poll(&mut state, Some(&row), &[]).unwrap()["action"],
        "agree"
    );
    assert_eq!(poll(&mut state, None, &[done()]), None);
    let reopened = poll(&mut state, Some(&row), &[]).unwrap();
    assert_eq!(reopened["action"], "review");
    assert_eq!(reopened["open_generation"], 2);
    assert_eq!(poll(&mut state, Some(&row), &[]), None);
    let mut vacant = row.clone();
    vacant["fields"]["assignee"] = Value::Null;
    assert_eq!(
        poll(&mut state, Some(&vacant), &[]).unwrap()["action"],
        "unassigned"
    );
    assert_eq!(
        poll(&mut state, Some(&row), &[]).unwrap()["action"],
        "review"
    );
    assert_eq!(poll(&mut state, Some(&row), &[]), None);
    assert_eq!(
        poll(&mut state, Some(&agreement(12)), &[]).unwrap()["action"],
        "agree"
    );
}

#[test]
fn first_read_after_reopen_cannot_hide_a_previous_vote() {
    let row = agreement(10);
    let mut vacant = row.clone();
    vacant["fields"]["assignee"] = Value::Null;
    let mut partial = row.clone();
    partial["fields"]["comment"]["truncated"] = json!(true);
    for unreadable in [vacant, partial] {
        let mut state = Value::Null;
        assert_eq!(poll(&mut state, None, &[done()]), None);
        assert!(poll(&mut state, Some(&unreadable), &[]).is_some());
        assert_eq!(poll(&mut state, Some(&unreadable), &[]), None);
        let prior_vote = poll(&mut state, Some(&row), &[]).unwrap();
        assert_eq!(prior_vote["action"], "review");
        assert_eq!(prior_vote["review_through"], 10);
        assert_eq!(poll(&mut state, Some(&row), &[]), None);
    }
}

#[test]
fn upgrading_in_place_stays_quiet_but_a_changed_pi_needs_new_evidence() {
    let mut state = Value::Null;
    let mut row = agreement(10);
    poll(&mut state, Some(&row), &[]);
    let prior = state["rulings"][0].as_object_mut().unwrap();
    prior.remove("open_generation");
    prior.remove("assignee_hash");
    assert_eq!(poll(&mut state, Some(&row), &[]), None);
    // Same display name, different assignee. The reply has no account ID.
    row["fields"]["assignee"]["accountId"] = json!("another");
    let change = poll(&mut state, Some(&row), &[]).unwrap();
    assert_eq!(change["action"], "review");
    assert!(!change.to_string().contains("another"));
    assert_eq!(poll(&mut state, Some(&row), &[]), None);
}
