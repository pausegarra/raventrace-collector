use super::*;
use raventrace_collector::domain::{UNKNOWN_APP, codex_runtime};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Serialize)]
struct App {
    name: String,
    provider: &'static str,
    events: i64,
    total_tokens: i64,
    mappings: usize,
    originators: BTreeSet<String>,
    runtimes: BTreeSet<String>,
    evidence: BTreeSet<String>,
    sources: Vec<V>,
}
type Apps = BTreeMap<String, App>;
fn entry<'a>(apps: &'a mut Apps, name: &str) -> &'a mut App {
    apps.entry(name.to_ascii_lowercase())
        .or_insert_with(|| App {
            name: name.into(),
            provider: "codex",
            ..Default::default()
        })
}
impl App {
    fn source(&mut self, source: V) {
        if !self.sources.contains(&source) {
            self.sources.push(source)
        }
    }
}

pub(super) fn home_info(home: &str, c: &Config) -> V {
    let dir = expand(home);
    json!({"type":"codex-home","directory":dir,"enabled":c.providers.codex.enabled,
        "available":dir.join("sessions").is_dir()||dir.join("archived_sessions").is_dir(),
        "include_archived":c.providers.codex.include_archived})
}

pub(super) fn read(c: &Config, db_path: &Path) -> Result<Vec<V>> {
    let mut apps = Apps::new();
    let p = &c.providers.codex;
    let factory = &c.integrations.ai_factory;
    let dir = expand(&factory.data_dir);
    if dir.join("sessions").is_dir() || dir.join("factory.sqlite3").is_file() {
        let a = entry(&mut apps, "AI Factory");
        a.evidence.insert("integration".into());
        a.source(json!({"type":"ai-factory","directory":dir.join("sessions"),
            "database":dir.join("factory.sqlite3"),"enabled":factory.enabled && p.enabled,
            "available":dir.join("sessions").is_dir()}));
    }
    let kraiven = &c.integrations.kraiven;
    let dir = expand(&kraiven.data_dir);
    if dir.join("workspace.json").is_file() || dir.join("profiles").is_dir() {
        let a = entry(&mut apps, "Kraiven");
        a.evidence.insert("integration".into());
        a.source(json!({"type":"kraiven","directory":dir,"workspace":dir.join("workspace.json"),
            "profiles":dir.join("profiles"),"enabled":kraiven.enabled,"available":dir.join("workspace.json").is_file()}));
    }
    for source in &p.exec_logs {
        let a = entry(&mut apps, &source.application);
        let dir = expand(&source.directory);
        a.mappings += 1;
        a.evidence.insert("codex-exec".into());
        a.source(json!({"type":"codex-exec","directory":dir,"enabled":p.enabled,"available":dir.is_dir()}));
    }
    for source in &p.app_homes {
        let a = entry(&mut apps, &source.application);
        a.mappings += 1;
        a.evidence.insert("codex-home".into());
        a.source(home_info(&source.directory, c));
    }
    for (raw, name) in &c.attribution.application_aliases {
        let a = entry(&mut apps, name);
        a.mappings += 1;
        a.evidence.insert("alias".into());
        a.originators.insert(raw.clone());
        a.source(json!({"type":"originator","originator":raw,"enabled":p.enabled}));
    }
    if db_path.try_exists()? {
        let db = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.execute_batch("PRAGMA query_only=ON; BEGIN")?;
        // A read-only inspection can precede the first migration on a custom DB.
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        let runtime = if version < 2 { "NULL" } else { "runtime" };
        let mut q=db.prepare(&format!("SELECT application,application_method,
            CASE application_method WHEN 'turn' THEN explicit_app WHEN 'origin_inferred' THEN originator
            WHEN 'unknown' THEN coalesce(nullif(explicit_app,''),originator) END,
            count(*),sum(total_tokens),{runtime} FROM effective GROUP BY 1,2,3,6"))?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let raw = row
                .get::<_, Option<String>>(2)?
                .as_deref()
                .and_then(exec::label);
            let mut method = row.get::<_, String>(1)?;
            let mut name = row
                .get::<_, Option<String>>(0)?
                .as_deref()
                .and_then(exec::label)
                .unwrap_or_else(|| UNKNOWN_APP.into());
            let mut runtime = row.get::<_, Option<String>>(5)?;
            if version < 3
                && let Some(marker) = raw.as_deref().and_then(codex_runtime)
            {
                name = c.attribution.application(raw.as_deref().unwrap()).into();
                runtime = Some(marker.into());
                if name == UNKNOWN_APP {
                    method = "unknown".into()
                }
            }
            let a = entry(&mut apps, &name);
            a.evidence.insert(method);
            if let Some(raw) = raw {
                a.originators.insert(raw);
            }
            if let Some(runtime) = runtime {
                a.runtimes.insert(runtime);
            }
            a.events += row.get::<_, i64>(3)?;
            a.total_tokens += row.get::<_, i64>(4)?;
        }
        let mut q=db.prepare("SELECT DISTINCT t.originator,f.path FROM threads t LEFT JOIN source_files f ON t.id=f.thread_id WHERE t.originator IS NOT NULL")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let Some(raw) = exec::label(&row.get::<_, String>(0)?) else {
                continue;
            };
            let path = row.get::<_, Option<String>>(1)?.map(PathBuf::from);
            let belongs_to = |h: &str| {
                path.as_ref().is_some_and(|path| {
                    let root = expand(h);
                    path.starts_with(root.join("sessions"))
                        || path.starts_with(root.join("archived_sessions"))
                })
            };
            let app = p
                .app_homes
                .iter()
                .find(|h| belongs_to(&h.directory))
                .map(|h| h.application.as_str())
                .unwrap_or_else(|| c.attribution.application(&raw));
            // Session metadata alone cannot establish unassigned usage.
            if app == UNKNOWN_APP {
                continue;
            }
            let a = entry(&mut apps, app);
            a.originators.insert(raw);
            a.evidence.insert("session_meta".into());
            for home in p.homes().filter(|h| belongs_to(h)) {
                a.source(home_info(home, c));
            }
        }
    }
    // A turn-only mapping may have no session created by that app.
    for a in apps.values_mut() {
        if (!a.originators.is_empty() || a.evidence.contains("kraiven_turn"))
            && !a.sources.iter().any(|s| s["type"] == "codex-home")
        {
            for home in std::iter::once(&p.home).chain(&p.additional_homes) {
                let mut src = home_info(home, c);
                src["scope"] = json!("shared");
                a.source(src);
            }
        }
    }
    Ok(apps.into_values().map(|a| json!(a)).collect())
}
