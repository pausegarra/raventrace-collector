use crate::{adapters::codex::string, config::*, domain::*};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value as V, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

#[derive(Default, Clone)]
struct Account {
    alias: Option<String>,
    id: Option<String>,
    user: Option<String>,
    profile: Option<String>,
}
impl Account {
    fn read(v: &V) -> Self {
        Self {
            alias: string(&v["profile"]),
            id: string(&v["account_id"]),
            user: string(&v["user_id"]),
            profile: string(&v["profile_id"]),
        }
    }
}
#[derive(Default, Clone)]
struct Project {
    name: String,
    path: PathBuf,
    group: Option<String>,
}
#[derive(Default)]
struct Index {
    history: HashMap<String, V>,
    profiles: HashMap<String, Account>,
    turns: Map,
    chats: Map,
    assigned: Map,
    hints: Map,
    projects: HashMap<String, Project>,
    roots: Vec<Project>,
    known: HashMap<String, Account>,
    git: HashMap<PathBuf, (Option<String>, Option<String>)>,
}
fn optional(path: &Path) -> Result<V> {
    if !path.try_exists()? {
        return Ok(V::Null);
    }
    Ok(serde_json::from_reader(fs::File::open(path)?)?)
}
fn arr(v: &V) -> impl Iterator<Item = &V> {
    v.as_array().into_iter().flatten()
}
impl Index {
    fn project(&mut self, id: String, name: String, path: String, group: Option<String>) {
        let p = Project {
            name,
            path: path.into(),
            group,
        };
        if p.path.is_absolute() {
            self.roots.push(p.clone())
        }
        self.projects.insert(id, p);
    }
    fn codex_db(&mut self, path: &Path) -> Result<()> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.execute_batch("PRAGMA query_only=ON; BEGIN")?;
        let sql = "SELECT p.id,p.name,coalesce(r.path,'')
            FROM projects p LEFT JOIN project_roots r ON p.id=r.project_id";
        if let Ok(mut q) = db.prepare(sql) {
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                self.project(r.get(0)?, r.get(1)?, r.get(2)?, None)
            }
        }
        if let Ok(mut q) =
            db.prepare("SELECT id,project_id FROM threads WHERE project_id IS NOT NULL")
        {
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                self.assigned.insert(r.get(0)?, r.get(1)?);
            }
        }
        Ok(())
    }
    fn load(c: &Config) -> Result<Self> {
        let mut i = Self::default();
        let codex = &c.providers.codex;
        let h = expand(&codex.home);
        let hist = expand(&codex.attribution_file);
        if hist.try_exists()? {
            for l in BufReader::new(fs::File::open(hist)?).lines() {
                let v: V = serde_json::from_str(&l?)?;
                ensure!(
                    v["schema_version"] == 1 && v["thread_id"].is_string(),
                    "unsupported attribution"
                );
                for item in std::iter::once(&v).chain(
                    v["turn_accounts"]
                        .as_object()
                        .into_iter()
                        .flat_map(|x| x.values()),
                ) {
                    let a = Account::read(item);
                    if let Some(id) = &a.id {
                        i.known.insert(id.clone(), a.clone());
                    }
                    if let Some(p) = &a.profile {
                        i.profiles.insert(p.clone(), a);
                    }
                }
                i.history
                    .insert(string(&v["thread_id"]).unwrap_or_default(), v);
            }
        }
        if h.try_exists()?
            && let Some(path) = fs::read_dir(&h)?
                .flatten()
                .map(|e| e.path())
                .filter_map(|p| {
                    Some((
                        p.file_stem()?
                            .to_str()?
                            .strip_prefix("state_")?
                            .parse::<u32>()
                            .ok()?,
                        p,
                    ))
                })
                .filter(|(_, p)| p.extension().is_some_and(|e| e == "sqlite"))
                .max_by_key(|x| x.0)
        {
            i.codex_db(&path.1)?
        }
        let g = optional(&h.join(".codex-global-state.json"))?;
        if let Some(map) = g["local-projects"].as_object() {
            for (id, v) in map {
                if let Some(name) = string(&v["name"]) {
                    for path in arr(&v["rootPaths"]).filter_map(string) {
                        i.project(id.clone(), name.clone(), path, None)
                    }
                }
            }
        }
        if let Some(map) = g["thread-project-assignments"].as_object() {
            for (id, v) in map {
                if let Some(p) = string(&v["projectId"]).or_else(|| string(v)) {
                    i.assigned.insert(id.clone(), p);
                }
            }
        }
        if let Some(map) = g["thread-workspace-root-hints"].as_object() {
            for (id, v) in map {
                if let Some(p) = string(v) {
                    i.hints.insert(id.clone(), p);
                }
            }
        }
        for thread in arr(&g["projectless-thread-ids"]).filter_map(string) {
            i.assigned.remove(&thread);
        }
        let k = &c.integrations.kraiven;
        if k.enabled {
            let dir = expand(&k.data_dir);
            let w = optional(&dir.join("workspace.json"))?;
            for a in arr(&w["accounts"]) {
                if let Some(p) = string(&a["id"]) {
                    let account = i.profiles.entry(p.clone()).or_default();
                    account.profile = Some(p.clone());
                    if account.id.is_none() {
                        account.id = string(&a["workspace"]["id"]);
                    }
                    account.alias = string(&a["label"]).or(account.alias.take());
                    account.user = string(&a["userId"]).or(account.user.take());
                    if let Some(id) = &account.id {
                        i.known.insert(id.clone(), account.clone());
                    }
                    if uuid::Uuid::parse_str(&p).is_ok() {
                        let f = dir.join("profiles").join(&p).join(".kraiven-usage-turns");
                        if f.try_exists()? {
                            for line in BufReader::new(fs::File::open(f)?).lines() {
                                let t = line?;
                                if !t.is_empty() {
                                    i.turns.insert(t.trim().into(), p.clone());
                                }
                            }
                        }
                    }
                }
            }
            for v in arr(&w["projects"]) {
                if let (Some(id), Some(n), Some(path)) =
                    (string(&v["id"]), string(&v["name"]), string(&v["path"]))
                {
                    i.project(id, n, path, string(&v["groupId"]))
                }
            }
            for v in arr(&w["chats"]) {
                if let Some(id) = string(&v["id"]) {
                    if let Some(p) = string(&v["projectId"]) {
                        i.assigned.insert(id.clone(), p);
                    }
                    if let Some(a) = string(&v["accountId"]) {
                        i.chats.insert(id, a);
                    }
                }
            }
        }
        i.roots
            .sort_by_key(|p| std::cmp::Reverse(p.path.components().count()));
        Ok(i)
    }
    fn resolve(&self, id: &str, user: &str) -> Account {
        if let Some(a) = self.known.get(id) {
            return a.clone();
        }
        let mut matches = self.profiles.values().filter(|a| {
            !user.is_empty() && a.user.as_deref() == Some(user) && (id.is_empty() || a.id.is_none())
        });
        let mut a = matches.next().cloned().unwrap_or_default();
        if matches.next().is_some() {
            a = Account::default()
        }
        if !id.is_empty() {
            a.id = Some(id.into())
        }
        if !user.is_empty() {
            a.user = Some(user.into())
        }
        a
    }
}
fn local_git(dir: &Path) -> (Option<String>, Option<String>) {
    for root in dir.ancestors() {
        let dot = root.join(".git");
        let git = if dot.is_dir() {
            dot
        } else if dot.is_file() {
            let Ok(s) = fs::read_to_string(dot) else {
                continue;
            };
            let Some(p) = s.trim().strip_prefix("gitdir: ") else {
                continue;
            };
            root.join(p)
        } else {
            continue;
        };
        let common = fs::read_to_string(git.join("commondir"))
            .map(|v| git.join(v.trim()))
            .unwrap_or(git);
        let mut origin = false;
        let mut url = None;
        if let Ok(s) = fs::read_to_string(common.join("config")) {
            for l in s.lines().map(str::trim) {
                if l.starts_with('[') {
                    origin = l == "[remote \"origin\"]"
                } else if origin
                    && let Some(("url", v)) = l.split_once('=').map(|(k, v)| (k.trim(), v.trim()))
                {
                    url = repo(v);
                    break;
                }
            }
        }
        return (url, Some(root.to_string_lossy().to_string()));
    }
    (None, None)
}
fn opt(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}
fn text(r: &rusqlite::Row<'_>, n: usize) -> rusqlite::Result<String> {
    Ok(r.get::<_, Option<String>>(n)?.unwrap_or_default())
}
fn projects(db: &Connection, i: &mut Index, c: &Config, all: bool) -> Result<()> {
    let mut parents = Map::new();
    let mut q =
        db.prepare("select id,parent_thread_id from threads where parent_thread_id is not null")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        parents.insert(r.get(0)?, r.get(1)?);
    }
    let mut q = db.prepare("select id,cwd,repository,project,root,depth,project_method from threads where ? or root is null or id in (select thread_id from usage_events where id>(select coalesce(max(event_id),0) from attribution))")?;
    let mut rows = q.query([all])?;
    while let Some(r) = rows.next()? {
        let id = text(r, 0)?;
        let mut root = &id;
        let mut seen = HashSet::new();
        while let Some(next) = parents.get(root) {
            if !seen.insert(root) {
                root = &id;
                break;
            }
            root = next
        }
        let cwd = text(r, 1)?;
        let path = Path::new(i.hints.get(&id).map(String::as_str).unwrap_or(&cwd));
        let (git, tree) = i.git.entry(path.into()).or_insert_with(|| {
            if path.is_absolute() {
                local_git(path)
            } else {
                (None, None)
            }
        });
        let repo = r.get::<_, Option<String>>(2)?.or_else(|| git.clone());
        let manual = &c.attribution.projects;
        let m = manual
            .get(&id)
            .or_else(|| repo.as_ref().and_then(|u| manual.get(u)))
            .or_else(|| {
                manual
                    .iter()
                    .filter(|(k, _)| expand(k).is_absolute() && path.starts_with(expand(k)))
                    .max_by_key(|(k, _)| expand(k).components().count())
                    .map(|x| x.1)
            });
        let direct = i
            .assigned
            .get(&id)
            .or_else(|| i.assigned.get(root))
            .and_then(|x| i.projects.get(x));
        let known = i.roots.iter().find(|p| path.starts_with(&p.path));
        let (name, method) = if let Some(n) = m {
            (Some(n.clone()), "manual")
        } else if let Some(p) = direct {
            (Some(p.name.clone()), "assignment")
        } else if let Some(u) = &repo {
            (Some(u.clone()), "git")
        } else if let Some(p) = known {
            (Some(p.name.clone()), "root")
        } else if let Some(p) = path.file_name() {
            (Some(p.to_string_lossy().to_string()), "cwd")
        } else {
            (None, "unknown")
        };
        let project = direct.or(known);
        let depth = seen.len() as i64;
        if r.get::<_, Option<String>>(3)? != name
            || text(r, 4)? != *root
            || r.get::<_, Option<i64>>(5)? != Some(depth)
            || text(r, 6)? != method
            || r.get::<_, Option<String>>(2)? != repo
        {
            db.execute(
                "UPDATE sync_outbox SET pending=1,revision=revision+1,next_attempt=0
            WHERE event_id IN (SELECT id
            FROM usage_events
            WHERE thread_id=?)",
                [&id],
            )?;
        }
        db.prepare_cached("UPDATE threads SET root=?,depth=?,project=?,project_root=?,project_group=?,project_method=?,
            repository=?,worktree=?
            WHERE id=?")?.execute(params![root,depth,name,project.map(|p|p.path.to_string_lossy()),project.and_then(|p|p.group.as_ref()),method,repo,tree.as_ref(),id])?;
    }
    Ok(())
}
// Prefer the more granular rollout. Without a turn ID require a unique,
// exact match of input and output totals within the same thread.
fn reconcile_exec(db: &Connection) -> Result<bool> {
    let count = db.execute(
        "
        WITH rollouts AS (
          SELECT thread_id,turn_id,sum(input_tokens) inputs,sum(output_tokens) outputs
          FROM usage_events WHERE active=1 AND source_format!='exec_jsonl'
          AND thread_id IN (SELECT thread_id FROM usage_events WHERE source_format='exec_jsonl')
          GROUP BY thread_id,turn_id
        ), candidates AS (
          SELECT e.id,r.thread_id,r.turn_id,
            count(*) OVER (PARTITION BY e.id) num_turns,
            count(*) OVER (PARTITION BY r.thread_id,r.turn_id) num_exec
          FROM usage_events e JOIN rollouts r ON e.thread_id=r.thread_id
          WHERE e.source_format='exec_jsonl' AND
            (e.turn_id=r.turn_id OR ((e.turn_id IS NULL OR r.turn_id IS NULL)
            AND e.input_tokens=r.inputs AND e.output_tokens=r.outputs))
        )
        INSERT OR IGNORE INTO exec_matches(event_id,exec_id)
        SELECT u.id,c.id FROM candidates c JOIN usage_events u
          ON c.thread_id=u.thread_id AND c.turn_id IS u.turn_id
        WHERE c.num_turns=1 AND c.num_exec=1 AND u.active=1 AND u.source_format!='exec_jsonl'",
        [],
    )?;
    if count > 0 {
        db.execute("UPDATE usage_events SET active=0 WHERE active=1 AND id IN (SELECT exec_id FROM exec_matches)",[])?;
    }
    Ok(count > 0)
}
// An exclusive home is evidence only if every known physical copy of
// the thread agrees. A shared rollout must not acquire an arbitrary owner.
fn home_owners(db: &Connection, c: &Config) -> Result<Map> {
    let homes = c
        .providers
        .codex
        .app_homes
        .iter()
        .map(|h| (expand(&h.directory), &h.application))
        .collect::<Vec<_>>();
    if homes.is_empty() {
        return Ok(Map::new());
    }
    let mut owners = HashMap::<String, Option<String>>::new();
    let mut q=db.prepare("SELECT thread_id,path FROM source_files WHERE thread_id IS NOT NULL AND json_extract(state,'$.context_hash') IS NULL")?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let file = PathBuf::from(text(row, 1)?);
        let owner = homes
            .iter()
            .find(|(root, _)| {
                file.starts_with(root.join("sessions"))
                    || file.starts_with(root.join("archived_sessions"))
            })
            .map(|(_, app)| (*app).clone());
        owners
            .entry(text(row, 0)?)
            .and_modify(|previous| {
                if *previous != owner {
                    *previous = None
                }
            })
            .or_insert(owner);
    }
    Ok(owners
        .into_iter()
        .filter_map(|(id, owner)| Some((id, owner?)))
        .collect())
}

fn ownership_changed(db: &Connection, owners: &Map) -> Result<bool> {
    let mut q = db.prepare(
        "SELECT DISTINCT e.thread_id,a.application,a.application_method
        FROM attribution a JOIN usage_events e ON a.event_id=e.id
        WHERE a.application_method IN ('configured_home','origin_inferred','unknown')",
    )?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let old = (text(row, 2)? == "configured_home")
            .then(|| text(row, 1))
            .transpose()?;
        if old.as_ref() != owners.get(&text(row, 0)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

// A runtime identifies how Codex was called. Only a client name or
// independent evidence identifies the app that initiated the call.
fn resolve_application<'a>(
    aliases: &'a Aliases,
    creator: &'a str,
    turn: &'a str,
    logged: Option<&'a str>,
    kraiven: bool,
    owner: Option<&'a str>,
) -> (&'a str, &'static str, Option<&'static str>) {
    let raw = if turn.is_empty() { creator } else { turn };
    let runtime = codex_runtime(raw);
    let name = aliases.application(raw);
    let (application, method) = if !turn.is_empty() && name != UNKNOWN_APP {
        (name, "turn")
    } else if let Some(app) = logged {
        (app, "application_log")
    } else if kraiven {
        ("Kraiven", "kraiven_turn")
    } else if let Some(app) = owner {
        (app, "configured_home")
    } else if name == UNKNOWN_APP {
        (UNKNOWN_APP, "unknown")
    } else {
        (name, "origin_inferred")
    };
    (application, method, runtime)
}

/// Upgrade only application evidence. No rollout reads, pricing changes
/// or account resolution are needed to migrate a previously collected DB.
pub(super) fn migrate_applications(db: &Connection, aliases: &Aliases) -> Result<()> {
    let mut q = db.prepare(
        "SELECT e.id,t.originator,e.explicit_app,a.application_method,x.explicit_app
      FROM usage_events e JOIN threads t ON t.id=e.thread_id
      JOIN attribution a ON a.event_id=e.id LEFT JOIN exec_matches m ON m.event_id=e.id
      LEFT JOIN usage_events x ON x.id=m.exec_id WHERE e.source_format!='exec_jsonl'",
    )?;
    let mut rows = q.query([])?;
    let mut update=db.prepare("UPDATE attribution SET application=?2,application_method=?3,runtime_hint=?4 WHERE event_id=?1")?;
    let mut hint = db.prepare("UPDATE attribution SET runtime_hint=?2 WHERE event_id=?1")?;
    while let Some(row) = rows.next()? {
        let id = row.get::<_, i64>(0)?;
        let creator = text(row, 1)?;
        let turn = text(row, 2)?;
        let logged = row.get::<_, Option<String>>(4)?;
        let (name, method, runtime) =
            resolve_application(aliases, &creator, &turn, logged.as_deref(), false, None);
        if matches!(text(row, 3)?.as_str(), "origin_inferred" | "turn") {
            if runtime.is_some() || method == "unknown" {
                update.execute(params![id, name, method, runtime])?;
            }
        } else if runtime.is_some() {
            hint.execute(params![id, runtime])?;
        }
    }
    Ok(())
}

pub fn derive(db: &Connection, c: &Config, cat: &Catalog, all: bool) -> Result<usize> {
    let mut i = Index::load(c)?;
    let owners = home_owners(db, c)?;
    let all = all
        || db.query_row(
            "SELECT EXISTS(SELECT 1 FROM dirty WHERE singleton=2)",
            [],
            |r| r.get::<_, bool>(0),
        )?;
    // A copy in a shared home can change the evidence for an existing
    // thread even if every response in that file was already imported.
    let all = all || (!c.providers.codex.app_homes.is_empty() && ownership_changed(db, &owners)?);
    let after: i64 = if all {
        0
    } else {
        db.query_row(
            "SELECT coalesce(max(event_id),0) FROM attribution",
            [],
            |r| r.get(0),
        )?
    };
    let new_parent: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM threads WHERE root IS NULL)",
        [],
        |r| r.get(0),
    )?;
    projects(db, &mut i, c, all || new_parent)?;
    // Prefer response telemetry and remove turns replayed from an ancestor.
    db.execute("UPDATE usage_events AS e SET active=0
      WHERE thread_id IN (SELECT thread_id FROM usage_events WHERE id>?1 UNION SELECT id FROM threads WHERE forked_from_id IS NOT NULL)
      AND active=1 AND source_format='counter' AND (
        EXISTS(SELECT 1 FROM usage_events m WHERE m.thread_id=e.thread_id
          AND m.turn_id IS e.turn_id AND m.source_format='response'
          AND (e.turn_id IS NOT NULL OR (m.total_tokens=e.total_tokens AND abs(unixepoch(m.occurred_at)-unixepoch(e.occurred_at))<=2)))
        OR EXISTS(SELECT 1 FROM threads t JOIN usage_events x ON x.turn_id=e.turn_id
          WHERE t.id=e.thread_id AND t.forked_from_id IS NOT NULL AND x.thread_id<>e.thread_id
          AND (x.thread_id=t.forked_from_id OR x.thread_id=t.root))
      );",[after])?;
    let after = if reconcile_exec(db)? { 0 } else { after };
    let mut q=db.prepare("SELECT e.id,e.thread_id,e.turn_id,e.root_turn_id,e.explicit_account,e.explicit_app,e.plan_type,
            t.creator_account_id,t.creator_user_id,t.originator,e.model,e.service_tier,e.occurred_at,
            e.input_tokens,e.cached_input_tokens,e.output_tokens,e.reasoning_output_tokens,e.total_tokens,t.root,
            coalesce(e.exec_metadata,x.exec_metadata),x.explicit_app,e.source_format
            FROM usage_events e JOIN threads t ON t.id=e.thread_id
            LEFT JOIN exec_matches m ON m.event_id=e.id LEFT JOIN usage_events x ON x.id=m.exec_id
            WHERE e.id>?")?;
    let mut rows = q.query([after])?;
    let mut save=db.prepare("INSERT INTO attribution
            VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)
            ON CONFLICT(event_id) DO UPDATE SET application=excluded.application,
            application_method=excluded.application_method,account=excluded.account,
            account_id=excluded.account_id,user_id=excluded.user_id,profile_id=excluded.profile_id,
            account_method=excluded.account_method,confidence=excluded.confidence,
            conflict=excluded.conflict,cost_pico=excluded.cost_pico,currency=excluded.currency,
            pricing_version=excluded.pricing_version,runtime_hint=excluded.runtime_hint
            WHERE (application,application_method,account,account_id,user_id,profile_id,account_method,
            confidence,conflict,cost_pico,currency,pricing_version,runtime_hint) IS NOT (excluded.application,
            excluded.application_method,excluded.account,excluded.account_id,excluded.user_id,
            excluded.profile_id,excluded.account_method,excluded.confidence,excluded.conflict,
            excluded.cost_pico,excluded.currency,excluded.pricing_version,excluded.runtime_hint)")?;
    while let Some(r) = rows.next()? {
        let id = text(r, 1)?;
        let turn = text(r, 2)?;
        let root = text(r, 3)?;
        let explicit = text(r, 4)?;
        let origin = text(r, 5)?;
        let plan = text(r, 6)?;
        let creator = text(r, 7)?;
        let user = text(r, 8)?;
        let original = text(r, 9)?;
        let kp = i.turns.get(&turn).or_else(|| i.turns.get(&root));
        let exec = r.get::<_, Option<V>>(19)?.unwrap_or(V::Null);
        let matched_app = text(r, 20)?;
        let is_exec = text(r, 21)? == "exec_jsonl";
        let (application, method, runtime) = if is_exec {
            (origin.as_str(), "application_log", None)
        } else {
            resolve_application(
                &c.attribution,
                &original,
                &origin,
                opt(&matched_app),
                kp.is_some(),
                owners.get(&id).map(String::as_str),
            )
        };
        let h = i.history.get(&id).unwrap_or(&V::Null);
        let ancestor = i.history.get(&text(r, 18)?).unwrap_or(&V::Null);
        let mixed = h["turn_accounts"]
            .get(&turn)
            .or_else(|| ancestor["turn_accounts"].get(&root))
            .unwrap_or(&V::Null);
        let mut candidates = vec![];
        if !explicit.is_empty() {
            candidates.push((i.resolve(&explicit, ""), "turn", "high"))
        }
        if let Some(a) = kp.and_then(|p| i.profiles.get(p)) {
            candidates.push((a.clone(), "kraiven_turn", "high"))
        }
        if mixed.is_object() {
            candidates.push((Account::read(mixed), "mixed_by_turn", "high"))
        }
        if let Some(profile) = string(&exec["profile_id"]) {
            candidates.push((
                Account {
                    profile: Some(profile),
                    alias: string(&exec["profile_label"]),
                    ..Default::default()
                },
                "factory_profile",
                "medium",
            ))
        }
        if !creator.is_empty() {
            candidates.push((i.resolve(&creator, &user), "creator", "medium"))
        }
        if h["method"] == "account_id_log" {
            candidates.push((Account::read(h), "account_id_log", "high"))
        }
        if h["method"] == "inferred_plan" {
            candidates.push((Account::read(h), "inferred_plan", "medium"))
        }
        if let Some(a) = i
            .chats
            .get(&id)
            .or_else(|| i.chats.get(&text(r, 18).unwrap_or_default()))
            .and_then(|p| i.profiles.get(p))
        {
            candidates.push((a.clone(), "chat", "low"))
        }
        if let Some(n) = c.attribution.plan_aliases.get(&plan) {
            candidates.push((
                Account {
                    alias: Some(n.clone()),
                    ..Default::default()
                },
                "configured_plan",
                "low",
            ))
        }
        if !user.is_empty() {
            candidates.push((i.resolve("", &user), "creator_user", "low"))
        }
        let conflict = candidates
            .iter()
            .filter_map(|x| x.0.id.as_ref())
            .collect::<HashSet<_>>()
            .len()
            > 1;
        let evidence = conflict.then(|| {
            json!(
                candidates
                    .iter()
                    .map(|(a, m, _)| (m, &a.id))
                    .collect::<Vec<_>>()
            )
        });
        let (a, how, conf) =
            candidates
                .into_iter()
                .next()
                .unwrap_or((Account::default(), "unknown", "unknown"));
        let alias = [&a.id, &a.profile, &a.user]
            .iter()
            .find_map(|x| {
                x.as_ref()
                    .and_then(|v| c.attribution.account_aliases.get(v))
            })
            .or(a.alias.as_ref())
            .or(a.id.as_ref())
            .or(a.user.as_ref())
            .filter(|s| !s.contains('@'));
        let t = Tokens {
            input_tokens: r.get(13)?,
            cached_input_tokens: r.get(14)?,
            output_tokens: r.get(15)?,
            reasoning_output_tokens: r.get(16)?,
            total_tokens: r.get(17)?,
        };
        let cost = if c.pricing.enabled {
            cat.cost(
                t,
                &text(r, 10)?,
                opt(&text(r, 11)?).unwrap_or("standard"),
                &text(r, 12)?[..10],
                &c.pricing.currency,
                // An Exec turn may span many requests. Its sum cannot prove
                // that any individual request crossed a context threshold.
                if is_exec { 1 } else { t.input_tokens.max(1) },
            )
        } else {
            None
        };
        save.execute(params![
            r.get::<_, i64>(0)?,
            opt(application),
            method,
            alias,
            a.id,
            a.user,
            a.profile,
            how,
            conf,
            evidence,
            cost,
            cost.map(|_| &c.pricing.currency),
            cost.map(|_| &cat.version),
            runtime
        ])?;
    }
    Ok(i.history.len())
}
