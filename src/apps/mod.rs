//! Terminal commands. Inspections work without creating a config or opening a writable database.
mod inventory;
mod probe;
use anyhow::{Context, Result, bail, ensure};
use clap::{Subcommand, ValueEnum};
use raventrace_collector::{
    adapters::{exec, sqlite},
    config::*,
};
use serde_json::{Value as V, json};
use std::path::{Path, PathBuf};
use toml_edit::{ArrayOfTables, Item, Table, value};

#[derive(Subcommand)]
pub enum Command {
    /// List configured and observed applications with local totals
    List,
    /// Show paths, settings and usage by application name or raw originator
    Get { name: String },
    /// Inspect local evidence or sample one directory without collecting
    Detect {
        /// Check a possible Codex home or dedicated Exec log directory
        #[arg(long)]
        directory: Option<String>,
    },
    /// Register a dedicated directory or name a shared Codex originator
    Add {
        #[arg(long)]
        name: String,
        #[arg(long = "type", value_enum)]
        kind: Kind,
        /// Existing directory for codex-exec or codex-home
        #[arg(long, conflicts_with = "originator")]
        directory: Option<String>,
        /// Exact identifier for an originator mapping
        #[arg(long)]
        originator: Option<String>,
    },
    /// Remove all user mappings for a name, preserving logs and events
    Remove { name: String },
}
#[derive(Clone, Copy, ValueEnum, PartialEq)]
pub enum Kind {
    CodexExec,
    CodexHome,
    Originator,
}

impl Command {
    pub fn read_only(&self) -> bool {
        matches!(self, Self::List | Self::Get { .. } | Self::Detect { .. })
    }
    pub fn inspect(&self, path: &Path, db_path: &Path) -> Result<V> {
        let c: Config = if path.try_exists()? {
            parse(path)?
        } else {
            toml::from_str(include_str!("../../config.toml"))?
        };
        if let Self::Detect {
            directory: Some(dir),
        } = self
        {
            return Ok(probe::sample(&directory(dir)?, &c));
        }
        let apps = inventory::read(&c, db_path)?;
        match self {
            Self::Get { name } => {
                let mut app = apps
                    .iter()
                    .find(|a| same(a["name"].as_str().unwrap(), name))
                    .or_else(|| {
                        apps.iter().find(|a| {
                            a["originators"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .any(|o| o == name)
                        })
                    })
                    .cloned()
                    .context("unknown application, try apps list")?;
                app["config_file"] = json!(path);
                Ok(app)
            }
            Self::List => Ok(V::Array(
                apps.into_iter()
                    .map(|mut a| {
                        a.as_object_mut().unwrap().remove("sources");
                        a
                    })
                    .collect(),
            )),
            Self::Detect { .. } => Ok(probe::configured(&c, apps)),
            _ => unreachable!(),
        }
    }

    pub fn modify(&self, path: &Path, db_path: &Path, c: &Config) -> Result<V> {
        let (name, action) = match self {
            Self::Add { name, .. } => (name, "added"),
            Self::Remove { name } => (name, "removed"),
            _ => unreachable!(),
        };
        let name = exec::label(name).context("invalid application name")?;
        let mut changed = 0;
        edit_config(path, |doc| {
            match self {
                Self::Add {
                    kind,
                    directory: dir,
                    originator,
                    ..
                } => {
                    if *kind == Kind::Originator {
                        let raw = originator
                            .as_deref()
                            .and_then(exec::label)
                            .context("use --originator with --type originator")?;
                        if let Some(old) = c.attribution.application_aliases.get(&raw) {
                            ensure!(
                                same(old, &name),
                                "originator already assigned, remove its mapping first"
                            );
                            return Ok(());
                        }
                        let attr = doc["attribution"]
                            .as_table_mut()
                            .context("expected attribution table")?;
                        let aliases = attr
                            .entry("application_aliases")
                            .or_insert(Item::Table(Table::new()));
                        aliases[&raw] = value(&name);
                    } else {
                        let dir = directory(
                            dir.as_deref()
                                .context("this source type requires --directory")?,
                        )?;
                        if registered(&dir, *kind, &name, c)? {
                            return Ok(());
                        }
                        let key = if *kind == Kind::CodexHome {
                            "app_homes"
                        } else {
                            "exec_logs"
                        };
                        let codex = doc["providers"]["codex"]
                            .as_table_mut()
                            .context("expected codex table")?;
                        let entries = codex
                            .entry(key)
                            .or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
                        let mut record = Table::new();
                        record["application"] = value(&name);
                        record["directory"] = value(dir.to_str().context("expected a UTF-8 path")?);
                        if let Some(tables) = entries.as_array_of_tables_mut() {
                            tables.push(record)
                        } else {
                            entries
                                .as_array_mut()
                                .context("expected a directory list")?
                                .push(record.into_inline_table())
                        }
                    }
                    changed = 1;
                }
                Self::Remove { .. } => {
                    for key in ["exec_logs", "app_homes"] {
                        let codex = doc["providers"]["codex"]
                            .as_table_mut()
                            .context("expected codex table")?;
                        if let Some(entries) = codex.get_mut(key) {
                            if let Some(tables) = entries.as_array_of_tables_mut() {
                                for idx in (0..tables.len()).rev() {
                                    if tables
                                        .get(idx)
                                        .and_then(|t| t.get("application"))
                                        .and_then(Item::as_str)
                                        .is_some_and(|s| same(s, &name))
                                    {
                                        tables.remove(idx);
                                        changed += 1;
                                    }
                                }
                                if tables.is_empty() {
                                    codex.remove(key);
                                }
                            } else if let Some(values) = entries.as_array_mut() {
                                let old = values.len();
                                values.retain(|v| {
                                    !v.as_inline_table()
                                        .and_then(|t| t.get("application"))
                                        .and_then(|a| a.as_str())
                                        .is_some_and(|s| same(s, &name))
                                });
                                changed += old - values.len();
                            }
                        }
                    }
                    for (raw, owner) in &c.attribution.application_aliases {
                        if same(owner, &name) {
                            doc["attribution"]["application_aliases"]
                                .as_table_like_mut()
                                .context("expected alias table")?
                                .remove(raw);
                            changed += 1;
                        }
                    }
                    if changed == 0 {
                        bail!(
                            "no user mappings to remove, built-in integrations and history are retained"
                        )
                    }
                }
                _ => unreachable!(),
            }
            // Write the marker first. A failed config rename only causes a harmless refresh.
            if db_path.is_file() {
                let db = sqlite::open(path.parent().unwrap(), c)?;
                db.execute("INSERT OR IGNORE INTO dirty VALUES(2)", [])?;
            }
            Ok(())
        })?;
        Ok(
            json!({"name":name,"action":if changed>0{action}else{"unchanged"},"mappings_changed":changed,"next":"collect"}),
        )
    }

    pub fn print(&self, v: &V) {
        let join = |values: &V| {
            values
                .as_array()
                .unwrap()
                .iter()
                .filter_map(V::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let field = |a: &V, k: &str| a[k].as_str().unwrap_or_default().to_owned();
        let show_sample = |s: &V| {
            println!(
                "{}  [{}]  {}",
                field(s, "directory"),
                field(s, "format"),
                field(s, "action")
            );
            if let Some(app) = s["application"].as_str() {
                println!("  Application  {app}")
            }
            for item in s["originators"].as_array().unwrap() {
                println!(
                    "  {} -> {} ({})",
                    field(item, "originator"),
                    field(item, "application"),
                    field(item, "mapping")
                );
            }
            println!(
                "  Sampled {} files, {} rollouts, {} Exec logs, {} read errors",
                s["sampled_files"], s["rollout_matches"], s["exec_matches"], s["errors"]
            );
        };
        match self {
            Self::List => {
                println!(
                    "{:<28} {:>9} {:>18}   Evidence",
                    "Application", "Events", "Tokens"
                );
                for app in v.as_array().unwrap() {
                    println!(
                        "{:<28} {:>9} {:>18}   {}",
                        field(app, "name"),
                        app["events"].as_i64().unwrap(),
                        app["total_tokens"].as_i64().unwrap(),
                        join(&app["evidence"])
                    );
                }
            }
            Self::Detect { directory: None } => {
                println!("Local history and configuration");
                for app in v["applications"].as_array().unwrap() {
                    println!("  {:<26} {}", field(app, "name"), join(&app["evidence"]));
                }
                println!("\nDirectory samples");
                for sample in v["directories"].as_array().unwrap() {
                    show_sample(sample)
                }
            }
            Self::Detect { .. } => show_sample(v),
            Self::Get { .. } => {
                println!("{}  ({})", field(v, "name"), field(v, "provider"));
                println!("{} events, {} tokens", v["events"], v["total_tokens"]);
                println!("Evidence       {}", join(&v["evidence"]));
                if !v["runtimes"].as_array().unwrap().is_empty() {
                    println!("Runtimes       {}", join(&v["runtimes"]))
                }
                if !v["originators"].as_array().unwrap().is_empty() {
                    println!("Originators    {}", join(&v["originators"]))
                }
                println!("Config         {}", field(v, "config_file"));
                for source in v["sources"].as_array().unwrap() {
                    println!("\n[{}]", field(source, "type"));
                    for (key, val) in source.as_object().unwrap() {
                        if key != "type" {
                            println!(
                                "{key:<18} {}",
                                val.as_str()
                                    .map(String::from)
                                    .unwrap_or_else(|| val.to_string())
                            )
                        }
                    }
                }
            }
            _ => println!(
                "{}  {} ({} mappings changed). Run raventrace-collector collect to refresh usage.",
                field(v, "name"),
                field(v, "action"),
                v["mappings_changed"]
            ),
        }
    }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b.trim())
}
fn directory(raw: &str) -> Result<PathBuf> {
    let p = expand(raw)
        .canonicalize()
        .context("directory unavailable")?;
    ensure!(p.is_dir(), "expected a directory");
    Ok(p)
}
fn registered(dir: &Path, kind: Kind, name: &str, c: &Config) -> Result<bool> {
    let p = &c.providers.codex;
    let resolve = |s: &str| {
        let v = expand(s);
        v.canonicalize().unwrap_or(v)
    };
    let overlaps = |other: &Path| dir.starts_with(other) || other.starts_with(dir);
    for (other_kind, entries) in [
        (Kind::CodexExec, &p.exec_logs),
        (Kind::CodexHome, &p.app_homes),
    ] {
        for entry in entries {
            let other = resolve(&entry.directory);
            if other == dir && other_kind == kind && same(&entry.application, name) {
                return Ok(true);
            }
            ensure!(
                !overlaps(&other),
                "directory overlaps an existing application mapping"
            )
        }
    }
    for home in std::iter::once(&p.home).chain(&p.additional_homes) {
        let home = resolve(home);
        ensure!(
            dir != home
                && !overlaps(&home.join("sessions"))
                && !overlaps(&home.join("archived_sessions")),
            "shared Codex home, use an originator mapping"
        )
    }
    ensure!(
        !overlaps(&resolve(&c.integrations.ai_factory.data_dir).join("sessions")),
        "directory overlaps the AI Factory integration"
    );
    if kind == Kind::CodexHome {
        ensure!(
            dir.join("sessions").is_dir() || dir.join("archived_sessions").is_dir(),
            "expected a Codex home containing sessions or archived_sessions"
        )
    }
    Ok(false)
}
