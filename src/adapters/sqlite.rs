use crate::{config::Config, ports::*};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value as V;
use std::path::Path;
pub struct Store<'a>(pub &'a Connection);
pub fn open(dir: &Path, config: &Config) -> Result<Connection> {
    let d = &config.device;
    let mut db = Connection::open(dir.join("collector.sqlite"))?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;",
    )?;
    let v: i64 = db.query_row("pragma user_version", [], |r| r.get(0))?;
    ensure!(v <= 3, "newer database");
    let tx = db.transaction()?;
    if v == 0 {
        tx.execute_batch(include_str!("../../migrations/001.sql"))?
    }
    if v < 2 {
        tx.execute_batch(include_str!("../../migrations/002.sql"))?
    }
    if v < 3 {
        tx.execute_batch(include_str!("../../migrations/003.sql"))?;
        super::attribution::migrate_applications(&tx, &config.attribution)?;
    }
    let system = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    tx.execute(
        "INSERT INTO devices(id,name,hostname,os,os_version,arch,version,timezone)
            VALUES(coalesce((select id from devices limit 1),?1),?2,?3,?4,?5,?6,?7,?8)
            ON CONFLICT(id) DO UPDATE SET name=?2,hostname=?3,os_version=?5,version=?7,timezone=?8",
        params![
            uuid::Uuid::new_v4().to_string(),
            d.name,
            d.include_hostname
                .then(|| system("/bin/hostname", &[]))
                .flatten(),
            std::env::consts::OS,
            system("/usr/bin/sw_vers", &["-productVersion"])
                .or_else(|| system("/usr/bin/uname", &["-r"])),
            std::env::consts::ARCH,
            env!("CARGO_PKG_VERSION"),
            iana_time_zone::get_timezone().ok()
        ],
    )?;
    tx.commit()?;
    Ok(db)
}
impl Repository for Store<'_> {
    fn checkpoint(&self, key: &str, path: &Path, archived: bool) -> Result<Option<Checkpoint>> {
        let p = path.to_string_lossy();
        let moved = self
            .0
            .prepare_cached(
                "UPDATE source_files SET path=?2,canonical=?3,archived=?4
            WHERE identity=?1 AND (path!=?2 OR archived!=?4)",
            )?
            .execute(params![
                key,
                p,
                path.canonicalize()?.to_string_lossy(),
                archived
            ])?;
        if moved > 0 {
            self.0
                .execute("INSERT OR IGNORE INTO dirty VALUES(1)", [])?;
        }
        Ok(self
            .0
            .prepare_cached(
                "SELECT size,mtime,offset,signature,state,errors,last_valid
            FROM source_files
            WHERE identity=? AND parser=1",
            )?
            .query_row([key], |r| {
                Ok(Checkpoint {
                    size: r.get::<_, i64>(0)? as u64,
                    modified: r.get(1)?,
                    offset: r.get::<_, i64>(2)? as u64,
                    signature: r.get(3)?,
                    state: r.get(4)?,
                    errors: r.get::<_, i64>(5)? as u64,
                    last_valid: r.get::<_, i64>(6)? as u64,
                })
            })
            .optional()?)
    }
    fn save(&self, key: &str, s: &Source, c: &Checkpoint) -> Result<()> {
        let sql = "INSERT OR REPLACE INTO source_files VALUES(?,?,?,?,?,?,?, ?,1,CURRENT_TIMESTAMP,?,?,?,?,?)";
        self.0.prepare_cached(sql)?.execute(params![
            key,
            s.path.to_string_lossy(),
            s.path.canonicalize()?.to_string_lossy(),
            c.size as i64,
            c.modified,
            c.offset as i64,
            c.signature,
            c.state,
            c.errors as i64,
            if c.offset < c.size {
                "partial"
            } else if c.errors > 0 {
                "errors"
            } else {
                "complete"
            },
            c.state["id"].as_str(),
            s.archived,
            c.last_valid as i64
        ])?;
        Ok(())
    }
    fn meta(&self, v: V) -> Result<()> {
        let sql="INSERT INTO threads(id,session_id,parent_thread_id,forked_from_id,originator,creator_account_id,
            creator_user_id,cwd,repository,branch,commit_hash,agent_name,agent_role,metadata)
            VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)
            ON CONFLICT(id) DO UPDATE SET creator_account_id=coalesce(creator_account_id,
            excluded.creator_account_id),creator_user_id=coalesce(creator_user_id,excluded.creator_user_id),
            originator=coalesce(originator,excluded.originator),
            parent_thread_id=coalesce(parent_thread_id,excluded.parent_thread_id),
            forked_from_id=coalesce(forked_from_id,excluded.forked_from_id),
            cwd=coalesce(cwd,excluded.cwd),
            repository=coalesce(repository,excluded.repository)";
        self.0.prepare_cached(sql)?.execute(params![
            v["id"].as_str(),
            v["session_id"].as_str().or(v["id"].as_str()),
            v["parent_thread_id"].as_str(),
            v["forked_from_id"].as_str(),
            v["originator"].as_str(),
            v["creator_account_id"].as_str(),
            v["creator_user_id"].as_str(),
            v["cwd"].as_str(),
            v["repository"].as_str(),
            v["git"]["branch"].as_str(),
            v["git"]["commit_hash"].as_str(),
            v["agent_nickname"].as_str(),
            v["agent_role"].as_str(),
            v
        ])?;
        Ok(())
    }
    fn usage(&self, e: &Event) -> Result<bool> {
        let t = e.tokens;
        let sql="INSERT INTO usage_events(event_key,thread_id,turn_id,root_turn_id,response_id,model,
            reasoning_effort,service_tier,plan_type,input_tokens,cached_input_tokens,output_tokens,
            reasoning_output_tokens,total_tokens,occurred_at,source_format,explicit_account,explicit_app,exec_metadata)
            VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
            ON CONFLICT(event_key) DO NOTHING";
        let n = self.0.prepare_cached(sql)?.execute(params![
            e.key,
            e.thread,
            e.turn,
            e.root,
            e.response,
            e.model,
            e.effort,
            e.tier,
            e.plan,
            t.input_tokens,
            t.cached_input_tokens,
            t.output_tokens,
            t.reasoning_output_tokens,
            t.total_tokens,
            e.time,
            if e.exec_metadata.is_some() {
                "exec_jsonl"
            } else if e.response.is_some() {
                "response"
            } else {
                "counter"
            },
            e.account,
            e.app,
            e.exec_metadata
        ])?;
        if n == 0
            && let Some(meta) = &e.exec_metadata
        {
            // Keep the first observation of an undated event stable across file copies.
            self.0.prepare_cached("UPDATE usage_events SET exec_metadata=?1,explicit_app=?2,model=?3,
                reasoning_effort=?4,occurred_at=CASE WHEN json_extract(?1,'$.timestamp_source')='file_mtime'
                THEN occurred_at ELSE ?5 END WHERE event_key=?6 AND source_format='exec_jsonl'
                AND ((exec_metadata,explicit_app,model,reasoning_effort) IS NOT (?1,?2,?3,?4)
                    OR (occurred_at<>?5 AND json_extract(?1,'$.timestamp_source')!='file_mtime'))
                AND (json_extract(exec_metadata,'$.run_id') IS NULL OR json_extract(?1,'$.run_id') IS NOT NULL)
                AND (json_extract(exec_metadata,'$.workflow_id') IS NULL OR json_extract(?1,'$.workflow_id') IS NOT NULL)")?
                .execute(params![meta,e.app,e.model,e.effort,e.time,e.key])?;
        }
        Ok(n == 1)
    }
}
