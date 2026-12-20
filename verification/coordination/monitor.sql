-- Aggregate-only. Run against an authorized schema 14 store with sqlite3 -readonly.
-- A warm start, disabled observation or empty sample is not evidence of agreement.
PRAGMA query_only=ON;
WITH observations AS (
    SELECT created, stream,
        json_extract(projection_json,'$.first_sample') AS first_sample,
        json_extract(projection_json,'$.proposed') AS proposed,
        json_extract(projection_json,'$.observed') AS observed
    FROM coordination_decisions WHERE stream LIKE 'watch/v1/%')
SELECT 'watch comparison' AS metric, COUNT(*) AS samples,
    COUNT(DISTINCT stream) AS bindings, MIN(datetime(created,'unixepoch')) AS first_utc,
    MAX(datetime(created,'unixepoch')) AS last_utc, COALESCE(SUM(first_sample),0) AS warm_starts,
    COUNT(*) FILTER (WHERE first_sample=0 AND proposed!=observed) AS different_counts
FROM observations;
SELECT kind,COUNT(*) AS events FROM health_events
WHERE kind IN ('watch_shadow_gap','jira_watch_state_failed','jira_watch_failed','slack_catchup_gap')
GROUP BY kind;
WITH current AS (
    SELECT d.* FROM coordination_decisions d WHERE stream LIKE 'jira/v1/%'
    AND revision=(SELECT MAX(revision) FROM coordination_decisions WHERE stream=d.stream))
SELECT json_extract(projection_json,'$.phase') AS phase, COUNT(*) AS issues
FROM current GROUP BY phase;
SELECT 'open due with spent key and empty inbox' AS metric,COUNT(*) AS candidates
FROM obligations o JOIN threads t ON t.id=o.session_id
WHERE t.control='active' AND o.state IN ('open','deferred') AND o.due<=unixepoch()
AND EXISTS(SELECT 1 FROM thread_inbox i WHERE i.session_id=o.session_id
    AND i.dedup_key='due:'||o.id||':'||o.due AND i.state='done')
AND NOT EXISTS(SELECT 1 FROM thread_inbox i WHERE i.session_id=o.session_id
    AND i.state IN ('pending','processing'));
