use crate::{domain::hash, ports::*};
use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::json;
use std::{
    collections::HashSet,
    fs::{File, Metadata},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    time::UNIX_EPOCH,
};
#[derive(Default, Serialize)]
pub struct Report {
    pub files: usize,
    pub processed: u64,
    pub duplicates: u64,
    pub imported: u64,
    pub errors: u64,
    pub unknown: u64,
    pub inherited: u64,
    pub incomplete: u64,
    pub bytes: u64,
}
#[cfg(unix)]
fn identity(m: &Metadata, _: &Source) -> String {
    use std::os::unix::fs::MetadataExt;
    format!("{}:{}", m.dev(), m.ino())
}
#[cfg(not(unix))]
fn identity(_: &Metadata, s: &Source) -> String {
    s.path.to_string_lossy().to_string()
}
fn signature(f: &mut File, end: u64) -> Result<String> {
    let mut buf = vec![];
    for pos in [0, end / 2, end.saturating_sub(1024)] {
        f.seek(SeekFrom::Start(pos))?;
        f.take((end - pos).min(1024)).read_to_end(&mut buf)?;
    }
    Ok(hash(buf))
}
pub fn collect_chunk(
    sources: &[Source],
    seen: &mut HashSet<String>,
    r: &mut Report,
    p: &impl Provider,
    db: &impl Repository,
    from: Option<&str>,
    force: bool,
) -> Result<()> {
    r.files += sources.len();
    for s in sources {
        if s.path.extension().is_some_and(|x| x == "zst") {
            r.unknown += 1;
            continue;
        }
        let Ok(m) = s.path.metadata() else {
            r.errors += 1;
            continue;
        };
        let id = identity(&m, s);
        if !seen.insert(id.clone()) {
            r.duplicates += 1;
            continue;
        }
        let modified = m
            .modified()?
            .duration_since(UNIX_EPOCH)?
            .as_nanos()
            .to_string();
        let context_hash = s.exec.as_ref().map(|ctx| hash(json!(ctx).to_string()));
        let old = db
            .checkpoint(&id, &s.path, s.archived)?
            .filter(|c| c.state["context_hash"].as_str() == context_hash.as_deref());
        if !force
            && old.as_ref().is_some_and(|c| {
                c.size == m.len() && c.modified == modified && c.state["from"].as_str() == from
            })
        {
            continue;
        }
        let Ok(mut f) = File::open(&s.path) else {
            r.errors += 1;
            continue;
        };
        ensure!(identity(&f.metadata()?, s) == id, "file rotated, retry");
        let fallback = s
            .path
            .file_stem()
            .and_then(|v| v.to_str())
            .and_then(|v| v.get(28..64))
            .and_then(|v| uuid::Uuid::parse_str(v).ok());
        let mut c = match old {
            Some(c)
                if !force
                    && c.state["from"].as_str() == from
                    && m.len() > c.size
                    && signature(&mut f, c.offset)? == c.signature =>
            {
                c
            }
            _ => Checkpoint {
                size: 0,
                modified: String::new(),
                offset: 0,
                signature: String::new(),
                state: json!({"filename_id":fallback.map(|v|v.to_string()),"from":from}),
                errors: 0,
                last_valid: 0,
            },
        };
        if s.exec.is_some() {
            c.state["context_hash"] = json!(context_hash);
            c.state["mtime"] = json!(
                chrono::DateTime::<chrono::Utc>::from(m.modified()?)
                    .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
            );
        }
        c.size = m.len();
        c.modified = modified;
        f.seek(SeekFrom::Start(c.offset))?;
        let mut reader =
            BufReader::with_capacity(65536, Read::by_ref(&mut f).take(c.size - c.offset));
        let mut line = Vec::new();
        r.processed += 1;
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            if line.last() != Some(&b'\n') {
                r.incomplete += 1;
                break;
            }
            c.offset += n as u64;
            r.bytes += n as u64;
            match p.parse(s, &line, &mut c.state) {
                Ok(Record::Meta(v)) => db.meta(v)?,
                Ok(Record::Usage(e)) if from.is_none_or(|date| e.time.as_str() >= date) => {
                    if db.usage(&e)? {
                        r.imported += 1
                    } else {
                        r.duplicates += 1
                    }
                }
                Ok(Record::Foreign) => r.inherited += 1,
                Ok(Record::Unknown) => r.unknown += 1,
                Err(_) => {
                    r.errors += 1;
                    c.errors += 1;
                    continue;
                }
                _ => {}
            }
            c.last_valid = c.offset;
        }
        ensure!(f.metadata()?.len() >= c.size, "file truncated, retry");
        c.signature = signature(&mut f, c.offset)?;
        db.save(&id, s, &c)?;
    }
    Ok(())
}
