//! Codex non-interactive JSONL. Ignore item bodies and interleaved stderr.
use crate::{
    config::{AppDirectory, expand},
    domain::{Tokens, hash, utc},
    ports::{Event, ExecContext, Record, Source},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use walkdir::WalkDir;

pub fn label(value: &str) -> Option<String> {
    let v = value.trim();
    (!v.is_empty()
        && v.len() <= 200
        && !v.starts_with("sk-")
        && !v.starts_with("Bearer ")
        && !v.contains(['@', '/', '\\', '~'])
        && !v.contains(char::is_control))
    .then(|| v.to_owned())
}

pub(super) fn identifier(value: &str) -> Option<String> {
    label(value).filter(|v| {
        v.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c))
            && v != "."
            && v != ".."
    })
}

pub fn discover(config: &[AppDirectory], files: &mut Vec<Source>) -> Result<()> {
    for entry in config {
        let application = label(&entry.application).context("invalid Exec application")?;
        ensure!(!entry.directory.trim().is_empty(), "missing Exec directory");
        let dir = expand(&entry.directory);
        if !dir.try_exists()? {
            continue;
        }
        for item in WalkDir::new(dir).follow_root_links(false) {
            let item = item?;
            if item.file_type().is_file()
                && matches!(
                    item.path().extension().and_then(|e| e.to_str()),
                    Some("log" | "jsonl")
                )
                && !item.file_name().to_string_lossy().starts_with("rollout-")
            {
                files.push(Source {
                    path: item.into_path(),
                    archived: false,
                    exec: Some(ExecContext {
                        application: application.clone(),
                        ..Default::default()
                    }),
                });
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Line<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    thread_id: Option<&'a str>,
    turn_id: Option<&'a str>,
    timestamp: Option<&'a str>,
    model: Option<&'a str>,
    #[serde(borrow)]
    usage: Option<&'a RawValue>,
}

pub fn parse(line: &[u8], s: &mut Value, ctx: &ExecContext) -> Result<Record> {
    let Ok(l) = serde_json::from_slice::<Line>(line) else {
        return Ok(Record::Skip);
    };
    match l.kind {
        "thread.started" => {
            s["id"] = Value::Null;
            let id = l
                .thread_id
                .and_then(identifier)
                .context("invalid Exec thread")?;
            s["id"] = json!(id);
            s["ordinal"] = json!(0);
            s["closed"] = json!(false);
            s["turn_id"] = Value::Null;
            s["thread_started"] = json!(l.timestamp.and_then(utc));
            s["started"] = Value::Null;
            s["thread_model"] = json!(l.model.and_then(identifier));
            s["model"] = Value::Null;
            Ok(Record::Meta(json!({"id":id,"repository":ctx.repository})))
        }
        "turn.started" | "turn.completed" | "turn.failed" if s["id"].is_string() => {
            let thread = s["id"].as_str().unwrap().to_owned();
            if l.thread_id.is_some_and(|id| id != thread) {
                return Ok(Record::Foreign);
            }
            let turn = l
                .turn_id
                .map(|t| identifier(t).context("invalid Exec turn"))
                .transpose()?;
            if l.kind == "turn.started" {
                s["ordinal"] = json!(
                    s["ordinal"]
                        .as_u64()
                        .unwrap_or(0)
                        .checked_add(1)
                        .context("too many turns")?
                );
                s["closed"] = json!(false);
                s["turn_id"] = json!(turn);
                s["started"] = json!(l.timestamp.and_then(utc));
                s["model"] = json!(l.model.and_then(identifier));
                return Ok(Record::Skip);
            }
            if l.kind == "turn.failed" {
                s["closed"] = json!(true);
                return Ok(Record::Skip);
            }
            if s["closed"] == true && (turn.is_none() || s["turn_id"].as_str() == turn.as_deref()) {
                return Ok(Record::Skip);
            }
            let Some(usage) = l.usage else {
                return Ok(Record::Skip);
            };
            let tokens = serde_json::from_str::<Tokens>(usage.get())?
                .valid()
                .context("invalid Exec usage")?;
            let turn = turn.or_else(|| s["turn_id"].as_str().map(str::to_owned));
            if s["ordinal"] == 0 {
                s["ordinal"] = json!(1)
            }
            s["closed"] = json!(true);
            s["turn_id"] = json!(turn);
            if tokens.total_tokens == 0 {
                return Ok(Record::Skip);
            }
            let identity = turn
                .as_ref()
                .map(|t| json!(t))
                .unwrap_or_else(|| s["ordinal"].clone());
            let key = format!("codex:exec:{}", hash(json!([thread, identity]).to_string()));
            let (time, timestamp_source) = [
                (l.timestamp.and_then(utc), "event"),
                (s["started"].as_str().map(String::from), "exec_start"),
                (
                    s["thread_started"].as_str().map(String::from),
                    "thread_start",
                ),
                (ctx.node_started.clone(), "node_start"),
                (ctx.run_started.clone(), "run_start"),
                (s["mtime"].as_str().map(String::from), "file_mtime"),
            ]
            .into_iter()
            .find_map(|(v, k)| v.map(|v| (v, k)))
            .context("no Exec timestamp")?;
            let reported = l
                .model
                .and_then(identifier)
                .or_else(|| s["model"].as_str().map(String::from))
                .or_else(|| s["thread_model"].as_str().map(String::from));
            let model_source = if reported.is_some() {
                Some("event")
            } else {
                ctx.model.as_ref().map(|_| "node_config")
            };
            let metadata = json!({
                "workflow_id":ctx.workflow_id,"workflow":ctx.workflow.as_ref().or(ctx.workflow_id.as_ref()),"run_id":ctx.run_id,
                "node_id":ctx.node_id,"node":ctx.node.as_ref().or(ctx.node_id.as_ref()),"repair":ctx.repair,
                "profile_id":ctx.profile_id,"profile_label":ctx.profile_label,
                "model_source":model_source,"timestamp_source":timestamp_source
            });
            Ok(Record::Usage(Box::new(Event {
                key,
                thread,
                turn,
                tokens,
                time,
                model: reported.or_else(|| ctx.model.clone()),
                effort: ctx.effort.clone(),
                app: Some(ctx.application.clone()),
                exec_metadata: Some(metadata),
                ..Default::default()
            })))
        }
        _ => Ok(Record::Skip),
    }
}
