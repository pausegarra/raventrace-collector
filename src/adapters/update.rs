//! Only an explicit update command contacts GitHub. It never uses collector credentials.
use anyhow::{Context, Result, bail, ensure};
use reqwest::{StatusCode, blocking::Client, redirect::Policy};
use semver::Version;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::Path,
    time::Duration,
};

const REPO: &str = "pausegarra/raventrace-collector";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
const MAX_BYTES: u64 = 128 << 20;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

fn platform() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("macos-arm64"),
        ("windows", "x86_64") => Ok("windows-x64.exe"),
        _ => bail!("updates support Apple Silicon and Windows x64"),
    }
}

impl Release {
    fn version(&self) -> Result<Version> {
        let v = Version::parse(self.tag_name.strip_prefix('v').unwrap_or(&self.tag_name))?;
        ensure!(
            !self.draft && !self.prerelease && v.pre.is_empty() && v.build.is_empty(),
            "expected a stable release"
        );
        Ok(v)
    }

    fn asset(&self, platform: &str) -> Result<&Asset> {
        let name = format!("raventrace-collector-{platform}");
        let asset = self
            .assets
            .iter()
            .find(|a| a.name == name)
            .context("release is missing the collector for this platform")?;
        ensure!(
            (1..=MAX_BYTES).contains(&asset.size),
            "invalid release asset size"
        );
        ensure!(
            asset
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
                .is_some_and(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit())),
            "missing or invalid GitHub SHA-256 digest"
        );
        Ok(asset)
    }
}

fn stage(asset: &Asset, source: impl Read, dir: &Path) -> Result<tempfile::TempPath> {
    let mut file = tempfile::Builder::new()
        .prefix(".raventrace-")
        .suffix(std::env::consts::EXE_SUFFIX)
        .tempfile_in(dir)?;
    let mut hash = Sha256::new();
    let mut input = source.take(asset.size + 1);
    let mut buffer = [0; 65536];
    let mut count = 0;
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        file.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
        count += n as u64;
    }
    ensure!(count == asset.size, "incomplete or oversized release asset");
    let digest = format!("sha256:{:x}", hash.finalize());
    ensure!(
        asset.digest.as_ref() == Some(&digest),
        "release SHA-256 mismatch"
    );
    file.as_file().sync_all()?;
    Ok(file.into_temp_path())
}

fn install(asset: &Asset, source: impl Read, version: &Version) -> Result<()> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let dir = exe.parent().context("missing installation directory")?;
    // Serialize replacement against concurrent updaters of this executable.
    #[cfg(unix)]
    let current = std::fs::File::open(&exe)?;
    // A Windows byte-range lock on the executable would also prevent copying it.
    #[cfg(windows)]
    let current = std::fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join(".raventrace-update.lock"))?;
    current
        .try_lock()
        .context("another update is in progress")?;
    let staged = stage(asset, source, dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(target_os = "macos")]
    ensure!(
        std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&staged)
            .status()?
            .success(),
        "invalid macOS code signature"
    );
    let probe = std::process::Command::new(&staged)
        .arg("--version")
        .output()?;
    ensure!(
        probe.status.success()
            && String::from_utf8_lossy(&probe.stdout).trim()
                == format!("raventrace-collector {version}"),
        "downloaded collector failed the version check"
    );
    // Windows moves the running executable away before copying the new one.
    #[cfg(windows)]
    let backup = {
        let path = tempfile::NamedTempFile::new_in(dir)?.into_temp_path();
        std::fs::copy(&exe, &path)?;
        path
    };
    if let Err(error) = self_replace::self_replace(&staged) {
        #[cfg(windows)]
        if !exe.try_exists()? {
            let path = backup.keep()?;
            std::fs::rename(&path, &exe).with_context(|| {
                format!("restore the previous executable from {}", path.display())
            })?;
        }
        return Err(error).context("could not replace the collector");
    }
    Ok(())
}

pub fn run(check: bool) -> Result<Value> {
    let platform = platform()?;
    let client = Client::builder()
        .user_agent(concat!("raventrace-collector/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() < 5
                && matches!(
                    attempt.url().host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .timeout(Duration::from_secs(120))
        .build()?;
    let response = client
        .get(format!(
            "https://api.github.com/repos/{REPO}/releases/latest"
        ))
        .header("Accept", "application/vnd.github+json")
        .send()?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(
            json!({"current": CURRENT, "updated":false, "message":"No public stable release available"}),
        );
    }
    ensure!(
        response.status() == StatusCode::OK,
        "GitHub release lookup failed (HTTP {})",
        response.status()
    );
    let release: Release = serde_json::from_reader(response.take(1 << 20))?;
    let version = release.version()?;
    let available = version > Version::parse(CURRENT)?;
    if available {
        let asset = release.asset(platform)?;
        if !check {
            let url = format!(
                "https://github.com/{REPO}/releases/download/{}/{}",
                release.tag_name, asset.name
            );
            let response = client
                .get(url)
                .send()
                .map_err(|_| anyhow::anyhow!("could not download release asset"))?;
            ensure!(
                response.status() == StatusCode::OK,
                "release download failed (HTTP {})",
                response.status()
            );
            install(asset, response, &version)?;
        }
    }
    Ok(
        json!({"current":if available && !check {version.to_string()} else {CURRENT.into()},
        "latest":version.to_string(), "updated":available && !check,"update_available":available && check}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn release() -> Release {
        serde_json::from_value(
            json!({"tag_name":"v1.10.0","draft":false,"prerelease":false,
          "assets":[{"name":"raventrace-collector-windows-x64.exe","size":4,
          "digest":format!("sha256:{}",crate::domain::hash("test"))}]}),
        )
        .unwrap()
    }

    #[test]
    fn only_stable_versions_and_matching_assets() {
        let mut r = release();
        assert!(r.version().unwrap() > Version::parse("1.9.9").unwrap());
        assert!(r.asset("macos-arm64").is_err());
        assert!(r.asset("windows-x64.exe").is_ok());
        r.assets[0].digest = None;
        assert!(r.asset("windows-x64.exe").is_err());
        for tag in ["2.0.0-rc.1", "1.0.0+build", "../1.0.0"] {
            r.tag_name = tag.into();
            assert!(r.version().is_err());
        }
        r.tag_name = "2.0.0".into();
        r.draft = true;
        assert!(r.version().is_err());
        r.draft = false;
        r.prerelease = true;
        assert!(r.version().is_err());
    }

    #[test]
    fn reject_corruption_and_truncation_before_replacing_anything() {
        let dir = tempfile::tempdir().unwrap();
        let r = release();
        let asset = r.asset("windows-x64.exe").unwrap();
        for bytes in ["tes", "test!", "fail"] {
            assert!(stage(asset, bytes.as_bytes(), dir.path()).is_err());
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        let path = stage(asset, &b"test"[..], dir.path()).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"test");
    }
}
