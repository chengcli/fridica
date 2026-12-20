use fridica::{
    attention::{self, Message},
    config::{loader, Config, LoadContext},
    core::{delivery::AdapterFuture, store::Store as _, time::ReplayClock},
    store::Store,
    watch::{self, Board, Query, Schedule, Watcher},
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

const HOUR: f64 = 3600.;
/// 2026-12-13T16:14-0500, the `updated` of every row below.
const UPDATED: f64 = 1_797_196_440.;
const SPRINT: &str = "https://fridica.atlassian.net/issues/?jql=sprint%20%3D%207";
const OWNED: &str = "TTEAM:CROOM:100.1";
const OTHERS: &str = "TTEAM:CROOM:100.2";

fn row(key: &str, category: &str, points: Option<f64>) -> Value {
    json!({"key":key,"fields":{
        "summary":format!("Work on {key}"),
        "issuetype":{"name":"Task"},
        "status":{"name":category,"statusCategory":{"name":category}},
        "assignee":{"displayName":"Sihe"},
        "created":"2026-12-01T09:00-0500",
        "updated":"2026-12-13T16:14-0500",
        "customFields":{"Story point estimate":{"id":"customfield_10016","value":points}}}})
}

#[derive(Default)]
struct Fake {
    sprint: Mutex<Vec<Value>>,
    finished: Mutex<Vec<Value>>,
    rulings: Mutex<Vec<Value>>,
    fail: AtomicBool,
    calls: Mutex<Vec<(String, Vec<Query>)>>,
}
impl Board for Fake {
    fn search<'a>(
        &'a self,
        site: &'a str,
        queries: &'a [Query],
    ) -> AdapterFuture<'a, anyhow::Result<Vec<Vec<Value>>>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push((site.to_owned(), queries.to_vec()));
            anyhow::ensure!(!self.fail.load(Ordering::SeqCst), "Jira search failed");
            Ok(queries
                .iter()
                .map(|q| {
                    if q.jql.contains("labels = ruling") {
                        self.rulings.lock().unwrap().clone()
                    } else if q.jql.starts_with("sprint = ") {
                        self.sprint.lock().unwrap().clone()
                    } else {
                        self.finished.lock().unwrap().clone()
                    }
                })
                .collect())
        })
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    store: Store,
    clock: Arc<ReplayClock>,
    board: Arc<Fake>,
    watcher: Watcher<Fake>,
    schedule: Schedule,
}
impl Harness {
    async fn new() -> Self {
        Self::with(|_| {}).await
    }
    async fn with(change: impl FnOnce(&mut Config)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let corpus: Value = serde_json::from_str(include_str!("corpus/placement.json")).unwrap();
        let mut config: Config = loader::parse(
            corpus["source"].as_str().unwrap(),
            &dir.path().join("config.toml"),
            &LoadContext {
                home: dir.path().into(),
                uid: 1,
                runtime_dir: None,
                protected: vec![],
            },
        )
        .unwrap();
        config.jira.enabled = true;
        change(&mut config);
        let store = Store::open(dir.path().join("db")).await.unwrap();
        let clock = Arc::new(ReplayClock::new(UPDATED + 21. * HOUR));
        let board = Arc::new(Fake::default());
        let watcher = Watcher {
            config: Arc::new(config),
            store: Arc::new(store.clone()),
            clock: clock.clone(),
            board: board.clone(),
        };
        let h = Self {
            _dir: dir,
            store,
            clock,
            board,
            watcher,
            schedule: Schedule::default(),
        };
        // One thread the owner started and one somebody else did; both
        // track the sprint.
        for (n, sender) in [(1, "UOWNER"), (2, "UALICE")] {
            attention::intake(
                &h.store,
                Message {
                    files: vec![],
                    event_id: format!("e{n}"),
                    workspace: "TTEAM".into(),
                    channel: "CROOM".into(),
                    ts: format!("100.{n}"),
                    thread_ts: None,
                    sender: sender.into(),
                    text: "Campaign".into(),
                    source: "socket".into(),
                    meta: None,
                    attachments: vec![],
                },
                "UOWNER".into(),
                20.,
                900.,
                format!("o{n}"),
            )
            .await
            .unwrap();
            let session = format!("TTEAM:CROOM:100.{n}");
            h.store
                .transact(move |u| {
                    u.patch_context(&session, &json!({"jira_sprint":SPRINT}).to_string())
                })
                .await
                .unwrap();
        }
        h
    }
    async fn pass(&mut self) -> Vec<(String, watch::Report)> {
        self.watcher.pass(&mut self.schedule).await.unwrap()
    }
    fn later(&self, hours: f64) {
        use fridica::core::time::Clock;
        self.clock.set(self.clock.now() + hours * HOUR);
    }
    fn polls(&self) -> usize {
        self.board.calls.lock().unwrap().len()
    }
    async fn scalar(&self, sql: &str) -> String {
        let sql = sql.to_owned();
        self.store
            .call(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?))
            .await
            .unwrap()
    }
    async fn state(&self) -> Value {
        serde_json::from_str(
            &self
                .scalar(&format!(
                    "SELECT json_extract(context_json,'$.jira_watch') FROM threads WHERE id='{OWNED}'"
                ))
                .await,
        )
        .unwrap()
    }
}

#[tokio::test]
async fn a_stalled_issue_wakes_the_parent_once_for_each_idle_stretch() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![
        row("PM-1", "In Progress", Some(5.)),
        row("PM-2", "To Do", Some(1.)),
    ];
    // Missing priority defaults to Medium, halving the 20-hour allowance.
    h.clock.set(UPDATED + 11. * HOUR);
    let reports = h.pass().await;
    assert_eq!(reports.len(), 1, "only the owner's thread is watched");
    let (session, report) = &reports[0];
    assert_eq!(session, OWNED);
    assert_eq!(
        (report.open, report.in_progress, report.done),
        (2, 1, false)
    );
    assert_eq!((report.hours_per_point, report.samples), (2., 0));
    assert_eq!(report.stalled.len(), 1);
    assert_eq!(report.stalled[0].key, "PM-1");
    {
        let calls = h.board.calls.lock().unwrap();
        let (site, queries) = &calls[0];
        assert_eq!(site, "https://fridica.atlassian.net");
        assert_eq!(queries.len(), 2, "sprint and rulings without history");
        assert_eq!(queries[0].jql, "sprint = 7");
    }
    // One ask in the owner's thread, due now, so the parent gets a turn.
    assert_eq!(
        h.scalar("SELECT session_id||'|'||kind||'|'||state FROM obligations")
            .await,
        format!("{OWNED}|ask|open")
    );
    let summary = h.scalar("SELECT summary FROM obligations").await;
    assert!(
        summary.contains("PM-1 (In Progress, Medium ×0.5, 5 pts, Sihe) idle 11 h, allowance 10 h"),
        "{summary}"
    );
    let source: Value =
        serde_json::from_str(&h.scalar("SELECT source_json FROM obligations").await).unwrap();
    assert_eq!(source["kind"], "jira_watch");
    assert_eq!(
        source["issues"][0]["url"],
        "https://fridica.atlassian.net/browse/PM-1"
    );
    use fridica::core::time::Clock;
    let now = h.clock.now();
    assert_eq!(
        h.store.transact(move |u| u.queue_due(now)).await.unwrap(),
        1
    );
    assert_eq!(
        h.scalar("SELECT kind||'|'||ref FROM thread_inbox WHERE kind='obligation_due'")
            .await,
        format!("obligation_due|watch:{OWNED}:{}", (now * 1000.) as i64)
    );
    let state = h.state().await;
    let source_id = format!("watch:{OWNED}:{}", (now * 1000.) as i64);
    assert_eq!(
        state["alerted"],
        json!([{"key":"PM-1","updated":"2026-12-13T16:14-0500","reports":1,"ask":source_id}])
    );
    assert_eq!((&state["open"], &state["stalled"]), (&json!(2), &json!(1)));
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM replay_events WHERE kind='jira_watch'")
            .await,
        "1"
    );

    // Not due again for half an hour.
    h.later(0.25);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 1);
    // The next poll does not report the same stretch.
    h.later(0.5);
    let reports = h.pass().await;
    assert!(reports[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations")
            .await,
        "1"
    );
    // A further allowance later it is reported again.
    h.later(10.);
    let reports = h.pass().await;
    assert_eq!(reports[0].1.stalled[0].report, 2);
    assert_eq!(
        h.scalar("SELECT group_concat(state) FROM obligations")
            .await,
        "open,open"
    );
    // Activity on the issue withdraws the reports nobody acted on.
    let mut moved = row("PM-1", "In Progress", Some(5.));
    moved["fields"]["updated"] = json!("2026-12-14T14:00-0500");
    *h.board.sprint.lock().unwrap() = vec![moved];
    h.later(0.75);
    assert!(h.pass().await[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT group_concat(state) FROM obligations")
            .await,
        "declined,declined"
    );
    let state = h.state().await;
    assert_eq!(
        (&state["asks"], &state["alerted"]),
        (&json!([]), &json!([]))
    );
}

#[tokio::test]
async fn a_watch_goes_down_when_paused_or_done_and_backs_off_a_failing_board() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", Some(5.))];

    // Paused: nothing is read. Resumed: it is.
    h.store
        .transact(|u| watch::set_paused(u, OWNED, true))
        .await
        .unwrap();
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 0);
    h.store
        .transact(|u| watch::set_paused(u, OWNED, false))
        .await
        .unwrap();

    // A failing board opens nothing, is noted once and is retried later.
    h.board.fail.store(true, Ordering::SeqCst);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 1);
    assert_eq!(h.state().await["last_error"], "Jira search failed");
    h.later(0.75);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 1, "one interval is not enough after a failure");
    h.later(0.5);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 2);
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM health_events WHERE kind='jira_watch_failed'")
            .await,
        "1"
    );
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations")
            .await,
        "0"
    );

    // Recovered, with every issue done: the watch ends.
    h.board.fail.store(false, Ordering::SeqCst);
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "Done", Some(5.))];
    h.later(3.);
    let reports = h.pass().await;
    assert!(reports[0].1.done && reports[0].1.stalled.is_empty());
    let state = h.state().await;
    assert_eq!(state["done"], true);
    assert!(state["last_error"].is_null());
    h.later(1.);
    assert!(h.pass().await.is_empty());
    assert_eq!(h.polls(), 3);
    // A thread that stops tracking the sprint is no longer watched either.
    h.store
        .transact(|u| watch::set_paused(u, OWNED, false))
        .await
        .unwrap();
    h.store
        .transact(|u| u.patch_context(OTHERS, &json!({"jira_sprint":null}).to_string()))
        .await
        .unwrap();
    h.later(1.);
    assert_eq!(h.pass().await.len(), 1);
}

#[tokio::test]
async fn a_learned_rate_comes_from_finished_issues_and_is_read_once_a_day() {
    let mut h = Harness::with(|config| config.jira.watch.learn = true).await;
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", Some(5.))];
    // Five finished issues of one point that each took ten hours.
    *h.board.finished.lock().unwrap() = (10..15)
        .map(|n| {
            let mut done = row(&format!("PM-{n}"), "Done", Some(1.));
            done["fields"]["resolutiondate"] = json!("2026-12-01T19:00:00.000-0500");
            done
        })
        .collect();
    // At 10 hours per point, 21 idle hours are well within the 50-hour Medium allowance.
    let reports = h.pass().await;
    let report = &reports[0].1;
    assert_eq!((report.hours_per_point, report.samples), (10., 5));
    assert!(report.stalled.is_empty());
    {
        let calls = h.board.calls.lock().unwrap();
        let queries = &calls[0].1;
        assert_eq!(queries.len(), 3, "sprint, history and rulings");
        assert!(queries[1]
            .jql
            .starts_with("project = CANOE AND statusCategory = Done AND resolved >= -30d"));
        assert_eq!(queries[1].view, Some("evidence"));
    }
    // The rate is kept for a day.
    h.later(0.75);
    h.pass().await;
    assert_eq!(h.board.calls.lock().unwrap()[1].1.len(), 2);
    h.later(24.);
    h.pass().await;
    assert_eq!(h.board.calls.lock().unwrap()[2].1.len(), 3);
}

#[tokio::test]
async fn priority_reaches_parent_and_missed_intervals_do_not_cause_a_burst() {
    let mut h = Harness::new().await;
    let mut issue = row("PM-1", "In Progress", Some(5.));
    issue["fields"]["priority"] = json!({"name":"Highest"});
    *h.board.sprint.lock().unwrap() = vec![issue];
    // First poll at 21 hours, ten weighted intervals into the idle stretch.
    let reports = h.pass().await;
    assert!(h.board.calls.lock().unwrap()[0].1[0]
        .fields
        .iter()
        .any(|f| f == "priority"));
    assert_eq!(reports[0].1.stalled[0].report, 1);
    let source: Value =
        serde_json::from_str(&h.scalar("SELECT source_json FROM obligations").await).unwrap();
    let finding = &source["issues"][0];
    assert_eq!(finding["priority"], "Highest");
    assert_eq!(finding["priority_weight"], 0.1);
    assert_eq!(finding["allowance_hours"], 2.);
    h.later(0.75);
    assert!(h.pass().await[0].1.stalled.is_empty());
    h.later(0.75);
    assert_eq!(h.pass().await[0].1.stalled[0].report, 2);
}

fn ruling_ids() -> fridica::config::jira::Rulings {
    fridica::config::jira::Rulings {
        pi_account_id: "pi".into(),
        suggestion_account_id: "writer".into(),
    }
}

fn comment(id: u64, author: &str, body: &str) -> Value {
    json!({"id":id.to_string(),"author":{"accountId":author,"displayName":if author == "pi" { "  Lin  Chen " } else { author }},"body":body})
}

fn decision(comments: Vec<Value>) -> Value {
    json!({"key":"CANOE-147","fields":{"labels":["ruling"],"assignee":{"displayName":"lin chen","accountId":"pi"},
        "comment":{"total":comments.len(),"comments":comments}}})
}

const SUGGESTION: &str = "Suggested ruling [CANOE-147]\nUse the reference floor.";

#[tokio::test]
async fn pi_decision_wakes_without_a_stall_and_survives_repolls() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![row("CANOE-147", "To Do", None)];
    *h.board.rulings.lock().unwrap() = vec![decision(vec![])];
    h.pass().await;
    {
        let calls = h.board.calls.lock().unwrap();
        let query = &calls[0].1[1];
        assert_eq!(
            query.jql,
            "sprint = 7 AND project = CANOE AND labels = ruling AND statusCategory != Done"
        );
        assert_eq!(query.view, Some("full"));
        assert!(query.fields.iter().any(|field| field == "assignee"));
    }
    let action = "SELECT json_extract(source_json,'$.action') FROM obligations ORDER BY created DESC LIMIT 1";
    let count = "SELECT CAST(count(*) AS TEXT) FROM obligations";
    assert_eq!(h.scalar(action).await, "suggest");
    let mut comments = vec![
        comment(1, "pi", "Agree"),
        comment(2, "writer", SUGGESTION),
        comment(3, "other", "Agree"),
    ];
    *h.board.rulings.lock().unwrap() = vec![decision(comments.clone())];
    h.later(1.);
    h.pass().await;
    assert_eq!(h.scalar(count).await, "1");
    comments.push(comment(4, "pi", "  aGrEe "));
    *h.board.rulings.lock().unwrap() = vec![decision(comments.clone())];
    h.later(1.);
    h.pass().await;
    let source: Value = serde_json::from_str(
        &h.scalar("SELECT source_json FROM obligations ORDER BY created DESC LIMIT 1")
            .await,
    )
    .unwrap();
    assert_eq!(source["kind"], "jira_ruling");
    assert_eq!(source["proposal"], 2);
    assert_eq!(source["reply"], 4);
    assert_eq!(source["action"], "agree");
    assert!(!source.to_string().contains("reference floor"));
    h.schedule = Schedule::default();
    h.pass().await;
    assert_eq!(h.scalar(count).await, "2");
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations WHERE state='open'")
            .await,
        "2"
    );
    use fridica::core::time::Clock;
    let now = h.clock.now();
    assert_eq!(
        h.store.transact(move |u| u.queue_due(now)).await.unwrap(),
        2
    );
    comments.push(comment(5, "writer", SUGGESTION));
    *h.board.rulings.lock().unwrap() = vec![decision(comments.clone())];
    h.later(1.);
    h.pass().await;
    assert_eq!(
        h.scalar(count).await,
        "2",
        "old reply cannot accept new proposal"
    );
    comments.push(comment(6, "pi", "Use a different floor."));
    *h.board.rulings.lock().unwrap() = vec![decision(comments.clone())];
    h.later(1.);
    h.pass().await;
    assert_eq!(h.scalar(action).await, "reply");
    comments[5]["body"] = json!("Agree");
    *h.board.rulings.lock().unwrap() = vec![decision(comments)];
    h.later(1.);
    h.pass().await;
    assert_eq!(h.scalar(action).await, "review");
}

#[test]
fn only_an_unambiguous_pi_reply_can_be_an_agreement() {
    use watch::ruling::{inspect, Action};
    let ids = ruling_ids();
    let check = |row: &Value| inspect(row, Some(&ids), "CANOE").unwrap().action;
    let proposal = comment(10, "writer", SUGGESTION);
    let vote = comment(11, "pi", "Agree");
    let mut item = decision(vec![vote.clone(), proposal.clone()]);
    assert_eq!(check(&item), Action::Agree);
    assert!(inspect(&item, Some(&ids), "OTHER").is_none());
    item["fields"]["comment"]["truncated"] = json!(true);
    assert_eq!(check(&item), Action::Review);
    let mut shared = ids.clone();
    shared.pi_account_id = "writer".into();
    assert_eq!(
        inspect(
            &decision(vec![proposal.clone(), comment(12, "writer", "Agree")]),
            Some(&shared),
            "CANOE"
        )
        .unwrap()
        .action,
        Action::Review
    );
    assert_eq!(
        check(&decision(vec![
            comment(9, "other", SUGGESTION),
            vote.clone()
        ])),
        Action::Review
    );
    assert_eq!(
        check(&decision(vec![
            proposal.clone(),
            comment(12, "pi", "Agree if validated")
        ])),
        Action::Reply
    );
    assert_eq!(
        check(&decision(vec![
            proposal.clone(),
            vote.clone(),
            comment(12, "pi", "Wait")
        ])),
        Action::Review
    );
    let mut truncated = vote;
    truncated["bodyTruncated"] = json!(true);
    assert_eq!(check(&decision(vec![proposal, truncated])), Action::Review);
}

#[test]
fn edited_proposals_need_review_until_replaced_by_a_new_comment() {
    use watch::ruling::{enqueue, inspect};
    let target = watch::Target::parse(SPRINT).unwrap();
    let mut state = json!({});
    let mut observe = |items| {
        let found = inspect(&decision(items), Some(&ruling_ids()), "CANOE").unwrap();
        let (saved, asks) = enqueue(OWNED, &target, &state, &[found], UPDATED);
        state["rulings"] = saved;
        asks.first()
            .map(|ask| serde_json::from_str::<Value>(&ask.source).unwrap()["action"].clone())
    };
    let original = comment(1, "writer", SUGGESTION);
    assert_eq!(observe(vec![original]), None);
    let edit = comment(
        1,
        "writer",
        "Suggested ruling [CANOE-147]\nChange the floor.",
    );
    assert_eq!(observe(vec![edit.clone()]), Some(json!("review")));
    assert_eq!(observe(vec![edit.clone()]), None);
    let vote = comment(2, "pi", "Agree");
    assert_eq!(
        observe(vec![edit.clone(), vote.clone()]),
        Some(json!("review"))
    );
    assert_eq!(observe(vec![edit, vote]), None);
    let revised = comment(3, "writer", SUGGESTION);
    assert_eq!(observe(vec![revised.clone()]), None);
    assert_eq!(
        observe(vec![revised, comment(4, "pi", "Agree")]),
        Some(json!("agree"))
    );
}

#[test]
fn automatic_rulings_match_the_assignee_and_require_a_real_proposal_for_agree() {
    use watch::ruling::{inspect, Action};
    let check = |row: &Value| inspect(row, None, "CANOE").unwrap().action;
    let proposal = comment(10, "pi", SUGGESTION);
    let vote = comment(11, "pi", "Agree");
    assert_eq!(check(&decision(vec![proposal.clone()])), Action::Waiting);
    assert_eq!(check(&decision(vec![vote.clone()])), Action::Review);
    assert_eq!(
        check(&decision(vec![comment(1, "pi", "Use option B")])),
        Action::Reply
    );
    let mut item = decision(vec![proposal, vote]);
    assert_eq!(check(&item), Action::Agree);
    let author = &mut item["fields"]["comment"]["comments"][1]["author"];
    author["accountId"] = json!("another-account");
    assert_eq!(check(&item), Action::Review);
    item["fields"]["comment"]["comments"][1]["author"] = json!({"displayName":"Lin Chen"});
    assert_eq!(check(&item), Action::Agree);
    item["fields"]["assignee"] = json!({"displayName":"Lin"});
    assert_eq!(check(&item), Action::Waiting);
    item["fields"]["assignee"] = Value::Null;
    assert_eq!(check(&item), Action::Unassigned);
}

#[test]
fn assignment_after_an_unassigned_poll_rechecks_the_reply_once() {
    use watch::ruling::{enqueue, inspect};
    let target = watch::Target::parse(SPRINT).unwrap();
    let mut state = json!({});
    let mut check = |row: &Value| {
        let found = inspect(row, None, "CANOE").unwrap();
        let (saved, asks) = enqueue(OWNED, &target, &state, &[found], UPDATED);
        state["rulings"] = saved;
        asks.first()
            .map(|ask| serde_json::from_str::<Value>(&ask.source).unwrap()["action"].clone())
    };
    let mut item = decision(vec![
        comment(10, "writer", SUGGESTION),
        comment(11, "pi", "Agree"),
    ]);
    let assignee = item["fields"]["assignee"].take();
    assert_eq!(check(&item), Some(json!("unassigned")));
    assert_eq!(check(&item), None);
    item["fields"]["assignee"] = assignee;
    assert_eq!(check(&item), Some(json!("agree")));
    assert_eq!(check(&item), None);
}

#[tokio::test]
async fn progress_tracks_epics_blockers_deadlines_and_idle_campaigns() {
    let mut h = Harness::new().await;
    let mut epic = row("PM-1", "In Progress", None);
    epic["fields"]["issuetype"]["name"] = json!("Epic");
    let mut task = row("PM-2", "In Progress", None);
    task["fields"]["parent"] = json!({"key":"PM-1"});
    let mut next = row("PM-3", "To Do", None);
    next["fields"]["issuelinks"] = json!([{"type":{"inward":"is blocked by"},
        "inwardIssue":{"key":"PM-2"}}]);
    next["fields"]["duedate"] = json!("2026-12-17");
    h.clock.set(UPDATED + HOUR);
    *h.board.sprint.lock().unwrap() = vec![epic, task, next];
    h.pass().await;
    let count = "SELECT CAST(count(*) AS TEXT) FROM obligations WHERE json_extract(source_json,'$.kind')='jira_progress'";
    assert_eq!(h.scalar(count).await, "0");
    {
        let mut rows = h.board.sprint.lock().unwrap();
        rows[1] = row("PM-2", "Done", None);
        rows[1]["fields"]["parent"] = json!({"key":"PM-1"});
    }
    h.later(1.);
    h.pass().await;
    assert_eq!(h.scalar(count).await, "1");
    let signals = h.state().await["progress"].clone();
    let has = |reason: &str| {
        signals
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["reason"] == reason)
    };
    assert!(has("children_done") && has("unblocked") && has("no_active_tasks"));
    assert!(!has("due_soon"));
    h.schedule = Schedule::default();
    h.pass().await;
    assert_eq!(h.scalar(count).await, "1");
    h.later(28.);
    h.pass().await;
    assert_eq!(h.scalar(count).await, "2");
    assert!(h.state().await["progress"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["reason"] == "due_soon"));
}

#[tokio::test]
async fn handled_idle_reports_stay_quiet_until_jira_changes() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", None)];
    h.pass().await;
    h.store
        .call(|c| {
            c.execute(
                "UPDATE obligations SET state='declined' WHERE kind='ask'",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    h.later(24.);
    h.schedule = Schedule::default();
    assert!(h.pass().await[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT CAST(count(*) AS TEXT) FROM obligations")
            .await,
        "1"
    );
    h.board.sprint.lock().unwrap()[0]["fields"]["updated"] = json!("2026-12-14T09:00-0500");
    h.later(1.);
    assert_eq!(h.pass().await[0].1.stalled[0].report, 1);
}

#[test]
fn progress_respects_link_direction_missing_blockers_and_review_only_work() {
    use watch::{
        progress::{scan, Signal},
        stall::Issue,
    };
    let parse = |r: &Value| Issue::parse(r, "customfield_10016", "customfield_10015").unwrap();
    let mut done = row("PM-1", "Done", None);
    done["fields"]["issuelinks"] =
        json!([{"type":{"outward":"blocks"},"outwardIssue":{"key":"PM-2"}}]);
    let mut todo = row("PM-2", "To Do", None);
    let check = |todo: &Value| scan(&[parse(&done), parse(todo)], &[], UPDATED);
    assert!(matches!(check(&todo)[0], Signal::Unblocked { .. }));
    todo["fields"]["issuelinks"] =
        json!([{"type":{"inward":"is blocked by"},"inwardIssue":{"key":"MISSING-1"}}]);
    assert_eq!(check(&todo), vec![Signal::NoActiveTasks]);
    let mut review = row("PM-3", "In Progress", None);
    review["fields"]["status"]["name"] = json!("In Review");
    assert_eq!(
        scan(&[parse(&review)], &[], UPDATED),
        vec![Signal::NoActiveTasks]
    );
    assert_eq!(
        scan(&[parse(&done)], &[], UPDATED),
        vec![Signal::SprintDone]
    );
    assert!(scan(&[], &[], UPDATED).is_empty());
}

#[tokio::test]
async fn a_deferred_report_keeps_its_checkpoint_without_another_ask() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", None)];
    h.pass().await;
    let until = UPDATED + 72. * HOUR;
    h.store
        .call(move |c| {
            c.execute(
                "UPDATE obligations SET state='deferred',due=? WHERE kind='ask'",
                [until],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    h.later(24.);
    assert!(h.pass().await[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT group_concat(state) FROM obligations")
            .await,
        "deferred"
    );
    assert_eq!(
        h.store.transact(move |u| u.queue_due(until)).await.unwrap(),
        1
    );
}

#[test]
fn an_epic_returns_to_the_watch_after_active_work_stops() {
    use watch::{
        progress::{scan, Signal},
        stall::Issue,
    };
    let mut epic = row("PM-1", "In Progress", None);
    epic["fields"]["issuetype"]["name"] = json!("Epic");
    let mut child = row("PM-2", "In Progress", None);
    child["fields"]["parent"] = json!({"key":"PM-1"});
    let parse = |r: &Value| Issue::parse(r, "customfield_10016", "customfield_10015").unwrap();
    assert!(scan(&[parse(&epic), parse(&child)], &[], UPDATED).is_empty());
    child["fields"]["status"]["name"] = json!("On Hold");
    assert_eq!(
        scan(&[parse(&epic), parse(&child)], &[], UPDATED),
        vec![
            Signal::NoActiveChild { key: "PM-1".into() },
            Signal::NoActiveTasks
        ]
    );
}

#[test]
fn vacant_implementation_seats_wake_once_until_filled() {
    use watch::{
        progress::{ask, scan, Signal},
        stall::Issue,
    };
    let mut work = row("PM-1", "In Progress", None);
    work["fields"]["assignee"] = Value::Null;
    let parse = |r: &Value| Issue::parse(r, "customfield_10016", "customfield_10015").unwrap();
    let signals = scan(&[parse(&work)], &[], UPDATED);
    assert_eq!(signals, vec![Signal::UnassignedWork { key: "PM-1".into() }]);
    let target = watch::Target::parse(SPRINT).unwrap();
    assert!(ask(OWNED, &target, &json!({}), &signals, UPDATED).is_some());
    let state = json!({"sprint":SPRINT, "progress":signals});
    assert!(ask(OWNED, &target, &state, &signals, UPDATED + HOUR).is_none());
    work["fields"]["assignee"] = json!({"displayName":"Lin"});
    assert!(scan(&[parse(&work)], &[], UPDATED).is_empty());
    work["fields"]["assignee"] = Value::Null;
    work["fields"]["labels"] = json!(["ruling"]);
    assert!(scan(&[parse(&work)], &[], UPDATED).is_empty());
}
