-- ?1: host time; ?2: oldest handoff; ?3: optional project for local routing.
-- The consent queue is bounded and invalidated on unassignment. Count only
-- single-turn roots: a question and its replies are not independent tasks,
-- and a single run's bill is not the price of a multi-model conversation.
WITH recent AS MATERIALIZED (
    SELECT root FROM council_learning_roots ORDER BY rowid DESC LIMIT 256
)
SELECT b.work,b.run,b.session,t.phase,t.read_only,u.model,u.cost,u.checked_ms,
    CASE WHEN o.outcome IN ('failed','rework') THEN o.outcome
         WHEN o.outcome='verified' AND b.status='verified' AND o.build_id=e.build_id
           AND EXISTS (SELECT 1 FROM council_outcomes d WHERE d.work_id=o.work_id
             AND d.revision=(SELECT max(v.revision) FROM council_outcomes v
                 WHERE v.work_id=o.work_id AND v.revision<o.revision)
             AND d.outcome='delivered' AND d.build_id=o.build_id
             AND d.at_ms BETWEEN b.created_ms AND o.at_ms AND d.evidence<>'') THEN 'verified'
         ELSE 'unknown' END,coalesce(o.at_ms,c.checked_ms)
-- Force the small consent queue to drive point lookups, not a scan of all
-- historic top-level entries (including every unrelated idea and result).
FROM recent CROSS JOIN council_entries e ON e.id=recent.root AND e.source_id IS NULL
CROSS JOIN council_bound_runs b ON b.work=recent.root
JOIN council_receipts r ON r.request_id=b.request AND r.operation='submit'
JOIN council_turn_limits t ON t.request=b.request
JOIN council_handoffs h ON h.work=b.work AND h.phase=t.phase
LEFT JOIN council_model_usage u ON u.work=b.work AND u.run=b.run AND u.checked_ms BETWEEN b.created_ms AND ?1
LEFT JOIN council_run_checks c ON c.work=b.work AND c.run=b.run AND c.done=1
    AND c.checked_ms BETWEEN b.created_ms AND ?1
-- A later acceptance cannot erase a return, or transfer an earlier build's
-- approval. Counts are user judgments, never technical experiment evidence.
LEFT JOIN council_outcomes o ON o.work_id=b.work AND o.revision=(
    SELECT x.revision FROM council_outcomes x WHERE x.work_id=b.work
      AND x.revision<=b.revision AND x.at_ms BETWEEN b.created_ms AND ?1
      AND x.build_id<>'' AND x.evidence<>''
    ORDER BY x.outcome IN ('failed','rework') DESC,x.revision DESC LIMIT 1)
WHERE b.created_ms BETWEEN ?2 AND ?1 AND b.project IS NOT NULL
  AND (?3 IS NULL OR b.project=?3) AND b.run<>'' AND b.session<>''
  AND t.phase IN ('plan','implement','review') AND (o.work_id IS NOT NULL OR c.work IS NOT NULL)
  AND NOT EXISTS (SELECT 1 FROM council_receipts other WHERE other.run_id=b.run
      AND other.status='accepted' AND other.request_id<>b.request)
  AND NOT EXISTS (SELECT 1 FROM council_entries child JOIN council_receipts cr ON cr.request_id=child.request_id
      WHERE child.source_id=b.work AND child.kind='work' AND cr.status<>'rejected')
  AND NOT EXISTS (SELECT 1 FROM council_policy_assignments a WHERE a.root=b.request)
  AND (?3 IS NULL OR NOT EXISTS (SELECT 1 FROM council_learning_cases l WHERE l.root=b.work AND l.trial=1))
ORDER BY b.created_ms DESC,b.work
