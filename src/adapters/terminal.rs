//! Per-user command discovery. Never replace an unrelated executable.
use anyhow::{Context, Result, ensure};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

const LINE: &str = r#"case ":${PATH}:" in *":$HOME/.local/bin:"*) ;; *) export PATH="$HOME/.local/bin:$PATH" ;; esac # dev.raventrace.collector"#;
const FISH: &str = "fish_add_path --path $HOME/.local/bin # dev.raventrace.collector";

fn profile(home: &Path) -> PathBuf {
    let shell = std::env::var_os("SHELL").unwrap_or_default();
    match Path::new(&shell).file_name().and_then(|s| s.to_str()) {
        Some("bash") => [".bash_profile", ".bash_login", ".profile"]
            .iter()
            .map(|p| home.join(p))
            .find(|p| p.exists())
            .unwrap_or_else(|| home.join(".bash_profile")),
        Some("fish") => home.join(".config/fish/conf.d/raventrace-collector.fish"),
        _ => std::env::var_os("ZDOTDIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.to_owned())
            .join(".zshrc"),
    }
}

fn read(path: &Path) -> Result<Vec<u8>> {
    match fs::read(path) {
        Ok(v) => Ok(v),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}

fn add_path(file: &Path, line: &str) -> Result<()> {
    let old = read(file)?;
    if old.split(|&v| v == b'\n').any(|s| s == line.as_bytes()) {
        return Ok(());
    }
    fs::create_dir_all(file.parent().context("missing profile directory")?)?;
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    let prefix = if old.is_empty() || old.ends_with(b"\n") {
        ""
    } else {
        "\n"
    };
    out.write_all(format!("{prefix}{line}\n").as_bytes())?;
    Ok(())
}

fn remove_path(file: &Path, line: &str) -> Result<()> {
    let old = read(file)?;
    let marker = format!("{line}\n");
    let new = old
        .split_inclusive(|&v| v == b'\n')
        .filter(|s| *s != marker.as_bytes())
        .flatten()
        .copied()
        .collect::<Vec<_>>();
    if new != old {
        let dest = file.canonicalize()?;
        let temp = dest.with_file_name(format!(".raventrace-{}", uuid::Uuid::new_v4()));
        let mut out = fs::File::create_new(&temp)?;
        out.write_all(&new)?;
        out.set_permissions(fs::metadata(&dest)?.permissions())?;
        ensure!(
            fs::read(&dest)? == old,
            "shell profile changed during uninstall"
        );
        fs::rename(temp, dest)?;
    }
    Ok(())
}

pub struct Terminal {
    link: PathBuf,
    target: PathBuf,
    profile: PathBuf,
    marker: PathBuf,
}
impl Terminal {
    pub fn new(target: &Path) -> Result<Self> {
        let home = dirs::home_dir().context("missing home")?;
        Ok(Self {
            link: home.join(".local/bin/raventrace-collector"),
            target: target.to_owned(),
            profile: profile(&home),
            marker: target.with_file_name("terminal-profile"),
        })
    }
    pub fn prepare(&self) -> Result<()> {
        if self.link.symlink_metadata().is_ok() {
            ensure!(
                fs::read_link(&self.link).ok().as_ref() == Some(&self.target),
                "another executable already exists at ~/.local/bin/raventrace-collector"
            );
        }
        Ok(())
    }
    #[cfg(unix)]
    pub fn install(&self) -> Result<()> {
        self.prepare()?;
        let dir = self.link.parent().unwrap();
        fs::create_dir_all(dir)?;
        if !self.link.is_symlink() {
            std::os::unix::fs::symlink(&self.target, &self.link)?;
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        if !std::env::split_paths(&path).any(|p| p == dir) {
            let line = if self.profile.extension().is_some_and(|x| x == "fish") {
                FISH
            } else {
                LINE
            };
            let profile = self
                .profile
                .to_str()
                .context("invalid shell profile path")?;
            ensure!(!profile.contains('\n'), "invalid shell profile path");
            let mut profiles = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.marker)?;
            if !fs::read_to_string(&self.marker)?
                .lines()
                .any(|s| s == profile)
            {
                writeln!(profiles, "{profile}")?;
            }
            add_path(&self.profile, line).context("could not update shell profile")?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    pub fn install(&self) -> Result<()> {
        anyhow::bail!("requires macOS")
    }
    pub fn uninstall(&self) -> Result<()> {
        if self.marker.try_exists()? {
            for p in fs::read_to_string(&self.marker)?.lines() {
                let file = Path::new(p);
                remove_path(
                    file,
                    if file.extension().is_some_and(|e| e == "fish") {
                        FISH
                    } else {
                        LINE
                    },
                )?;
            }
            fs::remove_file(&self.marker)?;
        }
        if fs::read_link(&self.link).ok().as_ref() == Some(&self.target) {
            fs::remove_file(&self.link)?;
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn managed_entry_preserves_edits() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = tmp.path().join(".zshrc");
        fs::write(&profile, "# before\n")?;
        add_path(&profile, LINE)?;
        add_path(&profile, LINE)?;
        assert_eq!(fs::read_to_string(&profile)?.matches(LINE).count(), 1);
        writeln!(
            fs::OpenOptions::new().append(true).open(&profile)?,
            "# after"
        )?;
        remove_path(&profile, LINE)?;
        assert_eq!(fs::read_to_string(profile)?, "# before\n# after\n");
        Ok(())
    }
    #[test]
    fn never_clobber_another_command() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let t = Terminal {
            link: tmp.path().join("cli"),
            target: tmp.path().join("bin"),
            profile: tmp.path().join(".zshrc"),
            marker: tmp.path().join("marker"),
        };
        t.install()?;
        t.install()?;
        assert_eq!(fs::read_link(&t.link)?, t.target);
        fs::remove_file(&t.link)?;
        fs::write(&t.link, "unrelated")?;
        assert!(t.install().is_err());
        t.uninstall()?;
        assert_eq!(fs::read_to_string(t.link)?, "unrelated");
        Ok(())
    }
}
