CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,
    applied_at TEXT DEFAULT CURRENT_TIMESTAMP);
INSERT INTO schema_migrations(version)
    VALUES(1);
CREATE TABLE devices(id TEXT PRIMARY KEY, name TEXT, hostname TEXT, os TEXT, os_version TEXT,
    arch TEXT, version TEXT, timezone TEXT,registered TEXT DEFAULT CURRENT_TIMESTAMP,
    last_success TEXT);
CREATE TABLE threads(id TEXT PRIMARY KEY,session_id TEXT,parent_thread_id TEXT,
    forked_from_id TEXT,originator TEXT,creator_account_id TEXT,creator_user_id TEXT,cwd TEXT,
    repository TEXT,branch TEXT,commit_hash TEXT,agent_name TEXT,agent_role TEXT,metadata TEXT,
    root TEXT,depth INTEGER,project TEXT,project_root TEXT,project_group TEXT,project_method TEXT,
    worktree TEXT,
 project_id TEXT GENERATED ALWAYS AS(project),
 project_confidence TEXT GENERATED ALWAYS AS(CASE project_method WHEN 'manual' THEN 'high'
    WHEN 'assignment' THEN 'high' WHEN 'git' THEN 'medium' WHEN 'root' THEN 'medium'
    WHEN 'cwd' THEN 'low' ELSE 'unknown' END));
CREATE TABLE source_files(identity TEXT PRIMARY KEY,path TEXT,canonical TEXT,size INTEGER,
    mtime TEXT,offset INTEGER,signature TEXT,state TEXT,parser INTEGER,processed TEXT,
    errors INTEGER,status TEXT,thread_id TEXT,archived INTEGER,last_valid INTEGER);
CREATE TABLE usage_events(id INTEGER PRIMARY KEY,event_key TEXT UNIQUE NOT NULL,
    thread_id TEXT NOT NULL REFERENCES threads(id),turn_id TEXT,root_turn_id TEXT,response_id TEXT,
    model TEXT,reasoning_effort TEXT,service_tier TEXT,plan_type TEXT,input_tokens INTEGER,
    cached_input_tokens INTEGER,output_tokens INTEGER,reasoning_output_tokens INTEGER,
    total_tokens INTEGER,occurred_at TEXT,source_format TEXT,explicit_account TEXT,
    explicit_app TEXT,collected_at TEXT DEFAULT CURRENT_TIMESTAMP,
uncached_input_tokens INTEGER GENERATED ALWAYS AS(max(input_tokens-cached_input_tokens,0)),
non_reasoning_output_tokens INTEGER GENERATED ALWAYS AS(max(output_tokens-reasoning_output_tokens,
    0)),
cache_hit_ratio REAL GENERATED ALWAYS AS(min(cached_input_tokens,
    input_tokens)*1.0/nullif(input_tokens,0)),
active INTEGER DEFAULT 1);
CREATE INDEX by_turn ON usage_events(thread_id,turn_id,source_format);
CREATE INDEX by_date ON usage_events(occurred_at);
CREATE TABLE attribution(event_id INTEGER PRIMARY KEY REFERENCES usage_events(id),
    application TEXT,application_method TEXT,account TEXT,account_id TEXT,user_id TEXT,
    profile_id TEXT,account_method TEXT,confidence TEXT,conflict TEXT,cost_pico INTEGER,
    currency TEXT,pricing_version TEXT);
CREATE TABLE collection_runs(id INTEGER PRIMARY KEY,finished TEXT DEFAULT CURRENT_TIMESTAMP,
    report TEXT);
CREATE TABLE sync_outbox(event_id INTEGER PRIMARY KEY REFERENCES usage_events(id),
    revision INTEGER DEFAULT 1,pending INTEGER DEFAULT 1,attempts INTEGER DEFAULT 0,
    next_attempt INTEGER DEFAULT 0,last_sync TEXT);
CREATE INDEX pending ON sync_outbox(pending,next_attempt);
CREATE TRIGGER enqueue AFTER INSERT ON attribution WHEN (SELECT active
    FROM usage_events
    WHERE id=new.event_id)=1 BEGIN
 INSERT INTO sync_outbox(event_id)
    VALUES(new.event_id);
END;
CREATE TRIGGER correct AFTER UPDATE ON attribution BEGIN
 UPDATE sync_outbox SET pending=1,revision=revision+1,attempts=0,next_attempt=0
    WHERE event_id=new.event_id;
END;
CREATE TRIGGER retire AFTER UPDATE OF active ON usage_events WHEN old.active!=new.active BEGIN
 UPDATE sync_outbox SET pending=1,revision=revision+1,attempts=0,next_attempt=0
    WHERE event_id=new.id;
END;
CREATE VIEW effective AS SELECT e.*,a.*,t.session_id,t.parent_thread_id,t.originator,
    t.agent_name,t.agent_role,t.depth,t.depth>0 is_subagent,t.root,t.project,t.project_id,
    t.project_confidence,t.project_method,t.repository,t.project_root,t.project_group,t.worktree,
    t.branch,t.commit_hash,t.cwd,d.id device_id,d.name device,'codex' provider
 FROM usage_events e JOIN threads t ON t.id=e.thread_id
    JOIN attribution a ON a.event_id=e.id CROSS JOIN devices d
    WHERE active=1;
PRAGMA user_version=1;
CREATE INDEX turn_owner ON usage_events(turn_id,thread_id);
CREATE TABLE dirty(singleton INTEGER PRIMARY KEY);
CREATE VIEW repositories AS
 WITH RECURSIVE paths(id,host,org,rest) AS (
   SELECT DISTINCT repository,substr(repository,1,instr(repository,'/')-1),'',substr(repository,
    instr(repository,'/')+1)

    FROM threads
    WHERE repository IS NOT NULL
   UNION ALL
   SELECT id,host,org||substr(rest,1,instr(rest,'/')),substr(rest,instr(rest,'/')+1)

    FROM paths
    WHERE instr(rest,'/')>0
 )
 SELECT id repository_id,id repository_url,host repository_host,rtrim(org,
    '/') repository_organization,rest repository_name
 FROM paths
    WHERE instr(rest,'/')=0;
