//! The Windows installer owns the binary and PATH. Task Scheduler owns the user job.
use crate::{
    config::{Config, default_dir, parse, set_interval},
    ports::{ScheduleState, Scheduler},
};
use anyhow::{Context, Result, ensure};
use std::{path::Path, process::Command};

pub struct Launch;

fn task(action: &str, seconds: u32) -> Result<ScheduleState> {
    let dir = default_dir()?;
    if !dir.join("bin/raventrace-collector.exe").is_file() && action == "state" {
        return Ok(ScheduleState::NotInstalled);
    }
    let shell =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").context("missing SystemRoot")?)
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let output = Command::new(shell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("task.ps1"),
        ])
        .env("RAVENTRACE_ACTION", action)
        .env("RAVENTRACE_INTERVAL", seconds.to_string())
        .env(
            "RAVENTRACE_BINARY",
            dir.join("bin/raventrace-collector.exe"),
        )
        .output()?;
    ensure!(
        output.status.success(),
        "Windows Task Scheduler could not complete {action}"
    );
    match String::from_utf8_lossy(&output.stdout).trim() {
        "running" => Ok(ScheduleState::Running),
        "stopped" => Ok(ScheduleState::Stopped),
        "absent" => Ok(ScheduleState::NotInstalled),
        _ => anyhow::bail!("unexpected Task Scheduler response"),
    }
}

impl Launch {
    pub fn check_config(&self, config: &Path) -> Result<()> {
        ensure!(
            config.canonicalize()? == default_dir()?.join("config.toml").canonicalize()?,
            "the Windows task requires the default configuration"
        );
        Ok(())
    }
}

impl Scheduler for Launch {
    fn install(&self, config: &Path, seconds: u32) -> Result<()> {
        self.check_config(config)?;
        ensure!(
            seconds >= 60,
            "Windows requires an interval of at least 60 seconds"
        );
        task("install", seconds)?;
        Ok(())
    }
    fn uninstall(&self) -> Result<()> {
        task("remove", 0)?;
        Ok(())
    }
    fn state(&self) -> Result<ScheduleState> {
        task("state", 0)
    }
    fn start(&self) -> Result<()> {
        task("start", 0)?;
        Ok(())
    }
    fn stop(&self) -> Result<()> {
        task("stop", 0)?;
        Ok(())
    }
    fn restart(&self, interval: Option<u32>) -> Result<()> {
        let path = default_dir()?.join("config.toml");
        let config: Config = parse(&path)?;
        let seconds = interval.unwrap_or(config.collector.interval_seconds);
        ensure!(
            seconds >= 60,
            "Windows requires an interval of at least 60 seconds"
        );
        task("restart", seconds)?;
        if interval.is_some() {
            set_interval(&path, seconds)?;
        }
        Ok(())
    }
}
