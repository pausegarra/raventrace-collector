use crate::{
    adapters::report::{PUBLIC, row, sanitize},
    config::Sync,
    ports::Client,
};
use anyhow::{Context, Result, ensure};
use reqwest::blocking;
use rusqlite::{Connection, params};
use serde_json::{Value as V, json};
use std::{cell::Cell, io::Write, time::Duration};
use uuid::Uuid;
pub struct Http {
    url: reqwest::Url,
    client: blocking::Client,
    auth: Option<String>,
    retry: Cell<u64>,
}
#[cfg(target_os = "macos")]
fn secret(host: &str) -> Result<String> {
    String::from_utf8(
        security_framework::passwords::get_generic_password("dev.raventrace.collector", host)
            .map_err(|_| anyhow::anyhow!("missing Keychain password"))?,
    )
    .map_err(|_| anyhow::anyhow!("invalid Keychain entry"))
}
#[cfg(not(target_os = "macos"))]
fn secret(_: &str) -> Result<String> {
    anyhow::bail!("Keychain requires macOS")
}
impl Http {
    pub fn new(c: &Sync) -> Result<Self> {
        let url = reqwest::Url::parse(&c.endpoint)?.join("/api/v1/collector/events/batch")?;
        ensure!(
            (url.scheme() == "https"
                || url.scheme() == "http"
                    && url.host_str() == Some("127.0.0.1")
                    && c.authentication == "none")
                && url.username().is_empty()
                && url.password().is_none(),
            "require HTTPS without credentials"
        );
        let auth = match c.authentication.as_str() {
            "keychain" => Some(secret(url.host_str().context("missing host")?)?),
            "none" => None,
            _ => anyhow::bail!("invalid authentication"),
        };
        Ok(Self {
            url,
            client: blocking::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(c.timeout_seconds))
                .build()?,
            auth,
            retry: Cell::new(0),
        })
    }
}
impl Client for Http {
    fn post(&self, batch: &V) -> Result<Vec<String>> {
        let mut req = self
            .client
            .post(self.url.clone())
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", batch["batch_id"].as_str().unwrap());
        if let Some(a) = &self.auth {
            req = req.bearer_auth(a)
        }
        let mut buf = serde_json::to_vec(batch)?;
        if buf.len() > 16384 {
            let mut enc = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
            enc.write_all(&buf)?;
            buf = enc.finish()?;
            req = req.header("Content-Encoding", "gzip")
        }
        let response = req
            .body(buf)
            .send()
            .map_err(|_| anyhow::anyhow!("network unavailable"))?;
        self.retry.set(
            response
                .headers()
                .get("retry-after")
                .and_then(|v| {
                    let s = v.to_str().ok()?;
                    s.parse().ok().or_else(|| {
                        chrono::DateTime::parse_from_rfc2822(s)
                            .ok()
                            .map(|d| (d.timestamp() - chrono::Utc::now().timestamp()).max(0) as u64)
                    })
                })
                .unwrap_or(0),
        );
        ensure!(
            response.status().is_success(),
            "HTTP {}",
            response.status().as_u16()
        );
        let ack: V = serde_json::from_reader(std::io::Read::take(response, 2097152))?;
        if ack["accepted_all"] == true {
            return Ok(batch["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["event_id"].as_str().unwrap().into())
                .collect());
        }
        Ok(serde_json::from_value(ack["accepted"].clone())?)
    }
}
pub fn send(db: &mut Connection, c: &Sync, retry: bool) -> Result<usize> {
    ensure!(c.enabled, "sync disabled");
    let client = Http::new(c)?;
    let mut total = 0;
    if retry {
        db.execute("update sync_outbox set next_attempt=0 where pending=1", [])?;
    }
    let device: String = db.query_row("select id from devices", [], |r| r.get(0))?;
    loop {
        let pending = db
            .prepare(
                "SELECT o.event_id,e.event_key,o.revision,e.active,o.attempts
            FROM sync_outbox o JOIN usage_events e ON e.id=o.event_id
            WHERE pending=1 AND next_attempt<=unixepoch() ORDER BY o.event_id LIMIT ?",
            )?
            .query_map([c.batch_size as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, u32>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if pending.is_empty() {
            return Ok(total);
        }
        let mut events = vec![];
        for (id, key, revision, active, _) in &pending {
            let mut event = if *active {
                sanitize(
                    db.prepare_cached(&format!("SELECT {PUBLIC} FROM effective WHERE id=?"))?
                        .query_row([id], row)?,
                )
            } else {
                json!({"event_id":key,"deleted":true})
            };
            event["revision"] = json!(revision);
            events.push(event)
        }
        let batch = json!({"schema_version":1,"collector_version":env!("CARGO_PKG_VERSION"),"device_id":device,"batch_id":crate::domain::hash(json!([device,events]).to_string()),"events":events});
        client.retry.set(0);
        let result = client.post(&batch);
        let tx = db.transaction()?;
        let mut failed = false;
        for (id, key, revision, _, tries) in pending {
            if result.as_ref().is_ok_and(|a| a.contains(&key)) {
                tx.execute(
                    "UPDATE sync_outbox SET pending=0,last_sync=CURRENT_TIMESTAMP,attempts=0
            WHERE event_id=? AND revision=?",
                    params![id, revision],
                )?;
                total += 1
            } else {
                failed = true;
                let delay =
                    (10u64 << tries.min(9)).min(3600) + (Uuid::new_v4().as_u128() % 15) as u64;
                tx.execute("UPDATE sync_outbox SET attempts=attempts+1,next_attempt=unixepoch()+? WHERE event_id=?",params![delay.max(client.retry.get()).min(i64::MAX as u64) as i64,id])?;
            }
        }
        if failed && client.retry.get() > 0 {
            tx.execute("UPDATE sync_outbox SET next_attempt=max(next_attempt,unixepoch()+?) WHERE pending=1",[client.retry.get().min(i32::MAX as u64) as i64])?;
        }
        tx.commit()?;
        result?;
        ensure!(!failed, "partial acknowledgement");
    }
}
