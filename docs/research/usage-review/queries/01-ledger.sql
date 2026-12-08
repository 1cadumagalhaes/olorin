-- 01-ledger.sql — Olorin ledger usage, post-0.3.0 window
-- Window start: 2026-12-01T21:21:51Z (1796160111000, merge of PR #11 / v0.3.0)
-- Study end:    2026-12-07T22:21:21Z (1796682081000, snapshot mtime 22:17:41Z)
--
-- Run read-only, per database:
--   sqlite3 -readonly ~/olorin-review-data/desktop/olorin.sqlite3 < 01-ledger.sql
--   sqlite3 -readonly ~/olorin-review-data/fleet/olorin.sqlite3   < 01-ledger.sql
--
-- ENV: desktop = olor 0.3.0 / schema v6; fleet = olor 0.2.0 / schema v5.
-- Attempts are filtered by started_at_ms; every other table by its event
-- timestamp (created_at_ms, closed_at_ms, deferred_at_ms, recorded_at_ms,
-- bound_at_ms, waived_at_ms, reviewed_at_ms) so that events inside the window
-- are counted even when the parent row predates it. Do NOT sum desktop+fleet.
-- Sections marked "v6 ONLY" reference tables absent from the v5 fleet schema;
-- on fleet those statements error (sqlite3 continues by default) and their
-- numbers must be treated as unknown/absent, never zero-as-equivalent.

.parameter set :win 1796160111000
.parameter set :end 1796682081000
.headers on
.mode column

-- =====================================================================
-- Q01. Repository inventory (all-time context; bucket = dogfood/lab/real)
-- =====================================================================
SELECT hex(r.id) AS repo_id, r.canonical_git_common_dir,
       CASE WHEN r.canonical_git_common_dir LIKE '%/Projects/olorin/.git' THEN 'dogfood'
            WHEN r.canonical_git_common_dir LIKE '/tmp/%' THEN 'lab'
            ELSE 'real' END AS bucket,
       datetime(r.created_at_ms/1000,'unixepoch') AS registered_at
FROM repositories r ORDER BY r.canonical_git_common_dir;

-- =====================================================================
-- Q02. In-window event totals, all buckets combined (one row per table)
-- =====================================================================
SELECT 'work_items' AS entity, COUNT(*) AS n FROM work_items WHERE created_at_ms>=:win
UNION ALL SELECT 'tasks', COUNT(*) FROM tasks WHERE created_at_ms>=:win
UNION ALL SELECT 'stages', COUNT(*) FROM stages WHERE created_at_ms>=:win
UNION ALL SELECT 'attempts', COUNT(*) FROM attempts WHERE started_at_ms>=:win
UNION ALL SELECT 'claims', COUNT(*) FROM claims WHERE acquired_at_ms>=:win
UNION ALL SELECT 'evidence_on_attempts', COUNT(*) FROM evidence WHERE target_entity='attempt' AND created_at_ms>=:win
UNION ALL SELECT 'evidence_on_findings', COUNT(*) FROM evidence WHERE target_entity='finding' AND created_at_ms>=:win
UNION ALL SELECT 'findings', COUNT(*) FROM findings WHERE created_at_ms>=:win
UNION ALL SELECT 'task_closures', COUNT(*) FROM task_closures WHERE closed_at_ms>=:win;

-- =====================================================================
-- Q03.
-- Q02b. Evidence attached to findings, all-time and in-window (context)
SELECT COUNT(*) AS evidence_on_findings_all,
       SUM(created_at_ms>=:win) AS evidence_on_findings_in_window,
       MIN(datetime(created_at_ms/1000,'unixepoch')) AS first_at,
       MAX(datetime(created_at_ms/1000,'unixepoch')) AS last_at
FROM evidence WHERE target_entity='finding';

-- =====================================================================
-- Q03. Adoption by bucket/repository in window
--     (work_items counted once; entity counts via task->work_item->repo)
-- =====================================================================
WITH rmap AS (
  SELECT w.id AS work_item_id,
         CASE WHEN r.canonical_git_common_dir LIKE '%/Projects/olorin/.git' THEN 'dogfood'
              WHEN r.canonical_git_common_dir LIKE '/tmp/%' THEN 'lab'
              ELSE 'real' END AS bucket,
         r.canonical_git_common_dir AS repo
  FROM work_items w
  JOIN work_item_repositories wr ON wr.work_item_id=w.id
  JOIN repositories r ON r.id=wr.repository_id
)
SELECT 'work_items' AS entity, bucket, repo, COUNT(DISTINCT work_item_id) AS n
  FROM rmap WHERE work_item_id IN (SELECT id FROM work_items WHERE created_at_ms>=:win) GROUP BY bucket,repo
UNION ALL SELECT 'tasks', bucket, repo, COUNT(*) FROM tasks t JOIN rmap m ON m.work_item_id=t.work_item_id
  WHERE t.created_at_ms>=:win GROUP BY bucket,repo
UNION ALL SELECT 'stages', bucket, repo, COUNT(*) FROM stages s JOIN tasks t ON t.id=s.task_id JOIN rmap m ON m.work_item_id=t.work_item_id
  WHERE s.created_at_ms>=:win GROUP BY bucket,repo
UNION ALL SELECT 'attempts', bucket, repo, COUNT(*) FROM attempts a JOIN tasks t ON t.id=a.task_id JOIN rmap m ON m.work_item_id=t.work_item_id
  WHERE a.started_at_ms>=:win GROUP BY bucket,repo
UNION ALL SELECT 'claims', bucket, repo, COUNT(*) FROM claims c JOIN tasks t ON t.id=c.task_id JOIN rmap m ON m.work_item_id=t.work_item_id
  WHERE c.acquired_at_ms>=:win GROUP BY bucket,repo
UNION ALL SELECT 'evidence_attempt', bucket, repo, COUNT(*) FROM evidence e JOIN attempts a ON a.id=e.attempt_id JOIN tasks t ON t.id=a.task_id JOIN rmap m ON m.work_item_id=t.work_item_id
  WHERE e.created_at_ms>=:win GROUP BY bucket,repo
UNION ALL SELECT 'closures', bucket, repo, COUNT(*) FROM task_closures tc JOIN tasks t ON t.id=tc.task_id JOIN rmap m ON m.work_item_id=t.work_item_id
  WHERE tc.closed_at_ms>=:win GROUP BY bucket,repo
ORDER BY entity,bucket,repo;

-- Q03b. Distinct repositories with at least one in-window work item
SELECT COUNT(*) AS repos_with_activity FROM (
  SELECT r.canonical_git_common_dir
  FROM work_items w JOIN work_item_repositories wr ON wr.work_item_id=w.id
  JOIN repositories r ON r.id=wr.repository_id
  WHERE w.created_at_ms>=:win
  GROUP BY r.canonical_git_common_dir
);

-- =====================================================================
-- Q04. Findings by bucket/repository in window (repo is on findings itself)
-- =====================================================================
SELECT CASE WHEN r.canonical_git_common_dir LIKE '%/Projects/olorin/.git' THEN 'dogfood'
            WHEN r.canonical_git_common_dir LIKE '/tmp/%' THEN 'lab'
            ELSE 'real' END AS bucket,
       r.canonical_git_common_dir AS repo, f.disposition, COUNT(*) AS n
FROM findings f JOIN repositories r ON r.id=f.repository_id
WHERE f.created_at_ms>=:win GROUP BY bucket,repo,f.disposition ORDER BY bucket,repo,disposition;

-- =====================================================================
-- Q05. All-time bucket context (explicitly NOT the post-0.3.0 window)
-- =====================================================================
WITH rmap AS (
  SELECT w.id AS work_item_id,
         CASE WHEN r.canonical_git_common_dir LIKE '%/Projects/olorin/.git' THEN 'dogfood'
              WHEN r.canonical_git_common_dir LIKE '/tmp/%' THEN 'lab'
              ELSE 'real' END AS bucket
  FROM work_items w
  JOIN work_item_repositories wr ON wr.work_item_id=w.id
  JOIN repositories r ON r.id=wr.repository_id
)
SELECT 'work_items' AS entity, bucket, COUNT(DISTINCT work_item_id) AS n FROM rmap GROUP BY bucket
UNION ALL SELECT 'tasks', bucket, COUNT(*) FROM tasks t JOIN rmap m ON m.work_item_id=t.work_item_id GROUP BY bucket
UNION ALL SELECT 'stages', bucket, COUNT(*) FROM stages s JOIN tasks t ON t.id=s.task_id JOIN rmap m ON m.work_item_id=t.work_item_id GROUP BY bucket
UNION ALL SELECT 'attempts', bucket, COUNT(*) FROM attempts a JOIN tasks t ON t.id=a.task_id JOIN rmap m ON m.work_item_id=t.work_item_id GROUP BY bucket
UNION ALL SELECT 'claims', bucket, COUNT(*) FROM claims c JOIN tasks t ON t.id=c.task_id JOIN rmap m ON m.work_item_id=t.work_item_id GROUP BY bucket
UNION ALL SELECT 'closures', bucket, COUNT(*) FROM task_closures tc JOIN tasks t ON t.id=tc.task_id JOIN rmap m ON m.work_item_id=t.work_item_id GROUP BY bucket
UNION ALL SELECT 'evidence_attempt', bucket, COUNT(*) FROM evidence e JOIN attempts a ON a.id=e.attempt_id JOIN tasks t ON t.id=a.task_id JOIN rmap m ON m.work_item_id=t.work_item_id GROUP BY bucket
ORDER BY entity,bucket;

-- =====================================================================
-- Q06. Actors / sessions / harnesses per entity, in window
-- =====================================================================
SELECT 'work_items' AS entity, COUNT(DISTINCT created_by_actor) AS actors, COUNT(DISTINCT created_by_session) AS sessions,
       COUNT(DISTINCT created_by_harness) AS harnesses, SUM(created_by_session IS NULL) AS null_sessions, SUM(created_by_harness IS NULL) AS null_harnesses
  FROM work_items WHERE created_at_ms>=:win
UNION ALL SELECT 'tasks', COUNT(DISTINCT created_by_actor), COUNT(DISTINCT created_by_session), COUNT(DISTINCT created_by_harness), SUM(created_by_session IS NULL), SUM(created_by_harness IS NULL)
  FROM tasks WHERE created_at_ms>=:win
UNION ALL SELECT 'stages', COUNT(DISTINCT created_by_actor), COUNT(DISTINCT created_by_session), COUNT(DISTINCT created_by_harness), SUM(created_by_session IS NULL), SUM(created_by_harness IS NULL)
  FROM stages WHERE created_at_ms>=:win
UNION ALL SELECT 'attempts', COUNT(DISTINCT executor_actor), COUNT(DISTINCT executor_session), COUNT(DISTINCT executor_harness), SUM(executor_session IS NULL), SUM(executor_harness IS NULL)
  FROM attempts WHERE started_at_ms>=:win
UNION ALL SELECT 'claims', COUNT(DISTINCT holder_actor), COUNT(DISTINCT holder_session), COUNT(DISTINCT holder_harness), SUM(holder_session IS NULL), SUM(holder_harness IS NULL)
  FROM claims WHERE acquired_at_ms>=:win
UNION ALL SELECT 'evidence', COUNT(DISTINCT created_by_actor), COUNT(DISTINCT created_by_session), COUNT(DISTINCT created_by_harness), SUM(created_by_session IS NULL), SUM(created_by_harness IS NULL)
  FROM evidence WHERE created_at_ms>=:win
UNION ALL SELECT 'reviews', COUNT(DISTINCT reviewed_by_actor), COUNT(DISTINCT reviewed_by_session), COUNT(DISTINCT reviewed_by_harness), SUM(reviewed_by_session IS NULL), SUM(reviewed_by_harness IS NULL)
  FROM attempts WHERE started_at_ms>=:win AND reviewed_at_ms IS NOT NULL;

-- =====================================================================
-- Q07. Attempts by executor actor (in window)
-- =====================================================================
SELECT executor_actor, COUNT(*) AS n FROM attempts WHERE started_at_ms>=:win
GROUP BY executor_actor ORDER BY n DESC;

-- =====================================================================
-- Q08.
-- Q07b. Top-eight actor concentration
SELECT SUM(n) AS top8_attempts,
       (SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win) AS attempts_total,
       ROUND(100.0*SUM(n)/(SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win),1) AS top8_pct
FROM (SELECT COUNT(*) AS n FROM attempts WHERE started_at_ms>=:win
      GROUP BY executor_actor ORDER BY n DESC LIMIT 8);

-- =====================================================================
-- Q08. Attempts by harness (in window)
-- =====================================================================
SELECT COALESCE(executor_harness,'(null)') AS harness, COUNT(*) AS n FROM attempts WHERE started_at_ms>=:win
GROUP BY executor_harness ORDER BY n DESC;

-- =====================================================================
-- Q09. Dogfood separation, direct: olorin-repo work items post-window
--     (cross-checked by Q44)
-- =====================================================================
SELECT COUNT(*) AS olorin_dogfood_work_items_in_window
FROM work_items w
JOIN work_item_repositories wr ON wr.work_item_id=w.id
JOIN repositories r ON r.id=wr.repository_id
WHERE w.created_at_ms>=:win AND r.canonical_git_common_dir LIKE '%/Projects/olorin/.git';

-- Q09b. Dogfood entity counts in window (zero rows returned as 0)
SELECT
  (SELECT COUNT(*) FROM tasks t JOIN work_items w ON w.id=t.work_item_id
     JOIN work_item_repositories wr ON wr.work_item_id=w.id JOIN repositories r ON r.id=wr.repository_id
     WHERE t.created_at_ms>=:win AND r.canonical_git_common_dir LIKE '%/Projects/olorin/.git') AS dogfood_tasks,
  (SELECT COUNT(*) FROM stages s JOIN tasks t ON t.id=s.task_id JOIN work_items w ON w.id=t.work_item_id
     JOIN work_item_repositories wr ON wr.work_item_id=w.id JOIN repositories r ON r.id=wr.repository_id
     WHERE s.created_at_ms>=:win AND r.canonical_git_common_dir LIKE '%/Projects/olorin/.git') AS dogfood_stages,
  (SELECT COUNT(*) FROM attempts a JOIN tasks t ON t.id=a.task_id JOIN work_items w ON w.id=t.work_item_id
     JOIN work_item_repositories wr ON wr.work_item_id=w.id JOIN repositories r ON r.id=wr.repository_id
     WHERE a.started_at_ms>=:win AND r.canonical_git_common_dir LIKE '%/Projects/olorin/.git') AS dogfood_attempts,
  (SELECT COUNT(*) FROM evidence e JOIN attempts a ON a.id=e.attempt_id JOIN tasks t ON t.id=a.task_id JOIN work_items w ON w.id=t.work_item_id
     JOIN work_item_repositories wr ON wr.work_item_id=w.id JOIN repositories r ON r.id=wr.repository_id
     WHERE e.created_at_ms>=:win AND r.canonical_git_common_dir LIKE '%/Projects/olorin/.git') AS dogfood_evidence,
  (SELECT COUNT(*) FROM task_closures tc JOIN tasks t ON t.id=tc.task_id JOIN work_items w ON w.id=t.work_item_id
     JOIN work_item_repositories wr ON wr.work_item_id=w.id JOIN repositories r ON r.id=wr.repository_id
     WHERE tc.closed_at_ms>=:win AND r.canonical_git_common_dir LIKE '%/Projects/olorin/.git') AS dogfood_closures;

-- Q09c. All-time dogfood event bounds (context)
SELECT MAX(datetime(a.started_at_ms/1000,'unixepoch')) AS last_dogfood_attempt,
       MAX(datetime(tc.closed_at_ms/1000,'unixepoch')) AS last_dogfood_closure
FROM attempts a JOIN tasks t ON t.id=a.task_id JOIN work_items w ON w.id=t.work_item_id
JOIN work_item_repositories wr ON wr.work_item_id=w.id JOIN repositories r ON r.id=wr.repository_id
LEFT JOIN task_closures tc ON tc.task_id=t.id
WHERE r.canonical_git_common_dir LIKE '%/Projects/olorin/.git';

-- =====================================================================
-- Q10. Task status distribution for tasks created in window
-- =====================================================================
SELECT COALESCE(tc.outcome,'open') AS status, COUNT(*) AS n
FROM tasks t LEFT JOIN task_closures tc ON tc.task_id=t.id
WHERE t.created_at_ms>=:win GROUP BY status ORDER BY n DESC;

-- =====================================================================
-- Q11. Closure outcomes for closures occurring in window
-- =====================================================================
SELECT outcome, COUNT(*) AS n, ROUND(AVG((closed_at_ms-:win)/86400000.0),1) AS avg_days_since_window_start
FROM task_closures WHERE closed_at_ms>=:win GROUP BY outcome;

-- Q11b. All-time closure outcomes (context; not the post-0.3.0 window)
SELECT outcome, COUNT(*) AS n FROM task_closures GROUP BY outcome;

-- Q11c. Closures in window whose task was created before the window
SELECT COUNT(*) AS closures_in_window,
       SUM(t.created_at_ms<:win) AS closures_of_pre_window_tasks
FROM task_closures tc JOIN tasks t ON t.id=tc.task_id
WHERE tc.closed_at_ms>=:win;

-- =====================================================================
-- Q12. Required vs optional stages created in window (all-time in Q55)
-- =====================================================================
SELECT required, COUNT(*) AS n FROM stages WHERE created_at_ms>=:win GROUP BY required;

-- =====================================================================
-- Q13. Required stages created in window with zero attempts in window
--     (cross-checked by Q49)
-- =====================================================================
SELECT COUNT(*) AS required_stages_with_zero_attempts,
       (SELECT COUNT(*) FROM stages WHERE created_at_ms>=:win AND required=1) AS required_stages_total,
       ROUND(100.0*COUNT(*)/(SELECT COUNT(*) FROM stages WHERE created_at_ms>=:win AND required=1),1) AS pct
FROM stages s
WHERE s.created_at_ms>=:win AND s.required=1
  AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.stage_id=s.id AND a.started_at_ms>=:win);

-- Q13b. Zero-attempt required stages, split by whether the task is still open
SELECT CASE WHEN tc.task_id IS NULL THEN 'task_open' ELSE 'task_closed_'||tc.outcome END AS task_state,
       COUNT(*) AS zero_attempt_required_stages
FROM stages s JOIN tasks t ON t.id=s.task_id LEFT JOIN task_closures tc ON tc.task_id=t.id
WHERE s.created_at_ms>=:win AND s.required=1
  AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.stage_id=s.id AND a.started_at_ms>=:win)
GROUP BY task_state;

-- =====================================================================
-- Q14.
-- Q13c. Zero-attempt required stage detail (task/stage titles)
SELECT datetime(s.created_at_ms/1000,'unixepoch') AS stage_created,
       CASE WHEN tc.task_id IS NULL THEN 'task_open' ELSE 'task_closed_'||tc.outcome END AS task_state,
       substr(t.title,1,60) AS task, substr(s.title,1,60) AS stage
FROM stages s JOIN tasks t ON t.id=s.task_id LEFT JOIN task_closures tc ON tc.task_id=t.id
WHERE s.created_at_ms>=:win AND s.required=1
  AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.stage_id=s.id AND a.started_at_ms>=:win)
ORDER BY s.created_at_ms;

-- =====================================================================
-- Q14. Attempts per required stage created in window (histogram)
-- =====================================================================
SELECT cnt AS attempts_on_stage, COUNT(*) AS stages
FROM (SELECT s.id, (SELECT COUNT(*) FROM attempts a WHERE a.stage_id=s.id AND a.started_at_ms>=:win) AS cnt
      FROM stages s WHERE s.created_at_ms>=:win AND s.required=1)
GROUP BY cnt ORDER BY cnt;

-- =====================================================================
-- Q15. Completed tasks (created+closed in window) with zero attempts, and
--      with a required stage that has no accepted attempt (gate check)
-- =====================================================================
SELECT 'completed_tasks_with_zero_attempts' AS metric, COUNT(*) AS n
FROM tasks t JOIN task_closures tc ON tc.task_id=t.id
WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win
  AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.task_id=t.id AND a.started_at_ms>=:win)
UNION ALL
SELECT 'completed_tasks_with_unaccepted_required_stage', COUNT(*)
FROM tasks t JOIN task_closures tc ON tc.task_id=t.id
WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win
  AND EXISTS (SELECT 1 FROM stages s WHERE s.task_id=t.id AND s.required=1
              AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.stage_id=s.id AND a.review_state='accepted'))
UNION ALL
SELECT 'required_stages_on_completed_tasks', COUNT(*)
FROM stages s JOIN tasks t ON t.id=s.task_id JOIN task_closures tc ON tc.task_id=t.id
WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win AND s.required=1
UNION ALL
SELECT 'unaccepted_required_stages_on_completed_tasks', COUNT(*)
FROM stages s JOIN tasks t ON t.id=s.task_id JOIN task_closures tc ON tc.task_id=t.id
WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win AND s.required=1
  AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.stage_id=s.id AND a.review_state='accepted')
UNION ALL
SELECT 'completed_tasks_total', COUNT(*)
FROM tasks t JOIN task_closures tc ON tc.task_id=t.id
WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win;

-- =====================================================================
-- Q16.
-- Q15b. Completed tasks' required stages with no accepted attempt (detail)
SELECT substr(t.title,1,60) AS task, substr(s.title,1,60) AS stage,
       (SELECT COUNT(*) FROM attempts a WHERE a.stage_id=s.id) AS attempts,
       (SELECT group_concat(COALESCE(a.review_state,a.lifecycle),',') FROM attempts a WHERE a.stage_id=s.id) AS states
FROM stages s JOIN tasks t ON t.id=s.task_id JOIN task_closures tc ON tc.task_id=t.id
WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win AND s.required=1
  AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.stage_id=s.id AND a.review_state='accepted')
ORDER BY t.created_at_ms, s.created_at_ms;

-- =====================================================================
-- Q16. Completed-task duration (created -> closed, minutes)
-- =====================================================================
SELECT COUNT(*) AS n,
       ROUND(AVG((tc.closed_at_ms-t.created_at_ms)/60000.0),1) AS avg_minutes,
       ROUND(MAX((tc.closed_at_ms-t.created_at_ms)/60000.0),1) AS max_minutes
FROM tasks t JOIN task_closures tc ON tc.task_id=t.id
WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win;

-- =====================================================================
-- Q17. Pending reviews: count and age (in-window attempts; all pending in Q18)
--     (cross-checked by Q50)
-- =====================================================================
SELECT COUNT(*) AS pending_reviews,
       ROUND(AVG((:end-submitted_at_ms)/86400000.0),1) AS avg_age_days,
       ROUND(MIN((:end-submitted_at_ms)/86400000.0),1) AS min_age_days,
       ROUND(MAX((:end-submitted_at_ms)/86400000.0),1) AS max_age_days
FROM attempts WHERE started_at_ms>=:win AND review_state='pending_review';

-- Q17b. All pending reviews at snapshot, incl. attempts started pre-window (context)
SELECT COUNT(*) AS pending_reviews_all,
       SUM(started_at_ms<:win) AS pending_started_pre_window
FROM attempts WHERE review_state='pending_review';

-- =====================================================================
-- Q18. Pending review detail (in-window; title truncated)
-- =====================================================================
SELECT substr(t.title,1,70) AS task, substr(s.title,1,50) AS stage,
       a.executor_actor, datetime(a.submitted_at_ms/1000,'unixepoch') AS submitted,
       ROUND((:end-a.submitted_at_ms)/86400000.0,1) AS age_days,
       (SELECT COUNT(*) FROM evidence e WHERE e.attempt_id=a.id) AS evidence_items
FROM attempts a JOIN tasks t ON t.id=a.task_id JOIN stages s ON s.id=a.stage_id
WHERE a.started_at_ms>=:win AND a.review_state='pending_review'
ORDER BY a.submitted_at_ms;

-- =====================================================================
-- Q19. Active claims: count and age (in-window; all-time in Q20)
--     (cross-checked by Q51)
-- =====================================================================
SELECT COUNT(*) AS active_claims,
       ROUND(AVG((:end-acquired_at_ms)/86400000.0),1) AS avg_age_days,
       ROUND(MIN((:end-acquired_at_ms)/86400000.0),1) AS min_age_days,
       ROUND(MAX((:end-acquired_at_ms)/86400000.0),1) AS max_age_days
FROM claims WHERE acquired_at_ms>=:win AND ended_at_ms IS NULL;

-- =====================================================================
-- Q20. Active claim detail incl. lease expiry (in-window and all-time)
-- =====================================================================
SELECT datetime(c.acquired_at_ms/1000,'unixepoch') AS acquired, c.holder_actor,
       ROUND(c.lease_ms/60000.0,0) AS lease_min,
       ROUND((:end-c.expires_at_ms)/86400000.0,1) AS days_since_lease_expiry,
       substr(t.title,1,55) AS task, substr(s.title,1,45) AS stage,
       datetime(a.started_at_ms/1000,'unixepoch') AS attempt_started,
       a.started_at_ms>=:win AS attempt_in_window,
       CASE WHEN tc.task_id IS NULL THEN 'open' ELSE tc.outcome END AS task_state
FROM claims c JOIN attempts a ON a.id=c.attempt_id JOIN tasks t ON t.id=c.task_id
JOIN stages s ON s.id=c.stage_id LEFT JOIN task_closures tc ON tc.task_id=t.id
WHERE c.ended_at_ms IS NULL ORDER BY c.acquired_at_ms;

-- =====================================================================
-- Q21. Claim end reasons for in-window claims (1:1 with attempts)
-- =====================================================================
SELECT COALESCE(end_reason,'open') AS end_reason, COUNT(*) AS n
FROM claims WHERE acquired_at_ms>=:win GROUP BY end_reason ORDER BY n DESC;

-- =====================================================================
-- Q22. Attempt lifecycle / execution outcome / review state (in window)
-- =====================================================================
SELECT lifecycle, COALESCE(execution_outcome,'(none)') AS outcome,
       COALESCE(review_state,'(none)') AS review_state, COUNT(*) AS n
FROM attempts WHERE started_at_ms>=:win
GROUP BY lifecycle,outcome,review_state ORDER BY lifecycle,outcome,review_state;

-- =====================================================================
-- Q23. Evidence per attempt (in-window attempts, evidence created in window)
--     (cross-checked by Q47)
-- =====================================================================
SELECT cnt AS evidence_items, COUNT(*) AS attempts
FROM (SELECT a.id, (SELECT COUNT(*) FROM evidence e WHERE e.attempt_id=a.id AND e.created_at_ms>=:win) AS cnt
      FROM attempts a WHERE a.started_at_ms>=:win)
GROUP BY cnt ORDER BY cnt;

-- =====================================================================
-- Q24. Attempts with no evidence (in-window attempts/evidence)
--     (cross-checked by Q48)
-- =====================================================================
SELECT COUNT(*) AS attempts_no_evidence,
       (SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win) AS attempts_total,
       ROUND(100.0*COUNT(*)/(SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win),1) AS pct
FROM attempts a WHERE a.started_at_ms>=:win
  AND NOT EXISTS (SELECT 1 FROM evidence e WHERE e.attempt_id=a.id AND e.created_at_ms>=:win);

-- =====================================================================
-- Q25. No-evidence attempts by lifecycle/outcome, and accepted-without-evidence
-- =====================================================================
SELECT a.lifecycle, COALESCE(a.execution_outcome,'(none)') AS outcome, COUNT(*) AS n
FROM attempts a WHERE a.started_at_ms>=:win
  AND NOT EXISTS (SELECT 1 FROM evidence e WHERE e.attempt_id=a.id AND e.created_at_ms>=:win)
GROUP BY a.lifecycle,a.execution_outcome
UNION ALL
SELECT 'REVIEWED_ACCEPTED', 'no_evidence', COUNT(*) FROM attempts a
WHERE a.started_at_ms>=:win AND a.review_state='accepted'
  AND NOT EXISTS (SELECT 1 FROM evidence e WHERE e.attempt_id=a.id AND e.created_at_ms>=:win);

-- =====================================================================
-- Q26.
-- Q25b. Succeeded no-evidence attempts, by whether their task is closed
SELECT CASE WHEN tc.task_id IS NULL THEN 'task_open' ELSE 'task_closed_'||tc.outcome END AS task_state,
       COUNT(*) AS n
FROM attempts a LEFT JOIN task_closures tc ON tc.task_id=a.task_id
WHERE a.started_at_ms>=:win AND a.execution_outcome='succeeded'
  AND NOT EXISTS (SELECT 1 FROM evidence e WHERE e.attempt_id=a.id AND e.created_at_ms>=:win)
GROUP BY task_state;

-- =====================================================================
-- Q26. Evidence created after its task was closed (in-window evidence)
-- =====================================================================
SELECT COUNT(*) AS evidence_after_task_closure
FROM evidence e JOIN attempts a ON a.id=e.attempt_id JOIN task_closures tc ON tc.task_id=a.task_id
WHERE e.created_at_ms>=:win AND e.created_at_ms>tc.closed_at_ms;

-- Q26b. Evidence-after-closure detail
SELECT hex(e.id) AS evidence_id, datetime(e.created_at_ms/1000,'unixepoch') AS evidence_at,
       datetime(tc.closed_at_ms/1000,'unixepoch') AS task_closed_at,
       ROUND((e.created_at_ms-tc.closed_at_ms)/60000.0,1) AS minutes_after_closure,
       substr(t.title,1,55) AS task
FROM evidence e JOIN attempts a ON a.id=e.attempt_id JOIN tasks t ON t.id=a.task_id
JOIN task_closures tc ON tc.task_id=a.task_id
WHERE e.created_at_ms>=:win AND e.created_at_ms>tc.closed_at_ms;

-- =====================================================================
-- Q27. Evidence kind vocabulary (in-window attempt evidence)
-- =====================================================================
SELECT kind, COUNT(*) AS n FROM evidence
WHERE target_entity='attempt' AND created_at_ms>=:win
GROUP BY kind ORDER BY n DESC;

-- =====================================================================
-- Q28.
-- Q27b. Distinct evidence kind values
SELECT COUNT(DISTINCT kind) AS distinct_kinds
FROM evidence WHERE target_entity='attempt' AND created_at_ms>=:win;

-- =====================================================================
-- Q28. Findings disposition and age, in window
-- =====================================================================
SELECT disposition, COUNT(*) AS n,
       ROUND(AVG((:end-created_at_ms)/86400000.0),1) AS avg_age_days,
       ROUND(MAX((:end-created_at_ms)/86400000.0),1) AS max_age_days
FROM findings WHERE created_at_ms>=:win GROUP BY disposition ORDER BY n DESC;

-- =====================================================================
-- Q29. Findings disposition all-time (context)
-- =====================================================================
SELECT disposition, COUNT(*) AS n, ROUND(100.0*COUNT(*)/(SELECT COUNT(*) FROM findings),1) AS pct
FROM findings GROUP BY disposition ORDER BY n DESC;

-- Q29b. All-time findings by repository/disposition (context)
SELECT f.disposition, r.canonical_git_common_dir AS repo, COUNT(*) AS n,
       MIN(datetime(f.created_at_ms/1000,'unixepoch')) AS first_at,
       MAX(datetime(f.created_at_ms/1000,'unixepoch')) AS last_at
FROM findings f JOIN repositories r ON r.id=f.repository_id
GROUP BY f.disposition, r.canonical_git_common_dir ORDER BY f.disposition, repo;

-- =====================================================================
-- Q30. Stages per task, tasks created in window
-- =====================================================================
SELECT cnt AS stages, COUNT(*) AS tasks
FROM (SELECT t.id, (SELECT COUNT(*) FROM stages s WHERE s.task_id=t.id AND s.created_at_ms>=:win) AS cnt
      FROM tasks t WHERE t.created_at_ms>=:win)
GROUP BY cnt ORDER BY cnt;

-- Q30b. Heaviest tasks by stage count, with their attempt count
SELECT hex(t.id) AS task_id, substr(t.title,1,55) AS title,
       (SELECT COUNT(*) FROM stages s WHERE s.task_id=t.id AND s.created_at_ms>=:win) AS stages,
       (SELECT COUNT(*) FROM attempts a WHERE a.task_id=t.id AND a.started_at_ms>=:win) AS attempts
FROM tasks t WHERE t.created_at_ms>=:win
ORDER BY stages DESC LIMIT 5;

-- =====================================================================
-- Q31. Attempts per task, tasks created in window
-- =====================================================================
SELECT cnt AS attempts, COUNT(*) AS tasks
FROM (SELECT t.id, (SELECT COUNT(*) FROM attempts a WHERE a.task_id=t.id AND a.started_at_ms>=:win) AS cnt
      FROM tasks t WHERE t.created_at_ms>=:win)
GROUP BY cnt ORDER BY cnt;

-- =====================================================================
-- Q32. Evidence per completed task (completed in window)
--     (cross-checked by Q52)
-- =====================================================================
SELECT CASE WHEN cnt=0 THEN '0' WHEN cnt<=5 THEN '1-5' WHEN cnt<=10 THEN '6-10'
            WHEN cnt<=20 THEN '11-20' ELSE '21+' END AS evidence_bucket, COUNT(*) AS tasks
FROM (SELECT t.id, (SELECT COUNT(*) FROM evidence e JOIN attempts a ON a.id=e.attempt_id
                    WHERE a.task_id=t.id AND e.created_at_ms>=:win) AS cnt
      FROM tasks t JOIN task_closures tc ON tc.task_id=t.id
      WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win)
GROUP BY evidence_bucket ORDER BY evidence_bucket;

-- Q32b. Total evidence attached to completed tasks, and the average
SELECT COUNT(*) AS evidence_on_completed_tasks, COUNT(DISTINCT t.id) AS completed_tasks_with_evidence
FROM evidence e JOIN attempts a ON a.id=e.attempt_id JOIN tasks t ON t.id=a.task_id
JOIN task_closures tc ON tc.task_id=t.id
WHERE e.created_at_ms>=:win AND t.created_at_ms>=:win AND tc.closed_at_ms>=:win;

-- =====================================================================
-- Q33.
-- Q32c. Completed tasks with zero evidence (detail)
SELECT hex(t.id) AS task_id, substr(t.title,1,70) AS title
FROM tasks t JOIN task_closures tc ON tc.task_id=t.id
WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win
  AND NOT EXISTS (SELECT 1 FROM evidence e JOIN attempts a ON a.id=e.attempt_id
                  WHERE a.task_id=t.id AND e.created_at_ms>=:win)
ORDER BY t.created_at_ms;

-- =====================================================================
-- Q33. Exact duplicate task titles (normalized) within repo, in-window tasks
-- =====================================================================
SELECT r.canonical_git_common_dir AS repo, lower(trim(t.title)) AS normalized_title, COUNT(*) AS n
FROM tasks t JOIN work_items w ON w.id=t.work_item_id
JOIN work_item_repositories wr ON wr.work_item_id=w.id
JOIN repositories r ON r.id=wr.repository_id
WHERE t.created_at_ms>=:win
GROUP BY repo, normalized_title HAVING COUNT(*)>1;

-- =====================================================================
-- Q34. Near-duplicate tasks: whitespace-token Jaccard >= 0.4, same repo
-- =====================================================================
WITH RECURSIVE base AS (
  SELECT t.id, lower(t.title) AS title, r.canonical_git_common_dir AS repo
  FROM tasks t JOIN work_items w ON w.id=t.work_item_id
  JOIN work_item_repositories wr ON wr.work_item_id=w.id
  JOIN repositories r ON r.id=wr.repository_id
  WHERE t.created_at_ms>=:win
),
split(id, repo, rest, tok) AS (
  SELECT id, repo, title || ' ', '' FROM base
  UNION ALL
  SELECT id, repo, substr(rest, instr(rest,' ')+1), substr(rest, 1, instr(rest,' ')-1)
  FROM split WHERE rest <> ''
),
tokens AS (SELECT DISTINCT id, repo, tok FROM split WHERE length(tok)>=4),
sizes AS (SELECT id, COUNT(*) AS n FROM tokens GROUP BY id),
inter AS (SELECT a.id AS a, b.id AS b, COUNT(*) AS n FROM tokens a JOIN tokens b ON a.tok=b.tok AND a.id<b.id GROUP BY a.id,b.id)
SELECT COUNT(*) AS pairs_jaccard_ge_0_4
FROM inter JOIN sizes sa ON sa.id=inter.a JOIN sizes sb ON sb.id=inter.b
JOIN base ba ON ba.id=inter.a JOIN base bb ON bb.id=inter.b
WHERE ba.repo=bb.repo AND 1.0*inter.n/(sa.n+sb.n-inter.n)>=0.4;

-- =====================================================================
-- Q35. Near-duplicate tasks: maximum Jaccard among same-repo pairs
-- =====================================================================
WITH RECURSIVE base AS (
  SELECT t.id, lower(t.title) AS title, r.canonical_git_common_dir AS repo
  FROM tasks t JOIN work_items w ON w.id=t.work_item_id
  JOIN work_item_repositories wr ON wr.work_item_id=w.id
  JOIN repositories r ON r.id=wr.repository_id
  WHERE t.created_at_ms>=:win
),
split(id, repo, rest, tok) AS (
  SELECT id, repo, title || ' ', '' FROM base
  UNION ALL
  SELECT id, repo, substr(rest, instr(rest,' ')+1), substr(rest, 1, instr(rest,' ')-1)
  FROM split WHERE rest <> ''
),
tokens AS (SELECT DISTINCT id, repo, tok FROM split WHERE length(tok)>=4),
sizes AS (SELECT id, COUNT(*) AS n FROM tokens GROUP BY id),
inter AS (SELECT a.id AS a, b.id AS b, COUNT(*) AS n FROM tokens a JOIN tokens b ON a.tok=b.tok AND a.id<b.id GROUP BY a.id,b.id),
scored AS (SELECT 1.0*inter.n/(sa.n+sb.n-inter.n) AS j
           FROM inter JOIN sizes sa ON sa.id=inter.a JOIN sizes sb ON sb.id=inter.b
           JOIN base ba ON ba.id=inter.a JOIN base bb ON bb.id=inter.b WHERE ba.repo=bb.repo)
SELECT ROUND(MAX(j),3) AS max_jaccard, COUNT(*) AS comparable_pairs FROM scored;

-- =====================================================================
-- Q36. Duplicate work-item titles (normalized), in-window work items
-- =====================================================================
SELECT r.canonical_git_common_dir AS repo, lower(trim(w.title)) AS normalized_title, COUNT(*) AS n,
       group_concat(datetime(w.created_at_ms/1000,'unixepoch'),' | ') AS created,
       group_concat(hex(w.id)||':'||(SELECT COUNT(*) FROM tasks t WHERE t.work_item_id=w.id),' | ') AS work_item_id_task_count
FROM work_items w JOIN work_item_repositories wr ON wr.work_item_id=w.id
JOIN repositories r ON r.id=wr.repository_id
WHERE w.created_at_ms>=:win
GROUP BY repo, normalized_title HAVING COUNT(*)>1;

-- =====================================================================
-- Q37. Task deferrals (event time = deferred_at_ms)
-- =====================================================================
SELECT COUNT(*) AS task_deferrals_all,
       SUM(deferred_at_ms>=:win) AS task_deferrals_in_window
FROM task_deferrals;

-- =====================================================================
-- Q38.
-- Q37b. Task deferral detail
SELECT datetime(td.deferred_at_ms/1000,'unixepoch') AS deferred_at,
       datetime(td.until_ms/1000,'unixepoch') AS until_at,
       td.deferred_by_actor, substr(td.reason,1,90) AS reason, substr(t.title,1,55) AS task
FROM task_deferrals td JOIN tasks t ON t.id=td.task_id
ORDER BY td.deferred_at_ms;

-- =====================================================================
-- Q38. Stage deferrals (event time = deferred_at_ms)
-- =====================================================================
SELECT COUNT(*) AS stage_deferrals_all,
       SUM(deferred_at_ms>=:win) AS stage_deferrals_in_window
FROM stage_deferrals;

-- =====================================================================
-- Q39.
-- Q38b. Stage deferral detail
SELECT datetime(sd.deferred_at_ms/1000,'unixepoch') AS deferred_at,
       datetime(sd.until_ms/1000,'unixepoch') AS until_at,
       sd.deferred_by_actor, substr(sd.reason,1,90) AS reason,
       substr(t.title,1,55) AS task, substr(s.title,1,45) AS stage
FROM stage_deferrals sd JOIN tasks t ON t.id=sd.task_id JOIN stages s ON s.id=sd.stage_id
ORDER BY sd.deferred_at_ms;

-- =====================================================================
-- Q39. Attempt blockers  [v6 ONLY — table absent in fleet v5]
-- =====================================================================
SELECT COUNT(*) AS attempt_blockers_all,
       SUM(recorded_at_ms>=:win) AS attempt_blockers_in_window,
       COUNT(DISTINCT class) AS classes
FROM attempt_blockers;
SELECT class, COUNT(*) AS n FROM attempt_blockers WHERE recorded_at_ms>=:win GROUP BY class;
SELECT substr(unblock_action,1,110) AS unblock_action, COUNT(*) AS n
FROM attempt_blockers WHERE recorded_at_ms>=:win GROUP BY unblock_action ORDER BY n DESC;

-- =====================================================================
-- Q40.
-- Q39b. Blockers by repository and by attempt outcome  [v6 ONLY]
SELECT r.canonical_git_common_dir AS repo, COUNT(*) AS n
FROM attempt_blockers b JOIN attempts a ON a.id=b.attempt_id JOIN tasks t ON t.id=a.task_id
JOIN work_items w ON w.id=t.work_item_id JOIN work_item_repositories wr ON wr.work_item_id=w.id
JOIN repositories r ON r.id=wr.repository_id
WHERE b.recorded_at_ms>=:win GROUP BY r.canonical_git_common_dir;
SELECT COUNT(*) AS blockers, SUM(a.execution_outcome='blocked') AS blocked_attempts
FROM attempt_blockers b JOIN attempts a ON a.id=b.attempt_id
WHERE b.recorded_at_ms>=:win;

-- =====================================================================
-- Q40. Review rejections: in-window attempts vs review events in window
-- =====================================================================
SELECT COUNT(*) AS rejections_attempt_started_in_window
FROM attempts WHERE started_at_ms>=:win AND review_state='rejected'
UNION ALL
SELECT COUNT(*) FROM attempts WHERE review_state='rejected' AND reviewed_at_ms>=:win
UNION ALL
SELECT COUNT(*) FROM attempts WHERE review_state='rejected' AND reviewed_at_ms>=:win AND started_at_ms<:win;

-- Q40b. Stages that received a rejection among in-window attempts
SELECT substr(t.title,1,55) AS task, substr(s.title,1,45) AS stage,
       COUNT(*) AS attempts, SUM(a.review_state='rejected') AS rejected,
       SUM(a.review_state='accepted') AS accepted
FROM attempts a JOIN tasks t ON t.id=a.task_id JOIN stages s ON s.id=a.stage_id
WHERE a.started_at_ms>=:win
  AND s.id IN (SELECT stage_id FROM attempts WHERE started_at_ms>=:win AND review_state='rejected')
GROUP BY s.id ORDER BY rejected DESC;

-- =====================================================================
-- Q41. Worktree bindings (event time = bound_at_ms) and worktrees registered
-- =====================================================================
SELECT (SELECT COUNT(*) FROM worktree_work_item_bindings) AS bindings_all,
       (SELECT COUNT(*) FROM worktree_work_item_bindings WHERE bound_at_ms>=:win) AS bindings_in_window,
       (SELECT COUNT(*) FROM worktrees) AS worktrees_all;

-- =====================================================================
-- Q42. Evidence waivers  [v6 ONLY — table absent in fleet v5]
-- =====================================================================
SELECT COUNT(*) AS waivers_all, SUM(waived_at_ms>=:win) AS waivers_in_window
FROM attempt_evidence_waivers;

-- =====================================================================
-- Q43.
-- Q42b. Waiver detail  [v6 ONLY]
SELECT datetime(x.waived_at_ms/1000,'unixepoch') AS waived_at, x.waived_by_actor,
       substr(x.reason,1,80) AS reason, substr(t.title,1,45) AS task, substr(s.title,1,45) AS stage,
       r.canonical_git_common_dir AS repo
FROM attempt_evidence_waivers x JOIN attempts a ON a.id=x.attempt_id
JOIN tasks t ON t.id=a.task_id JOIN stages s ON s.id=a.stage_id
JOIN work_items w ON w.id=t.work_item_id
JOIN work_item_repositories wr ON wr.work_item_id=w.id
JOIN repositories r ON r.id=wr.repository_id
ORDER BY x.waived_at_ms;

-- =====================================================================
-- Q43. Evidence artifacts  [v6 ONLY — table absent in fleet v5]
-- =====================================================================
SELECT COUNT(*) AS artifacts_all, SUM(recorded_at_ms>=:win) AS artifacts_in_window,
       COUNT(DISTINCT media_type) AS media_types
FROM evidence_artifacts;

-- =====================================================================
-- Q44.
-- Q43b. Artifacts by task  [v6 ONLY]
SELECT substr(t.title,1,60) AS task, COUNT(*) AS artifacts, COUNT(DISTINCT ea.evidence_id) AS evidence_items
FROM evidence_artifacts ea JOIN evidence e ON e.id=ea.evidence_id
JOIN attempts a ON a.id=e.attempt_id JOIN tasks t ON t.id=a.task_id
WHERE ea.recorded_at_ms>=:win GROUP BY t.id ORDER BY artifacts DESC;

-- =====================================================================
-- Q44. CROSS-CHECK adoption #1: work items, direct vs per-repo sum
-- =====================================================================
SELECT (SELECT COUNT(*) FROM work_items WHERE created_at_ms>=:win) AS direct_count,
       (SELECT COUNT(*) FROM (SELECT DISTINCT w.id FROM work_items w
          JOIN work_item_repositories wr ON wr.work_item_id=w.id
          JOIN repositories r ON r.id=wr.repository_id
          WHERE w.created_at_ms>=:win)) AS via_repo_join;

-- =====================================================================
-- Q45. CROSS-CHECK adoption #2: tasks, direct vs grouped-by-work-item sum
-- =====================================================================
SELECT (SELECT COUNT(*) FROM tasks WHERE created_at_ms>=:win) AS direct_count,
       (SELECT SUM(n) FROM (SELECT t.work_item_id, COUNT(*) AS n FROM tasks t
          WHERE t.created_at_ms>=:win GROUP BY t.work_item_id)) AS sum_per_work_item;

-- =====================================================================
-- Q46. CROSS-CHECK adoption #3: attempts vs claims (1:1 by schema)
-- =====================================================================
SELECT (SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win) AS attempts_direct,
       (SELECT COUNT(*) FROM claims WHERE acquired_at_ms>=:win) AS claims_in_window,
       (SELECT COUNT(*) FROM attempts a JOIN claims c ON c.attempt_id=a.id
        WHERE a.started_at_ms>=:win) AS attempts_joined_to_claims;

-- =====================================================================
-- Q47. CROSS-CHECK adoption #4: evidence, direct vs evidence-side distinct attempts
-- =====================================================================
SELECT (SELECT COUNT(*) FROM evidence WHERE target_entity='attempt' AND created_at_ms>=:win) AS evidence_direct,
       (SELECT COUNT(*) FROM evidence e JOIN attempts a ON a.id=e.attempt_id
        WHERE a.started_at_ms>=:win AND e.created_at_ms>=:win) AS on_attempts_started_in_window,
       (SELECT COUNT(*) FROM evidence e WHERE e.target_entity='attempt' AND e.created_at_ms>=:win
          AND e.attempt_id IN (SELECT id FROM attempts WHERE started_at_ms<:win)) AS on_attempts_started_pre_window;

-- =====================================================================
-- Q48. CROSS-CHECK friction #1: no-evidence attempts, anti-join vs subtraction
-- =====================================================================
SELECT (SELECT COUNT(*) FROM attempts a WHERE a.started_at_ms>=:win
          AND NOT EXISTS (SELECT 1 FROM evidence e WHERE e.attempt_id=a.id AND e.created_at_ms>=:win)) AS no_evidence_antijoin,
       (SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win)
       - (SELECT COUNT(DISTINCT e.attempt_id) FROM evidence e JOIN attempts a ON a.id=e.attempt_id
          WHERE a.started_at_ms>=:win AND e.created_at_ms>=:win) AS no_evidence_by_subtraction;

-- =====================================================================
-- Q49. CROSS-CHECK friction #2: zero-attempt required stages, join vs subtraction
-- =====================================================================
SELECT (SELECT COUNT(*) FROM stages s WHERE s.created_at_ms>=:win AND s.required=1
          AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.stage_id=s.id AND a.started_at_ms>=:win)) AS zero_attempt_stages_antijoin,
       (SELECT COUNT(*) FROM stages WHERE created_at_ms>=:win AND required=1)
       - (SELECT COUNT(DISTINCT a.stage_id) FROM attempts a JOIN stages s ON s.id=a.stage_id
          WHERE s.created_at_ms>=:win AND s.required=1 AND a.started_at_ms>=:win) AS zero_attempt_stages_subtraction;

-- =====================================================================
-- Q50. CROSS-CHECK friction #3a: pending reviews, review_state vs review-time columns
-- =====================================================================
SELECT (SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win AND review_state='pending_review') AS pending_by_state,
       (SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win AND lifecycle='submitted'
          AND execution_outcome='succeeded' AND review_state IS NOT NULL AND reviewed_at_ms IS NULL) AS pending_by_review_columns;

-- =====================================================================
-- Q51. CROSS-CHECK friction #3b: active claims, claims vs active attempts
-- =====================================================================
SELECT (SELECT COUNT(*) FROM claims WHERE acquired_at_ms>=:win AND ended_at_ms IS NULL) AS active_claims,
       (SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win AND lifecycle='active') AS active_attempts;

-- =====================================================================
-- Q52. CROSS-CHECK friction #4: completed tasks with zero evidence, histogram vs anti-join
-- =====================================================================
SELECT (SELECT COUNT(*) FROM tasks t JOIN task_closures tc ON tc.task_id=t.id
        WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win
          AND NOT EXISTS (SELECT 1 FROM evidence e JOIN attempts a ON a.id=e.attempt_id
                          WHERE a.task_id=t.id AND e.created_at_ms>=:win)) AS completed_zero_evidence_antijoin,
       (SELECT COUNT(*) FROM (SELECT t.id,
          (SELECT COUNT(*) FROM evidence e JOIN attempts a ON a.id=e.attempt_id WHERE a.task_id=t.id AND e.created_at_ms>=:win) AS cnt
          FROM tasks t JOIN task_closures tc ON tc.task_id=t.id
          WHERE t.created_at_ms>=:win AND tc.closed_at_ms>=:win) WHERE cnt=0) AS completed_zero_evidence_histogram;

-- =====================================================================
-- Q53. CROSS-CHECK friction #5: retries, attempt_number>1 vs attempts-minus-stages
-- =====================================================================
SELECT (SELECT COUNT(*) FROM attempts a JOIN stages s ON s.id=a.stage_id
        WHERE s.created_at_ms>=:win AND a.started_at_ms>=:win) AS attempts_on_in_window_stages,
       (SELECT COUNT(DISTINCT a.stage_id) FROM attempts a JOIN stages s ON s.id=a.stage_id
        WHERE s.created_at_ms>=:win AND a.started_at_ms>=:win) AS distinct_stages_attempted,
       (SELECT COUNT(*) FROM attempts a JOIN stages s ON s.id=a.stage_id
        WHERE s.created_at_ms>=:win AND a.started_at_ms>=:win AND a.attempt_number>1) AS attempts_beyond_first,
       (SELECT COUNT(*) FROM attempts a JOIN stages s ON s.id=a.stage_id
        WHERE s.created_at_ms>=:win AND a.started_at_ms>=:win)
       - (SELECT COUNT(DISTINCT a.stage_id) FROM attempts a JOIN stages s ON s.id=a.stage_id
          WHERE s.created_at_ms>=:win AND a.started_at_ms>=:win) AS attempts_minus_attempted_stages;

-- Q53b. The same retry count across ALL stages (including pre-window stages)
SELECT (SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win AND attempt_number>1) AS attempts_beyond_first_all_stages,
       (SELECT COUNT(*) FROM attempts WHERE started_at_ms>=:win)
       - (SELECT COUNT(DISTINCT stage_id) FROM attempts WHERE started_at_ms>=:win) AS extra_vs_distinct_attempted_stages;

-- =====================================================================
-- Q54. CROSS-CHECK dogfood separation: dogfood vs non-dogfood work items
-- =====================================================================
SELECT (SELECT COUNT(*) FROM work_items w JOIN work_item_repositories wr ON wr.work_item_id=w.id
          JOIN repositories r ON r.id=wr.repository_id
          WHERE w.created_at_ms>=:win AND r.canonical_git_common_dir LIKE '%/Projects/olorin/.git') AS dogfood_work_items,
       (SELECT COUNT(*) FROM work_items w JOIN work_item_repositories wr ON wr.work_item_id=w.id
          JOIN repositories r ON r.id=wr.repository_id
          WHERE w.created_at_ms>=:win AND r.canonical_git_common_dir NOT LIKE '%/Projects/olorin/.git') AS non_dogfood_work_items;

-- =====================================================================
-- Q55. Optional stages ever used (all-time context; answer expected 0)
-- =====================================================================
SELECT required, COUNT(*) AS n FROM stages GROUP BY required;
