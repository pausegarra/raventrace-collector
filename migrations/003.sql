ALTER TABLE attribution ADD COLUMN runtime_hint TEXT;
DROP VIEW effective;
CREATE VIEW effective AS SELECT e.*,a.*,t.session_id,t.parent_thread_id,t.originator,
    t.agent_name,t.agent_role,t.depth,t.depth>0 is_subagent,t.root,t.project,t.project_id,
    t.project_confidence,t.project_method,t.repository,t.project_root,t.project_group,t.worktree,
    t.branch,t.commit_hash,t.cwd,d.id device_id,d.name device,'codex' provider,
    CASE WHEN e.exec_metadata IS NOT NULL OR x.exec_id IS NOT NULL
        THEN 'codex_exec' ELSE a.runtime_hint END runtime,
    CASE WHEN e.source_format!='exec_jsonl' THEN e.explicit_app END turn_originator,
    CASE WHEN a.application IS NULL OR a.application_method='unknown' THEN 'unknown' WHEN a.application_method='origin_inferred'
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
INSERT INTO schema_migrations(version) VALUES(3);
PRAGMA user_version=3;
