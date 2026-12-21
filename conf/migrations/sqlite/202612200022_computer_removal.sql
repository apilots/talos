-- Keep revoked identities separate from live, credential-bearing registrations.
ALTER TABLE computer_deletions ADD COLUMN instance_id TEXT;
ALTER TABLE computer_deletions ADD COLUMN generation INTEGER;
CREATE UNIQUE INDEX deleted_instance ON computer_deletions(instance_id) WHERE instance_id IS NOT NULL;

INSERT INTO computer_deletions(node_id,owner_user_id,deleted_at,instance_id,generation)
SELECT node_id,owner_user_id,0,instance_id,generation FROM managed_worker_deletions WHERE true
ON CONFLICT(node_id) DO UPDATE SET instance_id=excluded.instance_id,generation=excluded.generation,
    owner_user_id=CASE WHEN owner_user_id=excluded.owner_user_id THEN owner_user_id END;
DROP TABLE managed_worker_deletions;

-- NULL means no local retirement. Negative bounds mark completed retirement.
ALTER TABLE computer_deletions ADD COLUMN session_limit INTEGER;
ALTER TABLE computer_deletions ADD COLUMN project_limit INTEGER;
INSERT INTO computer_deletions(node_id,owner_user_id,deleted_at,session_limit,project_limit)
SELECT r.node_id,r.owner_user_id,0,
    CASE WHEN r.finalized THEN -1 ELSE coalesce(max(s.id),0) END,
    CASE WHEN r.finalized THEN -1 ELSE coalesce(max(p.id),0) END
FROM local_computer_retirements r
LEFT JOIN local_computer_retirement_resources b ON b.node_id=r.node_id
LEFT JOIN sessions s ON b.kind='session' AND b.resource_id=s.session_key AND s.user_id=r.owner_user_id
LEFT JOIN projects p ON b.kind='project' AND b.resource_id=p.project_id AND p.user_id=r.owner_user_id
GROUP BY r.node_id,r.owner_user_id
ON CONFLICT(node_id) DO UPDATE SET session_limit=excluded.session_limit,project_limit=excluded.project_limit,
    owner_user_id=CASE WHEN owner_user_id=excluded.owner_user_id THEN owner_user_id END;
DROP TABLE local_computer_retirement_resources;
DROP TABLE local_computer_retirements;
