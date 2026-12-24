mod apps;
use anyhow::{Context, Result, ensure};
use chrono::{Days, Local, NaiveDate};
use clap::{Parser, Subcommand};
use raventrace_collector::{
    adapters::{
        ai_factory, attribution, credentials, exec, http, report, scheduler::Launch, sqlite::*,
    },
    application::{Report, collect_chunk},
    config::*,
    ports::{Provider, ScheduleState, Scheduler},
};
use serde_json::{Value as V, json};
use std::{fs, path::PathBuf};

#[derive(Parser)]
#[command(
    version,
    about = "Collect and inspect local AI coding usage",
    disable_help_subcommand = true
)]
struct Cli {
    /// Use a separate data directory and TOML file
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Print machine-readable results
    #[arg(long, global = true)]
    json: bool,
    /// Enable debug logging
    #[arg(long, global = true, conflicts_with = "quiet")]
    verbose: bool,
    /// Suppress progress and summaries
    #[arg(long, global = true)]
    quiet: bool,
    #[command(subcommand)]
    command: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    /// Show background schedule, usage totals and sync queue
    Status,
    /// Enable automatic collection now and at future logins
    Start,
    /// Pause automatic collection across logins, keeping manual commands available
    Stop,
    /// Reload the installed schedule and start collecting immediately
    Restart {
        /// Save a new collection interval in seconds
        #[arg(long, value_parser=clap::value_parser!(u32).range(1..))]
        interval: Option<u32>,
    },
    /// Import pending usage locally
    Collect {
        /// Preview the import without committing usage
        #[arg(long, conflicts_with = "sync")]
        dry_run: bool,
        /// Also send queued events if sync is enabled
        #[arg(long)]
        sync: bool,
    },
    /// Summarize usage by date, application, account or project
    Stats {
        #[arg(long, group = "period")]
        today: bool,
        /// Include the last N calendar days, including today
        #[arg(long, group = "period")]
        days: Option<u64>,
        #[arg(long, group = "period")]
        all_time: bool,
        /// Comma-separated dimensions
        #[arg(long, value_delimiter = ',',value_parser=["app","account","project","repository","model","device","day","agent","session","role","depth","subagent","workflow","node","run","runtime","source","provider","repair"])]
        group_by: Vec<String>,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        app: Option<String>,
    },
    /// Summarize usage by account
    Accounts,
    /// Summarize usage by project
    Projects,
    /// Export effective events to standard output
    Export {
        #[arg(long,value_parser=["json","jsonl","csv"])]
        format: String,
    },
    /// Import historical usage from configured or additional Codex homes
    Backfill {
        /// Inclusive UTC date (YYYY-MM-DD)
        #[arg(long)]
        from: Option<NaiveDate>,
        /// Codex home to scan once, repeatable
        #[arg(long)]
        source: Vec<String>,
    },
    /// Update this executable from the latest stable GitHub Release
    Update {
        /// Check for a newer version without downloading or installing it
        #[arg(long)]
        check: bool,
    },
    /// Verify a device token, store it in the OS credential store and enable sync
    Login {
        /// API origin (prompt when omitted). The token is always entered privately
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// Verify this installation's device token without sending usage
    Whoami,
    /// Disable sync and remove the locally managed token without revoking it remotely
    Logout,
    /// Send queued events to the configured endpoint
    Sync {
        /// Inspect the queue without contacting the server
        #[arg(long, conflicts_with = "retry")]
        status: bool,
        /// Ignore the current retry delay
        #[arg(long)]
        retry: bool,
    },
    /// Inspect application evidence and manage local source mappings
    Apps {
        #[command(subcommand)]
        command: apps::Command,
    },
    /// List configured sources and available log counts
    Sources,
    /// Check source discovery, integrations, SQLite and launchd
    Doctor,
    /// Refresh attribution from current metadata and aliases
    Reattribute,
    /// Refresh estimates using the local pricing catalog
    RecalculateCosts,
    /// Rescan all configured history, preserving device identity
    Rebuild,
    /// Remove the background job and macOS command, preserving history by default
    Uninstall {
        /// Also delete the default local database, settings, catalog and log
        #[arg(long)]
        purge: bool,
    },
    // Compatibility entry points for the installer, existing plists and scripts.
    #[command(hide = true)]
    Init,
    #[command(hide = true)]
    Install {
        #[arg(long,value_parser=clap::value_parser!(u32).range(1..))]
        interval: Option<u32>,
    },
    #[command(hide = true)]
    Run,
}
fn schedule_info() -> Result<V> {
    let state = Launch.state()?;
    Ok(
        json!({"status":state,"installed":state!=ScheduleState::NotInstalled,"scheduler":if cfg!(target_os="macos"){"launchd"}else if cfg!(windows){"task_scheduler"}else{"manual"}}),
    )
}

fn source_count(c: &Config) -> usize {
    let codex = &c.providers.codex;
    let factory = &c.integrations.ai_factory;
    if !codex.enabled {
        return 0;
    }
    codex.homes().count()
        + codex.exec_logs.len()
        + usize::from(factory.enabled && expand(&factory.data_dir).join("sessions").is_dir())
}
fn discover(
    p: &Codex,
    c: &Config,
    homes_only: bool,
) -> Result<Vec<raventrace_collector::ports::Source>> {
    let mut files = p.discover()?;
    if p.enabled && !homes_only {
        ai_factory::discover(&c.integrations.ai_factory, &mut files)?;
        exec::discover(&p.exec_logs, &mut files)?;
    }
    Ok(files)
}
fn status(db: &rusqlite::Connection, c: &Config, sync_only: bool) -> Result<V> {
    let mut v = report::status(db)?;
    v["sync_enabled"] = json!(c.sync.enabled);
    if sync_only {
        v.as_object_mut()
            .unwrap()
            .retain(|key, _| matches!(key.as_str(), "sync_enabled" | "last_sync" | "pending_sync"));
    } else {
        v.as_object_mut()
            .unwrap()
            .extend(schedule_info()?.as_object().unwrap().clone());
        v["interval_seconds"] = json!(c.collector.interval_seconds);
        v["sources"] = json!(source_count(c));
    }
    Ok(v)
}
fn prompt_login(endpoint: Option<&str>) -> Result<(reqwest::Url, String)> {
    use std::io::{self, IsTerminal, Write};
    ensure!(
        cfg!(any(target_os = "macos", windows)),
        "device login requires macOS or Windows"
    );
    ensure!(
        io::stdin().is_terminal(),
        "login requires an interactive terminal"
    );
    let mut input = String::new();
    let raw = if let Some(value) = endpoint {
        value
    } else {
        eprint!("API endpoint [http://localhost:8081]: ");
        io::stderr().flush()?;
        ensure!(io::stdin().read_line(&mut input)? > 0, "login cancelled");
        if input.trim().is_empty() {
            "http://localhost:8081"
        } else {
            input.trim()
        }
    };
    let url = credentials::endpoint(raw)?;
    let token = rpassword::prompt_password(format!(
        "Device token for {} (hidden): ",
        url.origin().ascii_serialization()
    ))?;
    Ok((url, token))
}

fn execute(cli: &Cli) -> Result<V> {
    use Cmd::*;
    if let Update { check } = cli.command {
        return raventrace_collector::adapters::update::run(check);
    }
    // Control the installed job independently of the lock held by a running collection.
    if matches!(cli.command, Start | Stop | Restart { .. }) {
        if let Some(path) = &cli.config {
            Launch.check_config(path)?;
        }
        match cli.command {
            Start => Launch.start()?,
            Stop => Launch.stop()?,
            Restart { interval } => Launch.restart(interval)?,
            _ => unreachable!(),
        }
        return schedule_info();
    }
    let path = std::path::absolute(
        cli.config
            .clone()
            .unwrap_or(default_dir()?.join("config.toml")),
    )?;
    let dir = path.parent().context("missing directory")?;
    let db_path = dir.join("collector.sqlite");
    if let Apps { command } = &cli.command
        && command.read_only()
    {
        return command.inspect(&path, &db_path);
    }
    if matches!(cli.command, Status | Sync { status: true, .. })
        && db_path.is_file()
        && path.is_file()
    {
        let db = rusqlite::Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        return status(&db, &parse(&path)?, matches!(cli.command, Sync { .. }));
    }
    // A user may leave the prompt open while the background collector runs.
    let login = if let Login { endpoint } = &cli.command {
        Some(prompt_login(endpoint.as_deref())?)
    } else {
        None
    };
    fs::create_dir_all(dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("collector.lock"))?;
    lock.try_lock().context("another collection in progress")?;
    if let Cmd::Uninstall { purge } = cli.command {
        if purge {
            ensure!(
                path == default_dir()?.join("config.toml"),
                "purge only supports default configuration"
            )
        }
        Launch.uninstall()?;
        if purge {
            for p in [
                "config.toml",
                "collector.sqlite",
                "collector.sqlite-wal",
                "collector.sqlite-shm",
                "pricing.toml",
                "collector.lock",
            ]
            .map(|s| dir.join(s))
            .into_iter()
            .chain([expand("~/Library/Logs/RavenTrace/collector.log")])
            {
                if p.try_exists()? {
                    fs::remove_file(p)?
                }
            }
        }
        return Ok(json!({"uninstalled":true,"purged":purge}));
    }
    let c = init(&path)?;
    if let Apps { command } = &cli.command {
        return command.modify(&path, &db_path, &c);
    }
    if matches!(cli.command, Login { .. } | Whoami | Logout) {
        let db = if db_path.is_file() {
            rusqlite::Connection::open_with_flags(
                &db_path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?
        } else {
            open(dir, &c)?
        };
        let device: String = db.query_row("SELECT id FROM devices", [], |row| row.get(0))?;
        drop(db);
        let store = credentials::Keychain;
        return match login {
            Some((url, token)) => {
                credentials::login(&store, &path, &c.sync, &device, &url, token.trim())
            }
            None if matches!(cli.command, Logout) => {
                credentials::logout(&store, &path, &c.sync, &device)
            }
            None => credentials::whoami(&store, &c.sync, &device),
        };
    }
    if !cli.quiet {
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_ansi(false)
            .with_max_level(if cli.verbose {
                tracing::Level::DEBUG
            } else {
                c.collector
                    .log_level
                    .parse()
                    .unwrap_or(tracing::Level::INFO)
            })
            .init()
    }
    let mut db = open(dir, &c)?;
    tracing::debug!("opened local storage");
    let mut p = c.providers.codex.clone();
    match &cli.command {
        Update { .. }
        | Login { .. }
        | Whoami
        | Logout
        | Apps { .. }
        | Uninstall { .. }
        | Start
        | Stop
        | Restart { .. } => unreachable!(),
        Install { interval } => {
            let seconds = interval.unwrap_or(c.collector.interval_seconds);
            ensure!(seconds > 0, "invalid interval");
            if interval.is_some() {
                set_interval(&path, seconds)?;
            }
            drop(db);
            drop(lock);
            Launch.install(&path, seconds)?;
            let mut info = schedule_info()?;
            info["interval"] = json!(seconds);
            Ok(info)
        }
        Init | Sources | Doctor => {
            let files = discover(&p, &c, false)?;
            let sources = p.homes()
                .enumerate()
                .map(|(index, home)| {
                    let base = expand(home);
                    json!({
                        "index": index,
                        "available": base.join("sessions").is_dir() || base.join("archived_sessions").is_dir(),
                        "files": files.iter().filter(|s| s.exec.is_none() && s.path.starts_with(&base)).count()
                    })
                }).collect::<Vec<_>>();
            let mut info = json!({
                "homes":sources,
                "files":files.len(),
                "archived":files.iter().filter(|x|x.archived).count(),
                "sources":source_count(&c),
                "exec_logs":files.iter().filter(|s|s.exec.is_some()).count(),
                "ai_factory_logs":files.iter().filter(|s|s.exec.as_ref().is_some_and(|x|x.run_id.is_some())).count(),
                "ai_factory_available":expand(&c.integrations.ai_factory.data_dir).join("sessions").is_dir(),
                "ai_factory_enabled":c.integrations.ai_factory.enabled && p.enabled,
                "attribution_available":expand(&p.attribution_file).is_file(),
                "kraiven_available":expand(&c.integrations.kraiven.data_dir).join("workspace.json").is_file()
            });
            if !matches!(cli.command, Sources) {
                let check: String = db.query_row("pragma quick_check", [], |r| r.get(0))?;
                ensure!(check == "ok", "database integrity failure");
                info["sqlite"] = json!(check);
                info.as_object_mut()
                    .unwrap()
                    .extend(schedule_info()?.as_object().unwrap().clone());
            }
            Ok(info)
        }
        Status | Sync { status: true, .. } => status(&db, &c, matches!(cli.command, Sync { .. })),
        Stats {
            today,
            days,
            group_by,
            account,
            app,
            ..
        } => {
            let since = if *today {
                Some(Local::now().date_naive().to_string())
            } else if let Some(d) = days {
                ensure!(*d > 0, "invalid days");
                Some(
                    Local::now()
                        .date_naive()
                        .checked_sub_days(Days::new(d - 1))
                        .context("invalid period")?
                        .to_string(),
                )
            } else {
                None
            };
            report::stats(&db, group_by, since, account.clone(), app.clone())
        }
        Accounts | Projects => report::stats(
            &db,
            &[if matches!(cli.command, Accounts) {
                "account"
            } else {
                "project"
            }
            .into()],
            None,
            None,
            None,
        ),
        Export { format } => {
            report::export(&db, format, std::io::stdout().lock())?;
            Ok(V::Null)
        }
        Sync { retry, .. } => Ok(json!({"sent":http::send(&mut db,&c.sync,*retry)?})),
        _ => {
            let mut from = None;
            if let Backfill { source, from: date } = &cli.command {
                from = date.map(|d| d.to_string());
                if let Some((home, rest)) = source.split_first() {
                    p.home = home.clone();
                    p.additional_homes = rest.to_vec();
                    p.app_homes.clear();
                    ensure!(expand(home).is_dir(), "missing backfill home")
                }
            }
            let rebuild = matches!(cli.command, Rebuild);
            let derived = matches!(cli.command, Reattribute | RecalculateCosts);
            let dry = matches!(cli.command, Collect { dry_run: true, .. });
            let mut result = Report::default();
            let mut tx = db.transaction()?;
            if !derived {
                let sources = discover(
                    &p,
                    &c,
                    matches!(&cli.command,Backfill{source,..} if !source.is_empty()),
                )?;
                let mut seen = std::collections::HashSet::new();
                for chunk in sources.chunks(64) {
                    let before = result.processed;
                    collect_chunk(
                        chunk,
                        &mut seen,
                        &mut result,
                        &p,
                        &Store(&tx),
                        from.as_deref(),
                        rebuild,
                    )?;
                    if result.processed > before && !dry && !rebuild {
                        tx.execute("INSERT OR IGNORE INTO dirty VALUES(1)", [])?;
                        tx.commit()?;
                        tx = db.transaction()?;
                    }
                }
            }
            let dirty: bool =
                tx.query_row("SELECT EXISTS(SELECT 1 FROM dirty)", [], |r| r.get(0))?;
            let mut v = json!(result);
            if dirty || derived || rebuild || result.processed > 0 {
                v["attributions"] = json!(attribution::derive(
                    &tx,
                    &c,
                    &parse(&dir.join("pricing.toml"))?,
                    derived || rebuild
                )?);
                tx.execute("DELETE FROM dirty", [])?;
            }
            if matches!(cli.command, Collect { dry_run: true, .. }) {
                tx.rollback()?;
                v["dry_run"] = json!(true);
                return Ok(v);
            }
            if !derived {
                tx.execute("insert into collection_runs(report) values(?)", [&v])?;
                tx.execute("delete from collection_runs where id <= (select max(id)-1000 from collection_runs)",[])?;
                if result.errors == 0 {
                    tx.execute("update devices set last_success=CURRENT_TIMESTAMP", [])?;
                }
            }
            tx.commit()?;
            tracing::info!(report=%v,"local transaction committed");
            if matches!(cli.command, Run | Collect { sync: true, .. }) && c.sync.enabled {
                v["sent"] = json!(http::send(&mut db, &c.sync, false)?)
            }
            Ok(v)
        }
    }
}
fn main() {
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }
    let cli = Cli::parse();
    match execute(&cli) {
        Ok(v) => {
            if !v.is_null() && !cli.quiet {
                if cli.json {
                    println!("{v}")
                } else if let Cmd::Apps { command } = &cli.command {
                    command.print(&v);
                } else if let Some(map) = v.as_object() {
                    if let Some(state) = v["status"].as_str() {
                        let name = match state {
                            "running" => "Running",
                            "stopped" => "Stopped",
                            _ => "Not installed",
                        };
                        println!("{:24} {name}", "Background");
                    }
                    for (k, x) in map {
                        if k == "status" || k == "installed" {
                            continue;
                        }
                        println!("{k:24} {x}")
                    }
                } else {
                    println!("{v:#}")
                }
            }
            if v["errors"].as_u64().unwrap_or(0) > 0
                && matches!(
                    cli.command,
                    Cmd::Collect { .. } | Cmd::Backfill { .. } | Cmd::Run
                )
            {
                std::process::exit(2)
            }
        }
        Err(e) => {
            eprintln!("raventrace-collector: {e}");
            std::process::exit(1)
        }
    }
}
