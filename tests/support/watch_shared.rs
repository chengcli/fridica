//! Two owner-started threads can track one board on different schedules.
use super::*;

async fn add_peer(h: &mut Harness) {
    h.store
        .call(|c| {
            c.execute("UPDATE messages SET sender='UOWNER' WHERE ts='100.2'", [])?;
            Ok(())
        })
        .await
        .unwrap();
    h.schedule = Schedule::default();
    h.later(0.25); // The first thread is not due yet.
}

async fn first_ask(state: &'static str) -> Harness {
    let mut h = Harness::new().await;
    h.clock.set(UPDATED + 7. * HOUR); // Six-hour allowance.
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", None)];
    assert_eq!(h.pass().await[0].1.stalled.len(), 1);
    h.store
        .call(move |c| {
            assert_eq!(c.execute("UPDATE obligations SET state=?", [state])?, 1);
            Ok(())
        })
        .await
        .unwrap();
    add_peer(&mut h).await;
    h
}

#[tokio::test]
async fn two_fresh_watches_open_one_ask_in_the_same_pass() {
    let mut h = Harness::new().await;
    add_peer(&mut h).await;
    *h.board.sprint.lock().unwrap() = vec![row("PM-1", "In Progress", None)];
    let reports = h.pass().await;
    assert_eq!(reports.len(), 2);
    assert_eq!(
        reports.iter().map(|(_, r)| r.stalled.len()).sum::<usize>(),
        1
    );
    assert_eq!(
        h.scalar("SELECT count(*) || '' FROM obligations").await,
        "1"
    );
}

#[tokio::test]
async fn a_handled_revision_stays_quiet_across_threads_and_intervals() {
    for state in ["open", "deferred", "declined", "awaiting_delivery"] {
        let mut h = first_ask(state).await;
        h.later(6.);
        let reports = h.pass().await;
        assert_eq!(reports.len(), 2);
        assert!(reports.iter().all(|(_, r)| r.stalled.is_empty()), "{state}");
        assert_eq!(
            h.scalar("SELECT group_concat(state) FROM obligations")
                .await,
            state
        );
    }
}

#[tokio::test]
async fn an_answered_alert_can_repeat_once_at_the_next_boundary() {
    let mut h = first_ask("answered").await;
    let peer = h.pass().await;
    assert_eq!(peer.len(), 1);
    assert_eq!(peer[0].0, OTHERS);
    assert!(peer[0].1.stalled.is_empty());
    h.clock.set(UPDATED + 12. * HOUR);
    assert!(h.pass().await.iter().all(|(_, r)| r.stalled.is_empty()));
    h.later(0.5);
    let both = h.pass().await;
    assert_eq!(both.len(), 2);
    assert_eq!(both.iter().map(|(_, r)| r.stalled.len()).sum::<usize>(), 1);
    assert_eq!(
        h.scalar("SELECT count(*) || '' FROM obligations").await,
        "2"
    );
}

#[tokio::test]
async fn sharing_filters_only_the_matching_key_and_revision() {
    let mut h = Harness::new().await;
    *h.board.sprint.lock().unwrap() = vec![
        row("PM-1", "In Progress", None),
        row("PM-2", "In Progress", None),
    ];
    assert_eq!(h.pass().await[0].1.stalled.len(), 2);
    add_peer(&mut h).await;
    {
        let mut rows = h.board.sprint.lock().unwrap();
        rows[1]["fields"]["updated"] = json!("2026-12-13T18:14-0500");
        rows.push(row("PM-3", "In Progress", None));
    }
    let peer = h.pass().await;
    assert_eq!(peer.len(), 1);
    let keys: Vec<_> = peer[0].1.stalled.iter().map(|f| f.key.as_str()).collect();
    assert_eq!(keys, ["PM-3", "PM-2"]);
    h.later(1.);
    assert!(h.pass().await.iter().all(|(_, r)| r.stalled.is_empty()));
    assert_eq!(
        h.scalar("SELECT count(*) || '' FROM obligations").await,
        "2"
    );
}

#[tokio::test]
async fn pausing_only_board_reads_keeps_the_ask_but_pausing_the_thread_allows_takeover() {
    let mut h = first_ask("open").await;
    assert!(h.pass().await[0].1.stalled.is_empty());
    h.store
        .transact(|u| watch::set_paused(u, OWNED, true))
        .await
        .unwrap();
    h.later(0.5);
    assert!(h.pass().await[0].1.stalled.is_empty());
    assert_eq!(
        h.scalar("SELECT count(*) || '' FROM obligations").await,
        "1"
    );
    h.store
        .transact(|u| u.set_control(OWNED, "paused", "{}", "away", UPDATED + 8. * HOUR, false))
        .await
        .unwrap();
    h.later(0.5);
    let peer = h.pass().await;
    assert_eq!(peer.len(), 1);
    assert_eq!(peer[0].0, OTHERS);
    assert_eq!(peer[0].1.stalled[0].key, "PM-1");
}

#[tokio::test]
async fn a_peer_retains_the_report_count_when_it_crosses_the_next_interval_first() {
    let mut h = first_ask("answered").await;
    h.store
        .transact(|u| watch::set_paused(u, OWNED, true))
        .await
        .unwrap();
    h.later(6.);
    let peer = h.pass().await;
    assert_eq!(peer[0].0, OTHERS);
    assert_eq!(peer[0].1.stalled[0].report, 2);
}

#[tokio::test]
async fn another_sprint_has_an_independent_idle_history() {
    let mut h = first_ask("open").await;
    h.store
        .transact(|u| watch::bind_sprint(u, OTHERS, &format!("{SPRINT}1")))
        .await
        .unwrap();
    let peer = h.pass().await;
    assert_eq!(peer.len(), 1);
    assert_eq!(peer[0].0, OTHERS);
    assert_eq!(peer[0].1.stalled[0].key, "PM-1");
}
