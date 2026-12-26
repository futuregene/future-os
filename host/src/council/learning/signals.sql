-- ?1: host time. ?2: a pinned change, or NULL for discovery. A busy project
-- can age out of discovery, but never push a live trial out of monitoring.
WITH RECURSIVE recent AS (
    SELECT root FROM council_learning_roots WHERE ?2 IS NULL ORDER BY rowid DESC LIMIT 256
), roots AS (
    SELECT root FROM recent WHERE NOT EXISTS
        (SELECT 1 FROM council_learning_cases c WHERE c.root=recent.root)
    UNION ALL
    SELECT root FROM council_learning_cases WHERE change_id=?2 AND trial=1
), edges AS NOT MATERIALIZED (
    SELECT b.*, e.source_id, h.phase, r.operation
    FROM council_bound_runs b JOIN council_entries e ON e.id=b.work
    JOIN council_receipts r ON r.request_id=b.request JOIN council_handoffs h ON h.work=b.work
    WHERE b.project IS NOT NULL AND b.created_ms BETWEEN 0 AND ?1 AND b.run<>''
      AND NOT EXISTS (SELECT 1 FROM council_receipts d WHERE d.run_id=b.run
          AND d.status='accepted' AND d.request_id<>b.request)
), path(root,work,project,phase,session,created,depth) AS (
    SELECT roots.root,b.work,b.project,b.phase,b.session,b.created_ms,1
    FROM roots JOIN edges b ON b.work=roots.root
    WHERE b.source_id IS NULL AND b.operation='submit' AND b.phase IN ('plan','implement','review')
      AND (?2 IS NOT NULL OR (b.created_ms>=?3 AND NOT EXISTS (
          SELECT 1 FROM council_learning_changes i WHERE i.project=b.project AND i.phase=b.phase)))
    UNION ALL
    SELECT p.root,b.work,p.project,p.phase,p.session,b.created_ms,p.depth+1
    FROM path p JOIN edges b ON b.source_id=p.work
    WHERE p.depth<32 AND b.operation='answer' AND b.project=p.project AND b.phase=p.phase
      AND b.session=p.session AND b.created_ms>=p.created
      AND NOT EXISTS (SELECT 1 FROM council_entries s JOIN council_receipts r ON r.request_id=s.request_id
          WHERE s.source_id=p.work AND s.kind='work' AND s.id<>b.work AND r.status<>'rejected')
)
SELECT p.root,p.work,p.project,p.phase,
       coalesce(o.outcome, CASE WHEN e.status='failed' THEN 'interrupted' ELSE 'ended' END) AS signal,
       coalesce(o.at_ms,c.checked_ms) AS observed
FROM path p JOIN council_entries e ON e.id=p.work
LEFT JOIN council_run_checks c ON c.work=p.work AND c.run=e.run_id AND c.done=1
    AND c.checked_ms BETWEEN p.created AND ?1
LEFT JOIN council_outcomes o ON o.work_id=p.work AND o.revision=(
    SELECT x.revision FROM council_outcomes x WHERE x.work_id=p.work AND x.revision<=e.revision
      AND x.at_ms BETWEEN p.created AND ?1 AND x.outcome IN ('failed','rework')
      AND x.build_id<>'' AND x.evidence<>'' ORDER BY x.revision LIMIT 1)
WHERE (o.work_id IS NOT NULL OR c.work IS NOT NULL)
  AND NOT EXISTS (SELECT 1 FROM council_entries child JOIN council_receipts r ON r.request_id=child.request_id
      WHERE child.source_id=p.work AND child.kind='work' AND r.status<>'rejected')
ORDER BY observed DESC,p.root
