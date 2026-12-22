//! AI Factory owns the logs. Codex Exec owns the usage format.
use super::exec::{identifier, label};
use crate::{
    config::{AiFactory, expand},
    domain::{repo, utc},
    ports::{ExecContext, Source},
};
use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use std::{collections::HashMap, path::Path};
use walkdir::WalkDir;

type Nodes = HashMap<(String, String), ExecContext>;

fn repository(url: &str, slug: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    if !slug.contains('/') || !slug.split('/').all(|v| identifier(v).is_some()) {
        return None;
    }
    repo(&format!("https://{host}/{slug}"))
}

fn metadata(path: &Path) -> Result<Nodes> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA query_only=ON; BEGIN")?;
    let labels: HashMap<String, String> = (|| -> Result<_> {
        let mut q = db.prepare(
            "SELECT id,json_extract(json,'$.label') FROM agent_accounts WHERE json_valid(json)",
        )?;
        Ok(q.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?
        .filter_map(|row| {
            let (k, v) = row.ok()?;
            Some((k, label(&v?)?))
        })
        .collect())
    })()
    .unwrap_or_default();
    let mut q = db.prepare(
        "
        SELECT n.run_id,n.node_id,json_extract(n.json,'$.started_at'),
            json_extract(r.json,'$.started_at'),json_extract(r.json,'$.repository'),
            json_extract(r.json,'$.url'),json_extract(r.flow,'$.id'),json_extract(r.flow,'$.name'),
            json_extract(f.value,'$.name'),json_extract(f.value,'$.model'),
            json_extract(f.value,'$.effort'),json_extract(f.value,'$.codex_account_id')
        FROM runs r JOIN nodes n ON n.run_id=r.id
        LEFT JOIN json_each(r.flow,'$.nodes') f ON json_extract(f.value,'$.id')=n.node_id
        WHERE json_valid(n.json) AND json_valid(r.json) AND json_valid(r.flow)
            AND json_extract(n.json,'$.agent')='codex'",
    )?;
    let mut rows = q.query([])?;
    let mut nodes = Nodes::new();
    while let Some(row) = rows.next()? {
        let val = |idx| row.get::<_, String>(idx).unwrap_or_default();
        let (Some(run), Some(node)) = (identifier(&val(0)), identifier(&val(1))) else {
            continue;
        };
        let profile_id = identifier(&val(11));
        let ctx = ExecContext {
            application: "AI Factory".into(),
            run_id: Some(run.clone()),
            node_id: Some(node.clone()),
            node_started: utc(&val(2)),
            run_started: utc(&val(3)),
            repository: repository(&val(5), &val(4)),
            workflow_id: identifier(&val(6)),
            workflow: label(&val(7)),
            node: label(&val(8)),
            model: identifier(&val(9)),
            effort: identifier(&val(10)),
            profile_label: profile_id.as_ref().and_then(|k| labels.get(k)).cloned(),
            profile_id,
            repair: false,
        };
        nodes.insert((run, node), ctx);
    }
    Ok(nodes)
}

pub fn discover(config: &AiFactory, files: &mut Vec<Source>) -> Result<()> {
    let dir = expand(&config.data_dir);
    let sessions = dir.join("sessions");
    if !config.enabled || !sessions.try_exists()? {
        return Ok(());
    }
    let path = dir.join("factory.sqlite3");
    let nodes = if path.is_file() {
        metadata(&path).unwrap_or_else(|_| {
            tracing::warn!("AI Factory metadata unavailable, using Exec logs only");
            Nodes::new()
        })
    } else {
        Nodes::new()
    };
    for entry in WalkDir::new(sessions)
        .min_depth(2)
        .max_depth(2)
        .follow_root_links(false)
    {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type().is_file() || path.extension().is_none_or(|v| v != "log") {
            continue;
        }
        let Some(run) = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .and_then(identifier)
        else {
            continue;
        };
        let Some(mut node) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(identifier)
        else {
            continue;
        };
        let mut repair = false;
        if !nodes.contains_key(&(run.clone(), node.clone()))
            && let Some((base, n)) = node.rsplit_once(".repair-")
            && n.parse::<u32>().is_ok()
            && !base.is_empty()
        {
            node = base.to_owned();
            repair = true;
        }
        let mut ctx = nodes
            .get(&(run.clone(), node.clone()))
            .cloned()
            .unwrap_or_else(|| ExecContext {
                application: "AI Factory".into(),
                run_id: Some(run),
                node_id: Some(node),
                ..Default::default()
            });
        ctx.repair = repair;
        files.push(Source {
            path: entry.into_path(),
            archived: false,
            exec: Some(ctx),
        });
    }
    Ok(())
}
