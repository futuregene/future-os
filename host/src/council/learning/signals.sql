-- ?1: host time. ?2: a pinned change, or NULL for discovery. A busy project
-- can age out of discovery, but never push a live trial out of monitoring.
WITH RECURSIVE recent AS (
    SELECT l.root,l.generation FROM council_learning_roots l WHERE ?2 IS NULL AND l.generation>=0
      AND NOT EXISTS (SELECT 1 FROM council_learning_cases c WHERE c.root=l.root)
    ORDER BY l.rowid DESC LIMIT 256
), roots AS (
    SELECT root,generation FROM recent
    UNION ALL
    SELECT root,NULL FROM council_learning_cases WHERE change_id=?2 AND trial=1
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
      AND (?2 IS NOT NULL OR (b.created_ms>=?3 AND roots.generation=coalesce((
          SELECT CASE WHEN i.state='withdrawn' THEN i.version ELSE -1 END
          FROM council_learning_changes i WHERE i.project=b.project AND i.phase=b.phase
          ORDER BY i.version DESC LIMIT 1),0)))
    UNION ALL
    SELECT p.root,b.work,p.project,p.phase,p.session,b.created_ms,p.depth+1
    FROM path p JOIN edges b ON b.source_id=p.work
    WHERE p.depth<32 AND b.operation='answer' AND b.project=p.project AND b.phase=p.phase
      AND b.session=p.session AND b.created_ms>=p.created
      AND NOT EXISTS (SELECT 1 FROM council_entries s JOIN council_receipts r ON r.request_id=s.request_id
          WHERE s.source_id=p.work AND s.kind='work' AND s.id<>b.work AND r.status<>'rejected')
)
SELECT p.root,p.work,p.project,p.phase,
       coalesce(o.outcome, CASE WHEN s.outcome IN ('failed','rework') THEN s.outcome
           WHEN report.outcome IN ('fail','hardFail') THEN 'failed'
           WHEN e.status='failed' THEN 'interrupted' ELSE 'ended' END) AS signal,
       coalesce(o.at_ms,s.observed,report.measured_ms,c.checked_ms) AS observed,p.depth,
       coalesce(t.control,0),
       p.depth=1 AND o.work_id IS NULL AND e.status<>'failed'
           AND coalesce(s.outcome='verified',report.outcome='pass' AND a.digest=substr(report.target,8),0)
           AND coalesce(report.outcome,'pass')='pass'
           AND (u.model IS NULL OR s.model IS NULL OR u.model=s.model),
       coalesce(u.model,s.model),
       CASE WHEN p.depth=1 AND (s.cost IS NULL OR u.cost IS NULL OR s.cost=u.cost)
         AND coalesce(u.cost,s.cost) BETWEEN 0 AND 9007199254740991 THEN coalesce(u.cost,s.cost) END,
       report.event_id IS NOT NULL
FROM path p JOIN council_entries e ON e.id=p.work
LEFT JOIN council_run_checks c ON c.work=p.work AND c.run=e.run_id AND c.done=1
    AND c.checked_ms BETWEEN p.created AND ?1
LEFT JOIN council_outcomes o ON o.work_id=p.work AND o.revision=(
    SELECT x.revision FROM council_outcomes x WHERE x.work_id=p.work AND x.revision<=e.revision
      AND x.at_ms BETWEEN p.created AND ?1 AND x.outcome IN ('failed','rework')
      AND x.build_id<>'' AND x.evidence<>'' ORDER BY x.revision LIMIT 1)
-- Held-out measurements are joined only by exact run, work and scope.
-- An acceptance button is not a technical pass. No release credit for
-- continuation chains: one terminal bill cannot price the entire chain.
LEFT JOIN council_learning_cases t ON t.root=p.root AND t.change_id=?2 AND t.trial=1
LEFT JOIN council_model_usage u ON u.work=t.root AND u.run=e.run_id AND u.model IS NOT NULL
    AND u.checked_ms BETWEEN p.created AND ?1
LEFT JOIN council_policy_samples s ON s.run=e.run_id AND s.project=p.project AND s.phase=p.phase
    AND t.root IS NOT NULL AND s.root IN (t.root,e.request_id)
    AND s.observed BETWEEN p.created AND ?1 AND s.basis IS NULL
    AND NOT EXISTS (SELECT 1 FROM council_policy_assignments a WHERE a.root IN (t.root,e.request_id))
LEFT JOIN council_artifact_bindings a ON a.work=p.work AND a.build=e.build_id AND t.root IS NOT NULL
    AND e.status IN ('delivered','verified') AND a.revision<=e.revision
LEFT JOIN council_care_reports report ON report.source_id=p.session AND report.window_id=e.run_id
    AND report.event_id='inline/'||p.work||'/'||a.revision AND report.target=a.build
    AND report.disposition='current' AND report.measured_ms BETWEEN p.created AND ?1
    AND EXISTS (SELECT 1 FROM council_care_versions v WHERE v.duty_id=report.duty_id
        AND v.generation=report.generation AND v.since_ms<p.created
        AND json_extract(v.definition,'$.projectId')=p.project
        AND json_extract(v.definition,'$.sourceId')=p.session
        AND json_extract(v.definition,'$.target')=a.build
        AND json_extract(v.definition,'$.check')='council:inline-sha256:v1')
WHERE (o.work_id IS NOT NULL OR c.work IS NOT NULL OR s.run IS NOT NULL OR report.event_id IS NOT NULL)
  AND NOT EXISTS (SELECT 1 FROM council_entries child JOIN council_receipts r ON r.request_id=child.request_id
      WHERE child.source_id=p.work AND child.kind='work' AND r.status<>'rejected')
ORDER BY observed DESC,p.root
