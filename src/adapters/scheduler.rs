use crate::{config::default_dir, ports::Scheduler};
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
fn stop() -> Result<()> {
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
impl Scheduler for Launch {
    fn installed(&self) -> bool {
        cfg!(target_os = "macos") && loaded().unwrap_or(false)
    }
    fn install(&self, config: &Path, seconds: u32) -> Result<()> {
        ensure!(
            cfg!(target_os = "macos") && seconds > 0,
            "launchd requires macOS and positive interval"
        );
        let path = plist()?;
        let bin = binary()?;
        let log = crate::config::expand("~/Library/Logs/RavenTrace/collector.log");
        for p in [&path, &bin, &log] {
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
        let tmp = bin.with_extension("new");
        fs::copy(std::env::current_exe()?, &tmp)?;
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
        stop()?;
        fs::rename(tmp, bin)?;
        fs::rename(new, &path)?;
        ensure!(
            Command::new("/bin/launchctl")
                .arg("bootstrap")
                .arg(domain()?)
                .arg(path)
                .status()?
                .success(),
            "launchctl bootstrap failed"
        );
        Ok(())
    }
    fn uninstall(&self) -> Result<()> {
        ensure!(cfg!(target_os = "macos"), "requires macOS");
        stop()?;
        for p in [plist()?, binary()?] {
            if p.try_exists()? {
                fs::remove_file(p)?
            }
        }
        Ok(())
    }
}
