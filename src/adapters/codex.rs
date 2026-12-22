use crate::{
    config::{Codex, expand},
    domain::*,
    ports::*,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value as V, json, value::RawValue};
use walkdir::WalkDir;
#[derive(Deserialize)]
struct Line<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    payload: &'a RawValue,
    timestamp: Option<&'a str>,
}
pub fn string(v: &V) -> Option<String> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() < 4096 && !s.contains(char::is_control))
        .map(String::from)
}
fn pick(v: &V, keys: &[&str]) -> V {
    let mut out = json!({});
    for k in keys {
        if let Some(s) = string(&v[k]) {
            out[k] = json!(s)
        }
    }
    out
}
fn tokens(v: &V) -> Result<Option<Tokens>> {
    if v.is_null() {
        return Ok(None);
    }
    Ok(Some(
        serde_json::from_value::<Tokens>(v.clone())?
            .valid()
            .context("invalid counters")?,
    ))
}
fn context(v: &V, s: &mut V) {
    if let Some(t) = string(&v["turn_id"])
        && s["turn_id"] != t
    {
        for k in [
            "account_id",
            "originator",
            "root_turn_id",
            "service_tier",
            "plan",
        ] {
            s[k] = V::Null
        }
        s["turn_id"] = json!(t)
    }
    for k in [
        "root_turn_id",
        "model",
        "effort",
        "service_tier",
        "account_id",
        "originator",
    ] {
        if let Some(x) = string(&v[k]).or_else(|| string(&v["turn_attribution"][k])) {
            s[k] = json!(x)
        }
    }
}
impl Provider for Codex {
    fn discover(&self) -> Result<Vec<Source>> {
        let mut files = vec![];
        if self.enabled {
            // Shared homes precede exclusive app homes when an inode is linked into both.
            for home in self.homes() {
                let first = files.len();
                for (name, archived) in [("sessions", false), ("archived_sessions", true)] {
                    let p = expand(home).join(name);
                    if archived && !self.include_archived || !p.try_exists()? {
                        continue;
                    }
                    for entry in WalkDir::new(p).follow_links(true) {
                        let e = match entry {
                            Err(e) if e.loop_ancestor().is_some() => continue,
                            r => r?,
                        };
                        let n = e.file_name().to_string_lossy();
                        if e.file_type().is_file()
                            && n.starts_with("rollout-")
                            && (n.ends_with(".jsonl") || n.ends_with(".jsonl.zst"))
                        {
                            if e.path_is_symlink() {
                                let target = e.path().canonicalize()?;
                                if !target
                                    .file_name()
                                    .and_then(|v| v.to_str())
                                    .is_some_and(|v| {
                                        v.ends_with(".jsonl") || v.ends_with(".jsonl.zst")
                                    })
                                {
                                    continue;
                                }
                            }
                            files.push(Source {
                                path: e.into_path(),
                                archived,
                                exec: None,
                            })
                        }
                    }
                }
                files[first..].sort_by(|a, b| a.path.cmp(&b.path));
            }
        }
        Ok(files)
    }
    fn parse(&self, source: &Source, line: &[u8], s: &mut V) -> Result<Record> {
        if let Some(ctx) = &source.exec {
            return super::exec::parse(line, s, ctx);
        }
        let l: Line = serde_json::from_slice(line)?;
        match l.kind {
            "world_state"
            | "inter_agent_communication_metadata"
            | "retained_context"
            | "response_item"
            | "compacted"
            | "context_compacted" => return Ok(Record::Skip),
            "event_msg" | "session_meta" | "turn_context" | "token_usage_record" => {}
            _ => return Ok(Record::Unknown),
        }
        if l.kind == "event_msg" {
            #[derive(Deserialize)]
            struct Kind<'a> {
                r#type: &'a str,
            }
            let event: Kind = serde_json::from_str(l.payload.get())?;
            if !matches!(
                event.r#type,
                "token_count"
                    | "task_started"
                    | "turn_started"
                    | "token_usage_record"
                    | "turn_context"
            ) {
                return Ok(Record::Skip);
            }
        }
        let v: V = serde_json::from_str(l.payload.get())?;
        let kind = if l.kind == "event_msg" {
            v["type"].as_str().unwrap_or("")
        } else {
            l.kind
        };
        match kind {
            "session_meta" => {
                let mut m = pick(
                    &v,
                    &[
                        "id",
                        "session_id",
                        "timestamp",
                        "cwd",
                        "originator",
                        "cli_version",
                        "source",
                        "thread_source",
                        "model_provider",
                        "creator_user_id",
                        "creator_account_id",
                        "parent_thread_id",
                        "forked_from_id",
                        "agent_nickname",
                        "agent_role",
                        "agent_path",
                    ],
                );
                if m["id"].is_null() {
                    m["id"] = json!(
                        string(&v["thread_id"])
                            .or_else(|| string(&v["session_id"]))
                            .or_else(|| string(&s["filename_id"]))
                    )
                }
                ensure!(m["id"].is_string(), "missing id");
                if s["id"].is_string() && s["id"] != m["id"] {
                    return Ok(Record::Foreign);
                }
                let spawn = &v["source"]["subagent"]["thread_spawn"];
                if !spawn.is_null() {
                    m["source"] = json!("subagent");
                    if m["parent_thread_id"].is_null() {
                        m["parent_thread_id"] = json!(string(&spawn["parent_thread_id"]))
                    }
                }
                m["runtime_workspace_roots"] = json!(
                    v["runtime_workspace_roots"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(string)
                        .collect::<Vec<_>>()
                );
                m["git"] = pick(&v["git"], &["branch", "commit_hash"]);
                m["repository"] = json!(string(&v["git"]["repository_url"]).and_then(|u| repo(&u)));
                m["history_base_thread_id"] = json!(string(&v["history_base"]["thread_id"]));
                m["subagent_history_start_ordinal"] =
                    json!(v["subagent_history_start_ordinal"].as_u64());
                s["id"] = m["id"].clone();
                s["child"] = json!(m["parent_thread_id"].is_string());
                s["fork"] = json!(m["forked_from_id"].is_string());
                s["start"] = json!(
                    string(&m["timestamp"])
                        .and_then(|x| utc(&x))
                        .or_else(|| l.timestamp.and_then(utc))
                );
                return Ok(Record::Meta(m));
            }
            "task_started" | "turn_started" | "turn_context" => {
                if kind == "turn_context" {
                    s["has_context"] = json!(true);
                }
                if kind == "turn_context" && v["turn_id"] != s["replay_turn"] {
                    s["replaying"] = json!(false);
                }
                context(&v, s);
                return Ok(Record::Skip);
            }
            "token_count" | "token_usage_record" => {}
            _ => return Ok(Record::Skip),
        }
        let thread = string(&s["id"]).context("missing metadata")?;
        let time = l.timestamp.and_then(utc).context("invalid time")?;
        if v["thread_id"].is_string() && v["thread_id"] != thread {
            return Ok(Record::Foreign);
        }
        context(&v, s);
        let modern = kind == "token_usage_record";
        let mut response = None;
        let t = if modern {
            response = string(&v["response_id"]);
            ensure!(response.is_some(), "missing response");
            tokens(&v["usage"])?.context("missing usage")?
        } else {
            if let Some(plan) = string(&v["rate_limits"]["plan_type"]) {
                s["plan"] = json!(plan)
            }
            let info = &v["info"];
            if info.is_null() {
                return Ok(Record::Skip);
            }
            let last = tokens(&info["last_token_usage"])?;
            let prev = tokens(&s["counter"])?;
            let delta = if let Some(total) = tokens(&info["total_token_usage"])? {
                s["counter"] = json!(total);
                // A child can start by replaying the parent’s accumulated usage.
                if prev.is_none()
                    && ((s["child"] == true && s["has_context"] != true) || s["fork"] == true)
                    && last.is_some_and(|x| x.total_tokens < total.total_tokens)
                {
                    if s["fork"] == true && s["turn_id"].is_string() {
                        s["replaying"] = json!(true);
                        s["replay_turn"] = s["turn_id"].clone();
                    }
                    return Ok(Record::Foreign);
                }
                total.delta(prev, last)
            } else {
                // Carry a synthetic baseline across last-only samples.
                if let Some(part) = last {
                    let before = prev.unwrap_or_default();
                    let mut sum = json!(before);
                    for (key, value) in json!(part).as_object().unwrap() {
                        sum[key] = json!(
                            sum[key]
                                .as_i64()
                                .unwrap()
                                .checked_add(value.as_i64().unwrap())
                                .context("counter overflow")?
                        );
                    }
                    s["counter"] = sum;
                }
                last
            };
            if s["replaying"] == true
                || s["fork"] == true && s["start"].as_str().is_some_and(|x| time.as_str() < x)
            {
                return Ok(Record::Foreign);
            }
            let Some(delta) = delta else {
                return Ok(Record::Skip);
            };
            delta
        };
        if t.total_tokens == 0 {
            return Ok(Record::Skip);
        }
        let turn = string(&s["turn_id"]);
        let key = match &response {
            Some(r) => format!("codex:r:{}", hash(r)),
            None => format!(
                "codex:h:{}",
                hash(json!([thread, turn, time, s["counter"], t]).to_string())
            ),
        };
        Ok(Record::Usage(Box::new(Event {
            key,
            thread,
            turn,
            root: string(&s["root_turn_id"]),
            response,
            model: string(&s["model"]),
            effort: string(&s["effort"]),
            tier: string(&s["service_tier"]),
            plan: string(&s["plan"]),
            tokens: t,
            time,
            account: string(&s["account_id"]),
            app: string(&s["originator"]),
            exec_metadata: None,
        })))
    }
}
