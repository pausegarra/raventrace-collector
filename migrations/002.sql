ALTER TABLE usage_events ADD COLUMN exec_metadata TEXT;
CREATE INDEX exec_threads ON usage_events(thread_id) WHERE source_format='exec_jsonl';

-- A rollout can contain several responses for one completed Exec turn.
CREATE TABLE exec_matches(
    event_id INTEGER PRIMARY KEY REFERENCES usage_events(id),
    exec_id INTEGER NOT NULL REFERENCES usage_events(id)
);
CREATE INDEX exec_owner ON exec_matches(exec_id);
CREATE TRIGGER match_exec AFTER INSERT ON exec_matches BEGIN
    UPDATE sync_outbox SET pending=1,revision=revision+1,attempts=0,next_attempt=0
    WHERE event_id=new.event_id;
END;
CREATE TRIGGER refresh_exec AFTER UPDATE OF exec_metadata ON usage_events BEGIN
    INSERT OR IGNORE INTO dirty VALUES(2);
    UPDATE sync_outbox SET pending=1,revision=revision+1,attempts=0,next_attempt=0
    WHERE event_id=new.id OR event_id IN (SELECT event_id FROM exec_matches WHERE exec_id=new.id);
END;
DROP VIEW effective;
CREATE VIEW effective AS SELECT e.*,a.*,t.session_id,t.parent_thread_id,t.originator,
    t.agent_name,t.agent_role,t.depth,t.depth>0 is_subagent,t.root,t.project,t.project_id,
    t.project_confidence,t.project_method,t.repository,t.project_root,t.project_group,t.worktree,
    t.branch,t.commit_hash,t.cwd,d.id device_id,d.name device,'codex' provider,
    CASE WHEN e.exec_metadata IS NOT NULL OR x.exec_id IS NOT NULL OR t.originator='codex_exec'
        THEN 'codex_exec' END runtime,
    CASE WHEN a.application IS NULL THEN 'unknown' WHEN a.application_method='origin_inferred'
        THEN 'low' ELSE 'high' END application_confidence,
    json_extract(coalesce(e.exec_metadata,j.exec_metadata),'$.workflow_id') workflow_id,
    json_extract(coalesce(e.exec_metadata,j.exec_metadata),'$.workflow') workflow,
    json_extract(coalesce(e.exec_metadata,j.exec_metadata),'$.run_id') run_id,
    json_extract(coalesce(e.exec_metadata,j.exec_metadata),'$.node_id') node_id,
    json_extract(coalesce(e.exec_metadata,j.exec_metadata),'$.node') node,
    json_extract(coalesce(e.exec_metadata,j.exec_metadata),'$.repair') repair,
    json_extract(e.exec_metadata,'$.model_source') model_source,
    coalesce(json_extract(e.exec_metadata,'$.timestamp_source'),'event') timestamp_source
 FROM usage_events e JOIN threads t ON t.id=e.thread_id
    JOIN attribution a ON a.event_id=e.id CROSS JOIN devices d
    LEFT JOIN exec_matches x ON x.event_id=e.id
    LEFT JOIN usage_events j ON j.id=x.exec_id
    WHERE e.active=1;
INSERT INTO schema_migrations(version) VALUES(2);
PRAGMA user_version=2;
