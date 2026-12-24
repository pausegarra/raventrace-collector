use super::credentials;
use crate::{
    adapters::report::{PUBLIC, row, sanitize},
    config::Sync,
    ports::Client,
};
use anyhow::{Result, ensure};
use reqwest::{StatusCode, blocking};
use rusqlite::{Connection, params};
use serde_json::{Value as V, json};
use std::{
    cell::Cell,
    io::Write,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

// Match the API's default per-device rate without adding latency to the first batch.
const BATCH_INTERVAL: Duration = Duration::from_millis(100);
const MAX_INLINE_WAIT_SECONDS: u64 = 5;

pub struct Http {
    url: reqwest::Url,
    client: blocking::Client,
    auth: Option<String>,
    retry: Cell<u64>,
    last_request: Cell<Option<Instant>>,
}
impl Http {
    fn new(c: &Sync, device: &str) -> Result<Self> {
        let origin = credentials::configured_endpoint(c)?;
        let auth = credentials::load(&credentials::Keychain, c, &origin, device)?;
        Ok(Self {
            url: origin.join("/api/v1/collector/events/batch")?,
            client: credentials::client(&origin, c.timeout_seconds)?,
            auth,
            retry: Cell::new(0),
            last_request: Cell::new(None),
        })
    }

    fn request(&self, request: blocking::RequestBuilder) -> Result<blocking::Response> {
        if let Some(last) = self.last_request.get() {
            thread::sleep(BATCH_INTERVAL.saturating_sub(last.elapsed()));
        }
        self.last_request.set(Some(Instant::now()));
        self.retry.set(0);
        let response = request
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
        Ok(response)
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
        let request = req.body(buf);
        // The serialized body is buffered, including for gzip. Replay exactly the same bytes and key.
        let mut response = self.request(
            request
                .try_clone()
                .ok_or_else(|| anyhow::anyhow!("cannot retry buffered batch"))?,
        )?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            let wait = self.retry.get().max(1);
            if wait <= MAX_INLINE_WAIT_SECONDS {
                drop(response);
                thread::sleep(Duration::from_secs(wait));
                response = self.request(request)?;
            }
        }
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            anyhow::bail!("HTTP 429: rate limited, unsent events remain queued for a later sync");
        }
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
    let device: String = db.query_row("select id from devices", [], |r| r.get(0))?;
    let client = Http::new(c, &device)?;
    let mut total = 0;
    if retry {
        db.execute("update sync_outbox set next_attempt=0 where pending=1", [])?;
    }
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
