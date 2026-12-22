use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};
pub type Map = HashMap<String, String>;
#[derive(Deserialize)]
pub struct Config {
    pub collector: Collector,
    pub device: Device,
    pub providers: Providers,
    pub integrations: Integrations,
    pub attribution: Aliases,
    pub pricing: Pricing,
    pub sync: Sync,
}
#[derive(Deserialize)]
pub struct Collector {
    pub interval_seconds: u32,
    pub log_level: String,
}
#[derive(Deserialize)]
pub struct Device {
    pub name: String,
    pub include_hostname: bool,
}
#[derive(Deserialize)]
pub struct Providers {
    pub codex: Codex,
}
#[derive(Deserialize, Clone)]
pub struct Codex {
    pub enabled: bool,
    pub home: String,
    pub additional_homes: Vec<String>,
    pub include_archived: bool,
    pub attribution_file: String,
}
#[derive(Deserialize)]
pub struct Integrations {
    pub kraiven: Kraiven,
}
#[derive(Deserialize)]
pub struct Kraiven {
    pub enabled: bool,
    pub data_dir: String,
}
#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Aliases {
    pub plan_aliases: Map,
    pub account_aliases: Map,
    pub projects: Map,
}
#[derive(Deserialize)]
pub struct Pricing {
    pub enabled: bool,
    pub currency: String,
}
#[derive(Deserialize)]
pub struct Sync {
    pub enabled: bool,
    pub endpoint: String,
    pub batch_size: usize,
    pub timeout_seconds: u64,
    pub authentication: String,
}
pub fn expand(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/") {
        dirs::home_dir().expect("home").join(rest)
    } else {
        s.into()
    }
}
pub fn default_dir() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("missing user directory")?
        .join("RavenTrace"))
}
pub fn parse<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T> {
    toml::from_str(&fs::read_to_string(p)?)
        .map_err(|_| anyhow::anyhow!("invalid TOML configuration or catalog"))
}
pub fn init(path: &Path) -> Result<Config> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    for (p, s) in [
        (path.to_owned(), include_str!("../config.toml")),
        (dir.join("pricing.toml"), include_str!("../pricing.toml")),
    ] {
        if !p.exists() {
            use std::io::Write;
            fs::File::create_new(p)?.write_all(s.as_bytes())?
        }
    }
    let c: Config = parse(path)?;
    ensure!(
        c.collector.interval_seconds > 0
            && (1..=5000).contains(&c.sync.batch_size)
            && c.sync.timeout_seconds > 0,
        "invalid interval or sync settings"
    );
    Ok(c)
}

/// Replace just the interval, keeping user comments, aliases and credentials out of diagnostics.
pub fn set_interval(path: &Path, seconds: u32) -> Result<()> {
    use std::io::Write;
    ensure!(seconds > 0, "interval must be positive");
    let path = path.canonicalize()?;
    let old = fs::read_to_string(&path)?;
    let mut doc = old
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| anyhow::anyhow!("invalid config TOML"))?;
    let value = doc["collector"]["interval_seconds"]
        .as_value_mut()
        .context("missing interval")?;
    let decor = value.decor().clone();
    *value = toml_edit::Value::from(i64::from(seconds));
    *value.decor_mut() = decor;
    let tmp = path.with_extension(uuid::Uuid::new_v4().to_string());
    let mut f = fs::File::create_new(&tmp)?;
    f.write_all(doc.to_string().as_bytes())?;
    f.sync_all()?;
    ensure!(
        fs::read_to_string(&path)? == old,
        "configuration changed, retry"
    );
    fs::rename(tmp, path)?;
    Ok(())
}
