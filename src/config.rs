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
    #[serde(default)]
    pub exec_logs: Vec<AppDirectory>,
    #[serde(default)]
    pub app_homes: Vec<AppDirectory>,
}
impl Codex {
    pub fn homes(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.home)
            .chain(&self.additional_homes)
            .chain(self.app_homes.iter().map(|h| &h.directory))
    }
}
#[derive(Deserialize, Clone)]
pub struct AppDirectory {
    pub application: String,
    pub directory: String,
}
#[derive(Deserialize)]
pub struct Integrations {
    pub kraiven: Kraiven,
    #[serde(default)]
    pub ai_factory: AiFactory,
}
#[derive(Deserialize)]
#[serde(default)]
pub struct AiFactory {
    pub enabled: bool,
    pub data_dir: String,
}
impl Default for AiFactory {
    fn default() -> Self {
        Self {
            enabled: true,
            data_dir: "~/Library/Application Support/dev.aifactory.desktop".into(),
        }
    }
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
    pub application_aliases: Map,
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
impl Aliases {
    pub fn application<'a>(&'a self, raw: &'a str) -> &'a str {
        self.application_aliases
            .get(raw)
            .map(String::as_str)
            .unwrap_or_else(|| crate::domain::app(raw))
    }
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
    ensure!(seconds > 0, "interval must be positive");
    edit_config(path, |doc| {
        let value = doc["collector"]["interval_seconds"]
            .as_value_mut()
            .context("missing interval")?;
        let decor = value.decor().clone();
        *value = toml_edit::Value::from(i64::from(seconds));
        *value.decor_mut() = decor;
        Ok(())
    })
}

pub fn edit_config(
    path: &Path,
    edit: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<()>,
) -> Result<()> {
    use std::io::Write;
    let path = path.canonicalize()?;
    let old = fs::read_to_string(&path)?;
    let mut doc = old
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| anyhow::anyhow!("invalid config TOML"))?;
    edit(&mut doc)?;
    let updated = doc.to_string();
    if updated == old {
        return Ok(());
    }
    toml::from_str::<Config>(&updated).map_err(|_| anyhow::anyhow!("invalid updated config"))?;
    let tmp = path.with_extension(uuid::Uuid::new_v4().to_string());
    let mut f = fs::File::create_new(&tmp)?;
    f.write_all(updated.as_bytes())?;
    f.sync_all()?;
    ensure!(
        fs::read_to_string(&path)? == old,
        "configuration changed, retry"
    );
    fs::rename(tmp, path)?;
    Ok(())
}
