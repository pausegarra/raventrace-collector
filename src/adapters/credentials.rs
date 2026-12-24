//! Installation credentials. Token material never belongs in the TOML or the outbox.
use crate::config::{Sync, edit_config};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Url, blocking};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::Read, path::Path, time::Duration};
use uuid::Uuid;

pub trait Credentials {
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn put(&self, account: &str, token: &str) -> Result<()>;
    fn delete(&self, account: &str) -> Result<()>;
}

pub struct Keychain;

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    const SERVICE: &str = "dev.raventrace.collector";
    const ITEM_NOT_FOUND: i32 = -25300;
    impl Credentials for Keychain {
        fn get(&self, account: &str) -> Result<Option<String>> {
            match get_generic_password(SERVICE, account) {
                Ok(bytes) => Ok(Some(
                    String::from_utf8(bytes)
                        .map_err(|_| anyhow::anyhow!("invalid Keychain entry"))?,
                )),
                Err(e) if e.code() == ITEM_NOT_FOUND => Ok(None),
                Err(_) => bail!("cannot read the RavenTrace Keychain entry"),
            }
        }
        fn put(&self, account: &str, token: &str) -> Result<()> {
            set_generic_password(SERVICE, account, token.as_bytes())
                .context("cannot save device token to Keychain")
        }
        fn delete(&self, account: &str) -> Result<()> {
            match delete_generic_password(SERVICE, account) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == ITEM_NOT_FOUND => Ok(()),
                Err(_) => bail!("cannot delete the device token from Keychain"),
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use keyring::{Entry, Error};

    fn entry(account: &str) -> Result<Entry> {
        Entry::new("dev.raventrace.collector", account)
            .context("cannot open Windows Credential Manager")
    }

    impl Credentials for Keychain {
        fn get(&self, account: &str) -> Result<Option<String>> {
            match entry(account)?.get_password() {
                Ok(token) => Ok(Some(token)),
                Err(Error::NoEntry) => Ok(None),
                Err(_) => bail!("cannot read the RavenTrace credential"),
            }
        }
        fn put(&self, account: &str, token: &str) -> Result<()> {
            entry(account)?
                .set_password(token)
                .context("cannot save the RavenTrace credential")
        }
        fn delete(&self, account: &str) -> Result<()> {
            match entry(account)?.delete_credential() {
                Ok(()) | Err(Error::NoEntry) => Ok(()),
                Err(_) => bail!("cannot remove the RavenTrace credential"),
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
impl Credentials for Keychain {
    fn get(&self, _: &str) -> Result<Option<String>> {
        bail!("Keychain requires macOS")
    }
    fn put(&self, _: &str, _: &str) -> Result<()> {
        bail!("Keychain requires macOS")
    }
    fn delete(&self, _: &str) -> Result<()> {
        bail!("Keychain requires macOS")
    }
}

pub fn endpoint(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("invalid API endpoint")?;
    ensure!(
        url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/"
            && (url.scheme() == "https"
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))),
        "use an HTTPS origin without credentials or path, or HTTP on localhost"
    );
    Ok(url)
}

pub(super) fn configured_endpoint(c: &Sync) -> Result<Url> {
    if matches!(c.authentication.as_str(), "none" | "keychain") {
        // Older clients always resolved the batch route from the root of the URL.
        let root = Url::parse(&c.endpoint)?.join("/")?;
        return endpoint(root.as_str());
    }
    endpoint(&c.endpoint)
}

pub(super) fn client(url: &Url, timeout: u64) -> Result<blocking::Client> {
    let mut builder = blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(timeout));
    if url.scheme() == "http" {
        // Keep cleartext development credentials on loopback even with a system proxy.
        builder = builder.no_proxy().resolve(
            "localhost",
            ([127, 0, 0, 1], url.port_or_known_default().unwrap()).into(),
        );
    }
    Ok(builder.build()?)
}

fn account(url: &Url, device: &str) -> String {
    format!("{}#{device}", url.origin().ascii_serialization())
}

pub(super) fn load(
    store: &impl Credentials,
    c: &Sync,
    url: &Url,
    device: &str,
) -> Result<Option<String>> {
    let key = match c.authentication.as_str() {
        "none" => return Ok(None),
        "device" => account(url, device),
        "keychain" => {
            ensure!(
                url.scheme() == "https",
                "legacy Keychain credentials require HTTPS"
            );
            url.host_str()
                .context("missing endpoint hostname")?
                .to_owned()
        }
        _ => bail!("invalid authentication"),
    };
    Ok(Some(store.get(&key)?.context(
        "missing device token; run raventrace-collector login",
    )?))
}

#[derive(Deserialize)]
struct Identity {
    device_id: Uuid,
}

fn verify(url: &Url, token: &str, device: &str, timeout: u64) -> Result<()> {
    let response = client(url, timeout)?
        .get(url.join("/api/v1/collector/whoami")?)
        .bearer_auth(token)
        .send()
        .map_err(|_| anyhow::anyhow!("cannot reach RavenTrace API"))?;
    match response.status().as_u16() {
        200 => {}
        401 | 403 => bail!("invalid or revoked device token"),
        404 => bail!("device verification unavailable; check the endpoint and API version"),
        status => bail!("device verification failed (HTTP {status})"),
    }
    let identity: Identity =
        serde_json::from_reader(response.take(4096)).context("invalid device identity response")?;
    ensure!(
        identity.device_id == Uuid::parse_str(device)?,
        "token belongs to another device; register the device_id from status --json"
    );
    Ok(())
}

fn save_settings(path: &Path, login: Option<&str>) -> Result<()> {
    edit_config(path, |doc| {
        let mut set = |key: &str, value: toml_edit::Value| -> Result<()> {
            let field = doc["sync"][key]
                .as_value_mut()
                .context("missing sync setting")?;
            let decor = field.decor().clone();
            *field = value;
            *field.decor_mut() = decor;
            Ok(())
        };
        if let Some(origin) = login {
            set("endpoint", origin.into())?;
            set("authentication", "device".into())?;
        }
        set("enabled", login.is_some().into())
    })
}

pub fn login(
    store: &impl Credentials,
    path: &Path,
    c: &Sync,
    device: &str,
    url: &Url,
    token: &str,
) -> Result<Value> {
    ensure!(
        token
            .strip_prefix("rvt_live_")
            .is_some_and(|s| s.len() == 43
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')),
        "expected a RavenTrace device token"
    );
    if c.enabled && !c.endpoint.is_empty() {
        ensure!(
            configured_endpoint(c)?.origin() == url.origin(),
            "logout before changing the sync destination"
        );
    }
    verify(url, token, device, c.timeout_seconds)?;
    let key = account(url, device);
    let origin = url.origin().ascii_serialization();
    let previous = store.get(&key)?;
    store.put(&key, token)?;
    if let Err(error) = save_settings(path, Some(&origin)) {
        match previous {
            Some(old) => store.put(&key, &old),
            None => store.delete(&key),
        }
        .context(
            "configuration update failed and credential rollback failed; check the device token",
        )?;
        return Err(error);
    }
    Ok(json!({"authenticated":true,"device_id":device,"endpoint":origin,"sync_enabled":true}))
}

pub fn whoami(store: &impl Credentials, c: &Sync, device: &str) -> Result<Value> {
    if !c.enabled || c.authentication == "none" {
        return Ok(json!({"device_id":device,"authenticated":false,"sync_enabled":c.enabled}));
    }
    let url = configured_endpoint(c)?;
    let token = load(store, c, &url, device)?.context("missing token")?;
    verify(&url, &token, device, c.timeout_seconds)?;
    Ok(
        json!({"authenticated":true,"device_id":device,"endpoint":url.origin().ascii_serialization(),"sync_enabled":true}),
    )
}

pub fn logout(store: &impl Credentials, path: &Path, c: &Sync, device: &str) -> Result<Value> {
    // Disable uploads first. If Keychain is locked, logout can be retried offline.
    if c.enabled {
        save_settings(path, None)?;
    }
    if c.authentication == "device" {
        store.delete(&account(&configured_endpoint(c)?, device))?;
    }
    Ok(json!({"authenticated":false,"device_id":device,"sync_enabled":false}))
}

#[cfg(test)]
mod tests;
