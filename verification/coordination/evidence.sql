-- Aggregate queries only. Open the active v13 DB with sqlite3 -readonly.
-- UTC cutoff for retained observations. This is not an as-of backup.
-- Avoid a long transaction against the running daemon. Do not attach archives.
PRAGMA query_only=ON;
SELECT 'watch replay',count(*),min(datetime(time,'unixepoch')),max(datetime(time,'unixepoch')),
       sum(json_extract(payload_json,'$.report.open')>0) AS open_polls,
       sum(json_extract(payload_json,'$.report.open')>0 AND
           json_extract(payload_json,'$.report.in_progress')=0) AS no_active_task,
       sum(json_array_length(payload_json,'$.report.stalled')>0) AS new_stalls
FROM replay_events WHERE kind='jira_watch' AND time<unixepoch('2026-12-20 19:15');
SELECT 'idle obligations',state,count(*),sum(json_array_length(source_json,'$.issues'))
FROM obligations WHERE json_extract(source_json,'$.kind')='jira_watch'
AND created<unixepoch('2026-12-20 19:15') GROUP BY state;
WITH items AS (
 SELECT o.session_id, j.value->>'key' AS issue_key, j.value->>'updated' AS stamp, count(*) n
 FROM obligations o, json_each(o.source_json,'$.issues') j
 WHERE o.source_json->>'kind'='jira_watch' AND o.created<unixepoch('2026-12-20 19:15')
 GROUP BY 1,2,3)
SELECT 'revision groups',count(*),sum(n),sum(n-1),max(n) FROM items;

-- Only count the current due key. An earlier deferred generation may be done legitimately.
SELECT 'overdue with spent key',o.kind,o.state,count(*),min(datetime(o.due,'unixepoch'))
FROM obligations o JOIN threads t ON t.id=o.session_id
WHERE t.control='active' AND o.state IN ('open','deferred')
  AND o.due<unixepoch('2026-12-20 19:15')
  AND EXISTS (SELECT 1 FROM thread_inbox i WHERE i.session_id=o.session_id
      AND i.dedup_key='due:'||o.id||':'||o.due AND i.state='done')
  AND NOT EXISTS (SELECT 1 FROM thread_inbox i WHERE i.session_id=o.session_id
      AND i.state IN ('pending','processing'))
GROUP BY o.kind,o.state;

SELECT 'outbox',state,count(*) FROM outbox WHERE created<unixepoch('2026-12-20 19:15') GROUP BY state;
SELECT 'health',kind,count(*) FROM health_events WHERE created<unixepoch('2026-12-20 19:15')
AND kind IN ('service_interrupted','slack_socket_failure','service_catchup_failed',
             'slack_catchup_skipped_thread','jira_watch_failed') GROUP BY kind;

-- Seven full days. One mutable jobs row per job, only the retained interval.
WITH j AS (SELECT * FROM jobs WHERE queued_at>=unixepoch('2026-12-13')
 AND queued_at<unixepoch('2026-12-20') AND brief LIKE 'jira tracking:%')
SELECT 'Jira jobs',count(*),sum(status='done'),sum(status='failed'),sum(status='cancelled'),
 sum(coalesce(work_item_id,'')<>''),sum(started_at>0 AND finished_at>started_at),
 sum(started_at-queued_at>60),round(max(started_at-queued_at),1) FROM j;
WITH j AS (SELECT * FROM jobs WHERE queued_at>=unixepoch('2026-12-13')
 AND queued_at<unixepoch('2026-12-20') AND brief LIKE 'jira tracking:%'
 AND started_at>0 AND finished_at>started_at)
SELECT 'interval pairs',count(*),sum(a.session_id=b.session_id),sum(a.worker_id=b.worker_id)
FROM j a JOIN j b ON a.id<b.id AND a.started_at<b.finished_at AND b.started_at<a.finished_at;
SELECT 'parent rows',count(*),count(DISTINCT inbox_id),sum(latency_ms=0),sum(prompt_chars=0)
FROM parent_turns WHERE created>=unixepoch('2026-12-13') AND created<unixepoch('2026-12-20');
SELECT 'parent rate limits',count(*),count(DISTINCT details_json->>'inbox_id')
FROM audit WHERE action='parent.rate_limited' AND time>=unixepoch('2026-12-13') AND time<unixepoch('2026-12-20');
SELECT 'watch rate limits',count(*),count(DISTINCT o.id),max(round((o.updated-o.created)/60,1))
FROM audit a JOIN thread_inbox i ON i.id=a.details_json->>'inbox_id' JOIN obligations o ON o.id=i.ref
WHERE a.action='parent.rate_limited' AND a.time>=unixepoch('2026-12-13') AND a.time<unixepoch('2026-12-20')
AND o.source_json->>'kind'='jira_watch';
