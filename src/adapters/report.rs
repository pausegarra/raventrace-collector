use anyhow::{Result, ensure};
use rusqlite::{Connection, types::ValueRef};
use serde_json::{Value as V, json};
use std::io::Write;
pub fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<V> {
    let mut v = json!({});
    for (n, k) in r.as_ref().column_names().iter().enumerate() {
        v[*k] = match r.get_ref(n)? {
            ValueRef::Integer(i) => json!(i),
            ValueRef::Real(x) => json!(x),
            ValueRef::Text(s) => json!(String::from_utf8_lossy(s)),
            _ => V::Null,
        }
    }
    Ok(v)
}
pub fn status(db: &Connection) -> Result<V> {
    Ok(db.query_row("SELECT (select count(distinct root) from threads) sessions,
            (select count(*) from threads) threads,(select count(*) from threads where depth>0) subagents,
            count(distinct application) applications,count(distinct account) accounts,
            count(distinct project) projects,count(*) events,count(account) identified_accounts,
            count(project) identified_projects,count(repository) identified_repositories,count(cost_pico) priced,count(conflict) conflicts,
            sum(input_tokens) input_tokens,sum(cached_input_tokens) cached_tokens,
            sum(output_tokens) output_tokens,sum(total_tokens) total_tokens,
            sum(cost_pico)/1e12 estimated_cost,max(currency) currency,
            (select count(*) from source_files) files,(select coalesce(sum(errors),
            0) from source_files) errors,
            (select count(*) from source_files where status='partial') partial_files,
            (select count(*) from usage_events where active=0) reconciled,
            (select count(*) from sync_outbox where pending=1) pending_sync,
            (select max(last_sync) from sync_outbox) last_sync,
            (select last_success from devices) last_collection,(select id from devices) device_id
            FROM effective",[],row)?)
}
pub fn stats(
    db: &Connection,
    groups: &[String],
    since: Option<String>,
    account: Option<String>,
    application: Option<String>,
) -> Result<V> {
    let mut cols = vec![];
    for g in groups {
        cols.push(match g.as_str() {
            "app" => "application",
            "account" => "account",
            "project" => "project",
            "repository" => "repository",
            "model" => "model",
            "workflow" => "workflow",
            "node" => "node",
            "run" => "run_id",
            "repair" => "repair",
            "source" => "source_format",
            "runtime" => "runtime",
            "provider" => "provider",
            "device" => "device",
            "day" => "date(occurred_at,'localtime')",
            "agent" => "thread_id",
            "session" => "root",
            "role" => "agent_role",
            "depth" => "depth",
            "subagent" => "(depth>0)",
            _ => anyhow::bail!("unknown group"),
        })
    }
    let mut fields = String::new();
    let mut group = String::new();
    if !cols.is_empty() {
        fields = format!(
            "{},",
            cols.iter()
                .zip(groups)
                .map(|(col, key)| match key.as_str() {
                    "day" | "subagent" => format!("{col} AS {key}"),
                    _ => col.to_string(),
                })
                .collect::<Vec<_>>()
                .join(",")
        );
        group = format!("GROUP BY {}", cols.join(","))
    }
    let sql = format!(
        "SELECT {fields}count(*) events,count(distinct thread_id) agents,sum(input_tokens) input_tokens,
            sum(cached_input_tokens) cached_input_tokens,sum(uncached_input_tokens) uncached_input_tokens,
            sum(output_tokens) output_tokens,sum(reasoning_output_tokens) reasoning_output_tokens,
            sum(non_reasoning_output_tokens) non_reasoning_output_tokens,sum(total_tokens) total_tokens,
            sum(min(input_tokens,cached_input_tokens))*1.0/nullif(sum(input_tokens),0) cache_hit_ratio,
            sum(cost_pico)/1e12 estimated_cost,max(currency) currency,count(*)-count(cost_pico) unpriced
            FROM effective
            WHERE (?1 is null or date(occurred_at,'localtime')>=?1)
            AND (?2 is null or account=?2 COLLATE NOCASE)
            AND (?3 is null or application=?3 COLLATE NOCASE OR (application_method='origin_inferred' AND originator=?3 COLLATE NOCASE)) {group}
            ORDER BY total_tokens DESC"
    );
    Ok(V::Array(
        db.prepare(&sql)?
            .query_map([since, account, application], row)?
            .collect::<rusqlite::Result<_>>()?,
    ))
}
pub const PUBLIC: &str = "event_key event_id,provider,device_id,application,application_method,originator,turn_originator,account,
            account_method,confidence,project,project_method,project_confidence,repository,session_id,
            thread_id,parent_thread_id,root root_thread_id,turn_id,root_turn_id,response_id,depth,
            is_subagent,agent_role,model,reasoning_effort,service_tier,plan_type,input_tokens,
            cached_input_tokens,uncached_input_tokens,output_tokens,reasoning_output_tokens,
            non_reasoning_output_tokens,total_tokens,cache_hit_ratio,cost_pico,currency,pricing_version,
            occurred_at,source_format,runtime,application_confidence,workflow_id,workflow,
            run_id,node_id,node,repair,timestamp_source,model_source";
pub fn sanitize(mut v: V) -> V {
    for (k, x) in v.as_object_mut().unwrap() {
        if let Some(s) = x.as_str()
            && (s.contains('@')
                || s.contains("://")
                || s.contains("Bearer ")
                || s.starts_with("sk-")
                || s.starts_with(['/', '~'])
                || s.contains('\\')
                || s.contains("/Users/")
                || s.contains("/home/")
                || s.contains(char::is_control)
                || (k != "repository" && k != "project" && s.contains('/')))
        {
            *x = V::Null
        }
    }
    v
}
pub fn export(db: &Connection, format: &str, mut out: impl Write) -> Result<()> {
    ensure!(matches!(format, "json" | "jsonl" | "csv"), "invalid format");
    let mut q = db.prepare(&format!("SELECT {PUBLIC} FROM effective ORDER BY id"))?;
    let names = q
        .column_names()
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
    let mut rows = q.query([])?;
    if format == "csv" {
        let mut w = csv::Writer::from_writer(out);
        w.write_record(&names)?;
        while let Some(r) = rows.next()? {
            let v = sanitize(row(r)?);
            w.write_record(names.iter().map(|n| match &v[n] {
                V::Null => String::new(),
                V::String(s) => s.clone(),
                x => x.to_string(),
            }))?
        }
        w.flush()?;
        return Ok(());
    }
    if format == "json" {
        write!(out, "[")?
    }
    let mut first = true;
    while let Some(r) = rows.next()? {
        if !first && format == "json" {
            write!(out, ",")?
        }
        writeln!(out, "{}", sanitize(row(r)?))?;
        first = false
    }
    if format == "json" {
        writeln!(out, "]")?
    }
    Ok(())
}
