-- v1 never recorded the reason for a stop. Treat it conservatively as a
-- withdrawal. Never change the treatment already approved by a user.
INSERT INTO council_learning_changes
    (id,project,phase,kind,state,revision,proposed_ms,adopted_ms,version,protocol,result)
SELECT id,project,phase,kind,state,revision,proposed_ms,adopted_ms,1,1,
       CASE WHEN state='withdrawn' THEN 'withdrawn' END
FROM council_learning_v1_changes;
INSERT INTO council_learning_cases(root,change_id,trial,work,signal,observed_ms)
SELECT root,change_id,trial,work,signal,observed_ms FROM council_learning_v1_cases;
DROP TABLE council_learning_v1_cases;
DROP TABLE council_learning_v1_changes;
UPDATE council_learning_meta SET version=2 WHERE id=1;
