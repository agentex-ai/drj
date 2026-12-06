use crate::{
    content::Reading,
    net::{Page, Validators},
    wire_slice,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions, TryLockError},
    io::Write,
    ops::Range,
    path::{Path, PathBuf},
    time::Duration,
};
use url::Url;

pub fn open(state: &Path) -> Result<Connection> {
    open_with_timeout(state, Duration::from_secs(3))
}

pub(crate) fn open_with_timeout(state: &Path, timeout: Duration) -> Result<Connection> {
    std::fs::create_dir_all(state)?;
    let db = Connection::open(state.join("web.sqlite3"))?;
    db.busy_timeout(timeout)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS sources(
            id TEXT PRIMARY KEY, sha256 TEXT NOT NULL, body TEXT NOT NULL, metadata TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS read_cache(
            key TEXT PRIMARY KEY, entry TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS reference_cache(
            key TEXT PRIMARY KEY, requested_at INTEGER NOT NULL, entry TEXT
        );
        CREATE TABLE IF NOT EXISTS crawls(
            id TEXT PRIMARY KEY, state TEXT NOT NULL, checkpoint TEXT NOT NULL, note TEXT
        );
        CREATE TABLE IF NOT EXISTS remote_crawls(
            id TEXT PRIMARY KEY, checkpoint TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS research_jobs(
            id TEXT PRIMARY KEY, state TEXT NOT NULL, checkpoint TEXT NOT NULL, note TEXT
        );
        CREATE TABLE IF NOT EXISTS monitors(
            url TEXT PRIMARY KEY, baseline TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS crawl_pages(
            job_id TEXT NOT NULL, requested_url TEXT NOT NULL, snapshot TEXT NOT NULL,
            PRIMARY KEY(job_id, requested_url)
        );
        CREATE TABLE IF NOT EXISTS crawl_hosts(
            host TEXT PRIMARY KEY, retry_until INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS crawl_profiles(
            host TEXT PRIMARY KEY, interval_ms INTEGER NOT NULL DEFAULT 1000,
            attempts INTEGER NOT NULL DEFAULT 0, failures INTEGER NOT NULL DEFAULT 0,
            body_bytes INTEGER NOT NULL DEFAULT 0, last_http_status INTEGER, observed_at INTEGER
        );
        CREATE TABLE IF NOT EXISTS runtime_health(
            operation TEXT NOT NULL, status TEXT NOT NULL, reason TEXT NOT NULL,
            calls INTEGER NOT NULL, elapsed_ms INTEGER NOT NULL, requests INTEGER NOT NULL,
            body_bytes INTEGER NOT NULL, cache_hits INTEGER NOT NULL, revalidations INTEGER NOT NULL,
            PRIMARY KEY(operation, status, reason)
        );
        CREATE TABLE IF NOT EXISTS host_health(
            kind TEXT NOT NULL, status TEXT NOT NULL, attempts INTEGER NOT NULL,
            elapsed_ms INTEGER NOT NULL, with_tokens INTEGER NOT NULL, tokens INTEGER NOT NULL,
            PRIMARY KEY(kind, status)
        );
        CREATE TABLE IF NOT EXISTS host_calls(
            id INTEGER PRIMARY KEY AUTOINCREMENT, capability TEXT NOT NULL, kind TEXT NOT NULL,
            status TEXT NOT NULL, elapsed_ms INTEGER NOT NULL, observed_at INTEGER NOT NULL,
            tokens INTEGER, cost_usd REAL
        );
        CREATE TABLE IF NOT EXISTS host_cost(
            id INTEGER PRIMARY KEY CHECK(id=1), reported INTEGER NOT NULL, total_usd REAL NOT NULL
        );
        CREATE TABLE IF NOT EXISTS search_health(
            provider TEXT PRIMARY KEY, attempts INTEGER NOT NULL, failures INTEGER NOT NULL,
            streak INTEGER NOT NULL, elapsed_ms INTEGER NOT NULL, last_status TEXT NOT NULL,
            observed_at INTEGER NOT NULL, cooldown_until INTEGER NOT NULL
        );",
    )?;
    Ok(db)
}

pub fn lock(state: &Path, category: &str, id: &str) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state.join(format!("{category}-{id}.lock")))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn save_download(state: &Path, bytes: &[u8]) -> Result<(PathBuf, String)> {
    let directory = state.join("downloads");
    std::fs::create_dir_all(&directory)?;
    let sha256 = hash(bytes);
    let path = directory.join(format!("{sha256}.bin"));
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(&path).context("download_save_failed")?;
    Ok((path, sha256))
}

pub fn job_id() -> Result<String> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|error| anyhow::anyhow!("random_id: {error}"))?;
    Ok(hash(&random)[..32].to_owned())
}

pub fn validate_job_id(id: &str) -> Result<()> {
    ensure!(
        id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid_arguments: job_id must be 32 hexadecimal characters"
    );
    Ok(())
}

pub struct Source {
    pub id: String,
    pub sha256: String,
}

pub struct Snapshot {
    pub sha256: String,
    pub body: String,
    pub metadata: Value,
}

impl Snapshot {
    pub fn is_truncated(&self) -> bool {
        self.metadata["input_truncated"] == true || self.metadata["content_truncated"] == true
    }
}

pub fn save(
    db: &Connection,
    requested: &Url,
    page: &Page,
    reading: &Reading,
    body: &str,
) -> Result<Source> {
    save_snapshot(db, body, &reading_metadata(requested, page, reading))
}

pub fn reading_metadata(requested: &Url, page: &Page, reading: &Reading) -> Value {
    let mut metadata = json!({"citation_url":page.url,"requested_url":requested,"canonical_url":reading.canonical_url,
        "title":reading.title,"retrieved_at":page.retrieved_at,"content_type":page.content_type,
        "http_status":page.status,"method":reading.method,"attempts":reading.attempts,
        "redirects":page.redirects,"input_truncated":page.truncated,"content_truncated":reading.truncated});
    if let Some(trace) = &reading.host_trace {
        metadata["host_read"] = trace.clone();
    }
    if let Some(published_at) = &reading.published_at {
        metadata["published_at"] = json!(published_at);
    }
    if let Some(pdf) = &reading.pdf {
        metadata["pdf"] = pdf.clone();
    }
    metadata
}

pub(crate) fn pdf_location(metadata: &Value, span: Range<usize>) -> Option<Value> {
    let mut pages = metadata["pdf"]["pages"]
        .as_array()?
        .iter()
        .filter_map(|page| {
            let start = page["start_offset"].as_u64()?;
            let end = page["end_offset"].as_u64()?;
            (start < span.end as u64 && end > span.start as u64)
                .then(|| page["page"].as_u64())
                .flatten()
        });
    let page = pages.next()?;
    let mut url = Url::parse(metadata["citation_url"].as_str()?).ok()?;
    url.set_fragment(Some(&format!("page={page}")));
    Some(json!({"page":page,"end_page":pages.next_back().unwrap_or(page),"url":url}))
}

#[derive(Deserialize, Serialize)]
pub struct CachedRead {
    pub target: Url,
    pub validators: Validators,
    pub source_id: String,
}

impl CachedRead {
    pub fn lookup(db: &Connection, key: &str) -> Result<Option<(String, Self)>> {
        Ok(db
            .query_row("SELECT entry FROM read_cache WHERE key=?1", [key], |row| {
                row.get::<_, String>(0)
            })
            .optional()?
            .and_then(|entry| {
                serde_json::from_str(&entry)
                    .ok()
                    .map(|saved| (entry, saved))
            }))
    }

    pub fn snapshot(
        &self,
        db: &Connection,
        requested: &Url,
        page: &Page,
    ) -> Option<(Snapshot, Validators)> {
        if page.status != 304 || !page.conditional_request || self.target != page.url {
            return None;
        }
        let validators = page.validators.renewed(&self.validators)?;
        let snapshot = load(db, &self.source_id).ok().flatten()?;
        (!snapshot.is_truncated()
            && snapshot.metadata["citation_url"] == page.url.as_str()
            && snapshot.metadata["requested_url"] == requested.as_str()
            && snapshot.metadata["http_status"] == 200
            && matches!(
                snapshot.metadata["method"].as_str(),
                Some("http" | "http_markdown" | "http_pdf")
            ))
        .then_some((snapshot, validators))
    }

    pub fn replace(&self, db: &mut Connection, key: &str) -> Result<()> {
        // ponytail: bound the lookup index by insertion order. Evidence remains addressable by ID.
        let tx = db.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO read_cache VALUES (?1,?2)",
            params![key, serde_json::to_string(self)?],
        )?;
        tx.execute("DELETE FROM read_cache WHERE rowid <= (SELECT rowid FROM read_cache ORDER BY rowid DESC LIMIT 1 OFFSET 512)", [])?;
        tx.commit()?;
        Ok(())
    }
}

pub fn save_snapshot(db: &Connection, body: &str, metadata: &Value) -> Result<Source> {
    let sha256 = hash(body.as_bytes());
    let metadata = metadata.to_string();
    let id = snapshot_id(&sha256, &metadata);
    db.execute(
        "INSERT OR IGNORE INTO sources VALUES (?1, ?2, ?3, ?4)",
        params![id, sha256, body, metadata],
    )?;
    Ok(Source { id, sha256 })
}

fn snapshot_id(sha256: &str, metadata: &str) -> String {
    hash(format!("{sha256}\n{metadata}").as_bytes())
}

pub fn validate_id(id: &str) -> Result<()> {
    ensure!(
        id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "invalid_arguments: source_id must be 64 hexadecimal characters"
    );
    Ok(())
}

pub fn load(db: &Connection, id: &str) -> Result<Option<Snapshot>> {
    validate_id(id)?;
    let Some((sha256, body, metadata)) = db
        .query_row(
            "SELECT sha256,body,metadata FROM sources WHERE id=?1",
            [id.to_ascii_lowercase()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    ensure!(
        hash(body.as_bytes()) == sha256
            && id.eq_ignore_ascii_case(&snapshot_id(&sha256, &metadata)),
        "snapshot_integrity_failed"
    );
    let metadata = serde_json::from_str(&metadata).context("snapshot_metadata_failed")?;
    Ok(Some(Snapshot {
        sha256,
        body,
        metadata,
    }))
}

pub fn validate_quote(quote: &str) -> Result<()> {
    ensure!(
        !quote.trim().is_empty() && quote.chars().count() <= 1000,
        "invalid_arguments: quote must be 1–1000 characters"
    );
    Ok(())
}

pub fn evidence(
    state: &Path,
    id: &str,
    offset: Option<usize>,
    quote: Option<&str>,
) -> Result<Value> {
    validate_id(id)?;
    if let Some(quote) = quote {
        validate_quote(quote)?;
    }
    let Some(Snapshot {
        sha256,
        body,
        metadata,
    }) = load(&open(state)?, id)?
    else {
        return Ok(json!({"status":"unavailable","reason":"source_not_found","source_id":id}));
    };
    if let Some(quote) = quote {
        let start = if let Some(offset) = offset {
            body.get(offset..)
                .is_some_and(|rest| rest.starts_with(quote))
                .then_some(offset)
        } else {
            body.find(quote)
        };
        let mut result = json!({"status":"ok","source_id":id,"sha256":sha256,"metadata":metadata,
            "verified":start.is_some(),"text_span":start.map(|_| quote),
            "start_offset":start,"end_offset":start.map(|i| i + quote.len())});
        if let Some(location) = start.and_then(|i| pdf_location(&metadata, i..i + quote.len())) {
            result["pdf_location"] = location;
        }
        return Ok(result);
    }
    let offset = offset.unwrap_or(0);
    ensure!(
        body.is_char_boundary(offset),
        "invalid_arguments: offset must be a UTF-8 byte boundary in the snapshot"
    );
    // Keep escaped markup and control characters within the same MCP budget as plain text.
    let text = wire_slice(&body[offset..], 16_000, 22_000);
    let end = offset + text.len();
    Ok(
        json!({"status":"ok","source_id":id,"sha256":sha256,"metadata":metadata,"offset":offset,
        "markdown":text,"next_offset":(end < body.len()).then_some(end)}),
    )
}
