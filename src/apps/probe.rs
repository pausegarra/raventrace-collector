//! A bounded, read-only format check. Never expose a raw log line or individual file name.
use super::*;
use raventrace_collector::domain::{Tokens, app, codex_runtime};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Seek, SeekFrom},
};
use walkdir::WalkDir;

const WINDOW: u64 = 64 * 1024;
const MAX_FILES: usize = 64;
#[derive(Deserialize)]
struct Header<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    payload: Option<Meta<'a>>,
    thread_id: Option<&'a str>,
    usage: Option<Tokens>,
}
#[derive(Deserialize)]
struct Meta<'a> {
    #[serde(borrow)]
    originator: Option<&'a str>,
}
#[derive(Default)]
struct Sample {
    files: usize,
    errors: usize,
    rollouts: usize,
    exec: usize,
    origins: BTreeSet<String>,
    limited: bool,
}
impl Sample {
    fn check(&mut self, path: &Path, rollout: bool) -> std::io::Result<()> {
        let mut f = File::open(path)?;
        let len = f.metadata()?.len();
        let mut buf = Vec::new();
        (&mut f).take(WINDOW).read_to_end(&mut buf)?;
        if len > WINDOW && !rollout {
            f.seek(SeekFrom::Start(WINDOW.max(len - WINDOW)))?;
            if len > WINDOW * 2 {
                buf.push(b'\n')
            }
            (&mut f).take(WINDOW).read_to_end(&mut buf)?;
        }
        let mut thread = false;
        for line in buf.split(|b| *b == b'\n') {
            let Ok(h) = serde_json::from_slice::<Header>(line) else {
                continue;
            };
            match h.kind {
                "session_meta" if rollout => {
                    self.rollouts += 1;
                    if let Some(raw) = h.payload.and_then(|m| m.originator).and_then(exec::label) {
                        self.origins.insert(raw);
                    }
                    break;
                }
                "thread.started" if !rollout => thread = h.thread_id.is_some_and(|s| !s.is_empty()),
                "turn.completed"
                    if thread
                        && h.usage
                            .and_then(Tokens::valid)
                            .is_some_and(|t| t.total_tokens > 0) =>
                {
                    self.exec += 1;
                    break;
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn scan(&mut self, root: &Path, home: bool) {
        if !root.is_dir() {
            return;
        }
        for (i, item) in WalkDir::new(root)
            .max_depth(8)
            .follow_root_links(false)
            .into_iter()
            .enumerate()
        {
            if i >= 4096 || self.files >= MAX_FILES {
                self.limited = true;
                break;
            }
            let Ok(file) = item else {
                self.errors += 1;
                continue;
            };
            if !file.file_type().is_file() {
                continue;
            }
            let name = file.file_name().to_string_lossy();
            let rollout = name.starts_with("rollout-") && name.ends_with(".jsonl");
            if home && !rollout || !name.ends_with(".log") && !name.ends_with(".jsonl") {
                continue;
            }
            self.files += 1;
            if self.check(file.path(), rollout).is_err() {
                self.errors += 1
            }
        }
    }
}

pub(super) fn sample(dir: &Path, c: &Config) -> V {
    let mut s = Sample::default();
    let home = dir.join("sessions").is_dir() || dir.join("archived_sessions").is_dir();
    if home {
        s.scan(&dir.join("sessions"), true);
        s.scan(&dir.join("archived_sessions"), true);
    }
    let p = &c.providers.codex;
    let shared = std::iter::once(&p.home)
        .chain(&p.additional_homes)
        .any(|h| expand(h) == dir);
    let dedicated = p
        .app_homes
        .iter()
        .chain(&p.exec_logs)
        .find(|src| expand(&src.directory) == dir);
    let factory = expand(&c.integrations.ai_factory.data_dir).join("sessions") == dir;
    let owner = if factory {
        Some("AI Factory")
    } else {
        dedicated.map(|src| src.application.as_str())
    };
    if s.rollouts == 0 && !shared {
        s.scan(dir, false)
    }
    let format = match (s.rollouts > 0, s.exec > 0) {
        (true, true) => "mixed",
        (true, false) if home => "codex-home",
        (true, false) => "rollouts",
        (false, true) => "codex-exec",
        _ => "unknown",
    };
    let origins = s
        .origins
        .iter()
        .map(|raw| {
            let name = c.attribution.application(raw);
            let mapping = if c.attribution.application_aliases.contains_key(raw) {
                "alias"
            } else if codex_runtime(raw).is_some() {
                "runtime"
            } else if app(raw) != raw {
                "builtin"
            } else {
                "raw"
            };
            json!({"originator":raw,"application":owner.unwrap_or(name),"mapping":mapping,"runtime":codex_runtime(raw)})
        })
        .collect::<Vec<_>>();
    let action = match format {
        _ if !dir.is_dir() => "check_path",
        "unknown" => "no_match_in_sample",
        "mixed" => "separate_sources",
        "rollouts" => "inspect_parent_home",
        _ if shared || owner.is_some() => "configured",
        "codex-exec" => "register_exec_directory",
        _ => "review_originators",
    };
    json!({"directory":dir,"format":format,"application":owner,"action":action,"originators":origins,"sampled_files":s.files,
        "rollout_matches":s.rollouts,"exec_matches":s.exec,"errors":s.errors,"limited":s.limited,
        "available":dir.is_dir()})
}

pub(super) fn configured(c: &Config, apps: Vec<V>) -> V {
    let p = &c.providers.codex;
    let mut checks = Vec::new();
    if p.enabled {
        for dir in p.homes().chain(p.exec_logs.iter().map(|s| &s.directory)) {
            checks.push(sample(&expand(dir), c))
        }
    }
    let factory = expand(&c.integrations.ai_factory.data_dir).join("sessions");
    if factory.is_dir() && p.enabled && c.integrations.ai_factory.enabled {
        checks.push(sample(&factory, c))
    }
    let known = apps
        .iter()
        .map(|a| json!({"name":a["name"],"originators":a["originators"],"evidence":a["evidence"]}))
        .collect::<Vec<_>>();
    json!({"applications":known,"directories":checks})
}
