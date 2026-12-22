use anyhow::{Context, Result, ensure};
use chrono::{Days, Local, NaiveDate};
use clap::{Parser, Subcommand};
use raventrace_collector::{
    adapters::{attribution, http, report, scheduler::Launch, sqlite::*},
    application::{Report, collect_chunk},
    config::*,
    ports::{Provider, Scheduler},
};
use serde_json::{Value as V, json};
use std::{fs, path::PathBuf};

#[derive(Parser)]
#[command(version, about = "Local AI coding usage collector")]
struct Cli {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, global = true)]
    verbose: bool,
    #[arg(long, global = true)]
    quiet: bool,
    #[command(subcommand)]
    command: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    Init,
    Install {
        #[arg(long)]
        interval: Option<u32>,
    },
    Uninstall {
        #[arg(long)]
        purge: bool,
    },
    Collect {
        #[arg(long)]
        dry_run: bool,
    },
    Run,
    Backfill {
        #[arg(long)]
        from: Option<NaiveDate>,
        #[arg(long)]
        source: Vec<String>,
    },
    Status,
    Doctor,
    Sources,
    Accounts,
    Projects,
    Stats {
        #[arg(long, group = "period")]
        today: bool,
        #[arg(long, group = "period")]
        days: Option<u64>,
        #[arg(long, group = "period")]
        all_time: bool,
        #[arg(long, value_delimiter = ',')]
        group_by: Vec<String>,
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        app: Option<String>,
    },
    Sync {
        #[arg(long)]
        status: bool,
        #[arg(long)]
        retry: bool,
    },
    Export {
        #[arg(long)]
        format: String,
    },
    Reattribute,
    RecalculateCosts,
    Rebuild,
}
fn execute(cli: &Cli) -> Result<V> {
    let path = std::path::absolute(
        cli.config
            .clone()
            .unwrap_or(default_dir()?.join("config.toml")),
    )?;
    let dir = path.parent().context("missing directory")?;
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
    let mut db = open(dir, &c.device)?;
    tracing::debug!("opened local storage");
    let mut p = c.providers.codex.clone();
    use Cmd::*;
    match &cli.command {
        Uninstall { .. } => unreachable!(),
        Install { interval } => {
            let seconds = interval.unwrap_or(c.collector.interval_seconds);
            ensure!(seconds > 0, "invalid interval");
            if interval.is_some() {
                let mut v: toml::Value = parse(&path)?;
                v["collector"]["interval_seconds"] = toml::Value::Integer(seconds.into());
                let tmp = dir.join("config.toml.new");
                fs::write(&tmp, toml::to_string_pretty(&v)?)?;
                fs::rename(tmp, &path)?
            }
            drop(db);
            drop(lock);
            Launch.install(&path, seconds)?;
            Ok(json!({"installed":true,"interval":seconds}))
        }
        Init | Sources | Doctor => {
            let files = p.discover()?;
            let sources=std::iter::once(&p.home).chain(&p.additional_homes).enumerate().map(|(index,home)|{
                let base=expand(home);
                json!({"index":index,"available":base.join("sessions").is_dir()||base.join("archived_sessions").is_dir(),"files":files.iter().filter(|s|s.path.starts_with(&base)).count()})
            }).collect::<Vec<_>>();
            let check: String = db.query_row("pragma quick_check", [], |r| r.get(0))?;
            ensure!(check == "ok", "database integrity failure");
            Ok(
                json!({"homes":sources,"files":files.len(),"archived":files.iter().filter(|x|x.archived).count(),"sources":1+p.additional_homes.len(),"attribution_available":expand(&p.attribution_file).is_file(),"kraiven_available":expand(&c.integrations.kraiven.data_dir).join("workspace.json").is_file(),"sqlite":check,"installed":Launch.installed()}),
            )
        }
        Status | Sync { status: true, .. } => {
            let mut v = report::status(&db)?;
            v["installed"] = json!(Launch.installed());
            v["scheduler"] = json!(if cfg!(target_os = "macos") {
                "launchd"
            } else {
                "manual"
            });
            v["interval_seconds"] = json!(c.collector.interval_seconds);
            v["sync_enabled"] = json!(c.sync.enabled);
            v["sources"] = json!(1 + p.additional_homes.len());
            Ok(v)
        }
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
                    ensure!(expand(home).is_dir(), "missing backfill home")
                }
            }
            let rebuild = matches!(cli.command, Rebuild);
            let derived = matches!(cli.command, Reattribute | RecalculateCosts);
            let dry = matches!(cli.command, Collect { dry_run: true });
            let mut result = Report::default();
            let mut tx = db.transaction()?;
            if !derived {
                let sources = p.discover()?;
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
                tx.execute("DELETE FROM dirty", [])?;
                v["attributions"] = json!(attribution::derive(
                    &tx,
                    &c,
                    &parse(&dir.join("pricing.toml"))?,
                    derived || rebuild
                )?);
            }
            if matches!(cli.command, Collect { dry_run: true }) {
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
            if matches!(cli.command, Run) && c.sync.enabled {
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
                } else if let Some(map) = v.as_object() {
                    for (k, x) in map {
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
