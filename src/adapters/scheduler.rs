use super::terminal::Terminal;
use crate::{
    config::{Config, default_dir, parse, set_interval},
    ports::{ScheduleState, Scheduler},
};
use anyhow::{Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
pub struct Launch;
const LABEL: &str = "dev.raventrace.collector";
fn plist() -> Result<PathBuf> {
    Ok(crate::config::expand(&format!(
        "~/Library/LaunchAgents/{LABEL}.plist"
    )))
}
fn binary() -> Result<PathBuf> {
    Ok(default_dir()?.join("bin/raventrace-collector"))
}
fn domain() -> Result<String> {
    let o = Command::new("/usr/bin/id").arg("-u").output()?;
    ensure!(o.status.success(), "uid");
    Ok(format!("gui/{}", std::str::from_utf8(&o.stdout)?.trim()))
}
fn loaded() -> Result<bool> {
    Ok(Command::new("/bin/launchctl")
        .args(["print", &format!("{}/{LABEL}", domain()?)])
        .output()?
        .status
        .success())
}
fn unload() -> Result<()> {
    if loaded()? {
        ensure!(
            Command::new("/bin/launchctl")
                .args(["bootout", &format!("{}/{LABEL}", domain()?)])
                .status()?
                .success(),
            "launchctl bootout failed"
        )
    }
    Ok(())
}
fn xml(p: &Path) -> String {
    p.to_string_lossy()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn set_enabled(enabled: bool) -> Result<()> {
    let action = if enabled { "enable" } else { "disable" };
    ensure!(
        Command::new("/bin/launchctl")
            .args([action, &format!("{}/{LABEL}", domain()?)])
            .status()?
            .success(),
        "launchctl {action} failed"
    );
    Ok(())
}

fn bootstrap() -> Result<()> {
    set_enabled(true)?;
    ensure!(
        Command::new("/bin/launchctl")
            .arg("bootstrap")
            .arg(domain()?)
            .arg(plist()?)
            .status()?
            .success(),
        "launchctl bootstrap failed"
    );
    Ok(())
}

fn write_agent(config: &Path, seconds: u32) -> Result<()> {
    let path = plist()?;
    let bin = binary()?;
    let log = crate::config::expand("~/Library/Logs/RavenTrace/collector.log");
    for p in [&path, &log] {
        fs::create_dir_all(p.parent().unwrap())?
    }
    let data = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array><string>{}</string><string>--config</string><string>{}</string><string>run</string></array>
<key>RunAtLoad</key><true/><key>StartInterval</key><integer>{seconds}</integer>
<key>ProcessType</key><string>Background</string>
<key>StandardErrorPath</key><string>{}</string>
</dict></plist>"#,
        xml(&bin),
        xml(config),
        xml(&log)
    );

    let new = path.with_extension("new");
    fs::write(&new, data)?;
    ensure!(
        Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&new)
            .output()?
            .status
            .success(),
        "invalid plist"
    );
    fs::rename(new, path)?;
    Ok(())
}

impl Launch {
    fn require_install(&self) -> Result<ScheduleState> {
        let state = self.state()?;
        ensure!(
            state != ScheduleState::NotInstalled,
            "LaunchAgent not installed. Open RavenTrace Installer on macOS first"
        );
        Ok(state)
    }
    fn config_path(&self) -> Result<PathBuf> {
        let output = Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments.2", "raw", "-o", "-"])
            .arg(plist()?)
            .output()?;
        ensure!(
            output.status.success(),
            "cannot read the installed configuration path"
        );
        let p = PathBuf::from(std::str::from_utf8(&output.stdout)?.trim_end_matches(['\n', '\r']));
        ensure!(p.is_absolute(), "invalid LaunchAgent configuration path");
        Ok(p)
    }
    pub fn check_config(&self, config: &Path) -> Result<()> {
        self.require_install()?;
        ensure!(
            config.canonicalize()? == self.config_path()?.canonicalize()?,
            "--config does not match the installed LaunchAgent"
        );
        Ok(())
    }
    fn reload(&self, interval: Option<u32>) -> Result<()> {
        let path = self.config_path()?;
        let config: Config = parse(&path)?;
        let seconds = interval.unwrap_or(config.collector.interval_seconds);
        ensure!(seconds > 0, "interval must be positive");
        if interval.is_some() {
            set_interval(&path, seconds)?;
        }
        write_agent(&path, seconds)?;
        unload()?;
        bootstrap()
    }
}

impl Scheduler for Launch {
    fn state(&self) -> Result<ScheduleState> {
        if !cfg!(target_os = "macos") || !plist()?.is_file() || !binary()?.is_file() {
            return Ok(ScheduleState::NotInstalled);
        }
        Ok(if loaded()? {
            ScheduleState::Running
        } else {
            ScheduleState::Stopped
        })
    }
    fn start(&self) -> Result<()> {
        if self.require_install()? == ScheduleState::Stopped {
            self.reload(None)?;
        }
        Ok(())
    }
    fn stop(&self) -> Result<()> {
        self.require_install()?;
        // Disable across logins, then unload the current job including any running instance.
        set_enabled(false)?;
        unload()
    }
    fn restart(&self, interval: Option<u32>) -> Result<()> {
        self.require_install()?;
        self.reload(interval)
    }
    fn install(&self, config: &Path, seconds: u32) -> Result<()> {
        ensure!(
            cfg!(target_os = "macos") && seconds > 0,
            "launchd requires macOS and positive interval"
        );
        let previous = self.state()?;
        let bin = binary()?;
        let terminal = Terminal::new(&bin)?;
        terminal.prepare()?;
        fs::create_dir_all(bin.parent().unwrap())?;
        let tmp = bin.with_extension("new");
        fs::copy(std::env::current_exe()?, &tmp)?;
        write_agent(config, seconds)?;
        unload()?;
        fs::rename(tmp, &bin)?;
        terminal.install()?;
        if previous == ScheduleState::Stopped {
            set_enabled(false)
        } else {
            bootstrap()
        }
    }
    fn uninstall(&self) -> Result<()> {
        ensure!(cfg!(target_os = "macos"), "requires macOS");
        unload()?;
        Terminal::new(&binary()?)?.uninstall()?;
        for p in [plist()?, binary()?] {
            if p.try_exists()? {
                fs::remove_file(p)?
            }
        }
        Ok(())
    }
}
