use crate::{
    content::Reading,
    net::{Page, Validators},
    wire_slice,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions, TryLockError},
    io::{BufRead, BufReader, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};
use url::Url;

static READ_CACHE: OnceLock<Mutex<HashMap<(PathBuf, String), String>>> = OnceLock::new();

fn read_cache() -> &'static Mutex<HashMap<(PathBuf, String), String>> {
    READ_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone)]
pub struct Db {
    pub state: PathBuf,
    staged: Option<std::sync::Arc<Mutex<Vec<(PathBuf, Vec<u8>)>>>>,
}

impl Db {
    pub fn commit(self) -> Result<()> {
        if let Some(staged) = self.staged {
            let items = std::mem::take(&mut *staged.lock().unwrap_or_else(|e| e.into_inner()));
            for (path, bytes) in items {
                if !path.exists() {
                    write_atomic(&path, &bytes)?;
                }
            }
        }
        Ok(())
    }
}

pub fn open(state: &Path) -> Result<Db> {
    open_with_timeout(state, Duration::from_secs(3))
}

pub(crate) fn open_with_timeout(state: &Path, _timeout: Duration) -> Result<Db> {
    std::fs::create_dir_all(state)?;
    Ok(Db {
        state: state.to_path_buf(),
        staged: None,
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("missing_parent_dir")?;
    std::fs::create_dir_all(dir)?;
    for attempt in 0..4 {
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(bytes)?;
        match tmp.persist(path) {
            Ok(_) => return Ok(()),
            Err(err)
                if attempt < 3 && err.error.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(err) => return Err(err.error).context("atomic_write_failed"),
        }
    }
    Ok(())
}

fn read_opt(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[derive(Deserialize, Serialize)]
struct StoredSource {
    sha256: String,
    body: String,
    metadata: String,
}

#[derive(Deserialize, Serialize)]
pub struct JobRecord {
    pub state: String,
    pub checkpoint: String,
    pub note: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct CrawlPageLine {
    requested_url: String,
    snapshot: String,
}

#[derive(Deserialize, Serialize, Default)]
pub struct CrawlProfileRecord {
    pub interval_ms: u32,
    pub attempts: i64,
    pub failures: i64,
    pub body_bytes: i64,
    pub last_http_status: Option<i64>,
    pub observed_at: Option<i64>,
}

impl Db {
    pub fn transaction(&mut self) -> Result<Db> {
        Ok(Db {
            state: self.state.clone(),
            staged: Some(std::sync::Arc::new(Mutex::new(Vec::new()))),
        })
    }

    pub fn cancel_research_job(&self, id: &str) -> Result<bool> {
        let path = self.state.join("research_jobs").join(format!("{id}.json"));
        let Some(raw) = read_opt(&path)? else {
            return Ok(false);
        };
        let mut rec: JobRecord = serde_json::from_str(&raw)?;
        if !matches!(rec.state.as_str(), "paused" | "running") {
            return Ok(false);
        }
        rec.state = "cancelled".into();
        rec.note = None;
        write_atomic(&path, serde_json::to_string(&rec)?.as_bytes())?;
        Ok(true)
    }

    pub fn start_research_job(&self, id: &str) -> Result<bool> {
        let path = self.state.join("research_jobs").join(format!("{id}.json"));
        let Some(raw) = read_opt(&path)? else {
            return Ok(false);
        };
        let mut rec: JobRecord = serde_json::from_str(&raw)?;
        if !matches!(rec.state.as_str(), "paused" | "running") {
            return Ok(false);
        }
        rec.state = "running".into();
        rec.note = None;
        write_atomic(&path, serde_json::to_string(&rec)?.as_bytes())?;
        Ok(true)
    }

    pub fn get_monitor(&self, url: &str) -> Result<Option<String>> {
        read_opt(&self.state.join("monitors").join(format!("{}.json", hash(url.as_bytes()))))
    }

    pub fn set_monitor(&self, url: &str, baseline_json: &str) -> Result<()> {
        write_atomic(
            &self.state.join("monitors").join(format!("{}.json", hash(url.as_bytes()))),
            baseline_json.as_bytes(),
        )
    }

    pub fn get_remote_crawl(&self, id: &str) -> Result<Option<String>> {
        read_opt(&self.state.join("remote_crawls").join(format!("{id}.json")))
    }

    pub fn set_remote_crawl(&self, id: &str, checkpoint_json: &str) -> Result<()> {
        write_atomic(
            &self.state.join("remote_crawls").join(format!("{id}.json")),
            checkpoint_json.as_bytes(),
        )
    }

    pub fn delete_remote_crawl(&self, id: &str) -> Result<()> {
        let p = self.state.join("remote_crawls").join(format!("{id}.json"));
        match std::fs::remove_file(p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn get_research_job(&self, id: &str) -> Result<Option<JobRecord>> {
        let Some(raw) = read_opt(&self.state.join("research_jobs").join(format!("{id}.json")))? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(&raw)?))
    }

    pub fn insert_research_job(&self, id: &str, state: &str, checkpoint_json: &str) -> Result<()> {
        let rec = JobRecord {
            state: state.to_owned(),
            checkpoint: checkpoint_json.to_owned(),
            note: None,
        };
        write_atomic(
            &self.state.join("research_jobs").join(format!("{id}.json")),
            serde_json::to_string(&rec)?.as_bytes(),
        )
    }

    pub fn mark_research_job(&self, id: &str, status: &str, note: Option<&str>) -> Result<()> {
        let path = self.state.join("research_jobs").join(format!("{id}.json"));
        let Some(raw) = read_opt(&path)? else {
            return Ok(());
        };
        let mut rec: JobRecord = serde_json::from_str(&raw)?;
        if rec.state == "running" {
            rec.state = status.to_owned();
            rec.note = note.map(str::to_owned);
            write_atomic(&path, serde_json::to_string(&rec)?.as_bytes())?;
        }
        Ok(())
    }

    pub fn persist_research_job(&self, id: &str, checkpoint_json: &str) -> Result<bool> {
        let path = self.state.join("research_jobs").join(format!("{id}.json"));
        let Some(raw) = read_opt(&path)? else {
            return Ok(false);
        };
        let mut rec: JobRecord = serde_json::from_str(&raw)?;
        if rec.state != "running" {
            return Ok(false);
        }
        rec.checkpoint = checkpoint_json.to_owned();
        write_atomic(&path, serde_json::to_string(&rec)?.as_bytes())?;
        Ok(true)
    }

    pub fn get_crawl(&self, id: &str) -> Result<Option<JobRecord>> {
        let Some(raw) = read_opt(&self.state.join("crawls").join(format!("{id}.json")))? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(&raw)?))
    }

    pub fn insert_crawl(&self, id: &str, state: &str, checkpoint_json: &str) -> Result<()> {
        let rec = JobRecord {
            state: state.to_owned(),
            checkpoint: checkpoint_json.to_owned(),
            note: None,
        };
        write_atomic(
            &self.state.join("crawls").join(format!("{id}.json")),
            serde_json::to_string(&rec)?.as_bytes(),
        )
    }

    pub fn update_crawl_state(
        &self,
        id: &str,
        allowed_states: &[&str],
        new_state: &str,
        note: Option<&str>,
    ) -> Result<bool> {
        let path = self.state.join("crawls").join(format!("{id}.json"));
        let Some(raw) = read_opt(&path)? else {
            return Ok(false);
        };
        let mut rec: JobRecord = serde_json::from_str(&raw)?;
        if !allowed_states.contains(&rec.state.as_str()) {
            return Ok(false);
        }
        rec.state = new_state.to_owned();
        rec.note = note.map(str::to_owned);
        write_atomic(&path, serde_json::to_string(&rec)?.as_bytes())?;
        Ok(true)
    }

    pub fn checkpoint_crawl(
        &self,
        id: &str,
        checkpoint_json: &str,
        new_state: Option<&str>,
        note: Option<&str>,
    ) -> Result<bool> {
        let path = self.state.join("crawls").join(format!("{id}.json"));
        let Some(raw) = read_opt(&path)? else {
            return Ok(false);
        };
        let mut rec: JobRecord = serde_json::from_str(&raw)?;
        if rec.state != "running" {
            return Ok(false);
        }
        rec.checkpoint = checkpoint_json.to_owned();
        if let Some(st) = new_state {
            rec.state = st.to_owned();
            rec.note = note.map(str::to_owned);
        }
        write_atomic(&path, serde_json::to_string(&rec)?.as_bytes())?;
        Ok(true)
    }

    pub fn append_crawl_page(&self, id: &str, requested_url: &str, snapshot_json: &str) -> Result<()> {
        let dir = self.state.join("crawls");
        std::fs::create_dir_all(&dir)?;
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(format!("{id}.pages.lock")))?;
        lock_file.lock()?;
        let path = dir.join(format!("{id}.pages.jsonl"));
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        let line = serde_json::to_string(&CrawlPageLine {
            requested_url: requested_url.to_owned(),
            snapshot: snapshot_json.to_owned(),
        })?;
        writeln!(file, "{line}")?;
        file.flush()?;
        lock_file.unlock()?;
        Ok(())
    }

    pub fn get_crawl_page(&self, id: &str, requested_url: &str) -> Result<Option<String>> {
        let path = self.state.join("crawls").join(format!("{id}.pages.jsonl"));
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let reader = BufReader::new(file);
        let mut found = None;
        for line in reader.lines() {
            let line = line?;
            if let Ok(item) = serde_json::from_str::<CrawlPageLine>(&line)
                && item.requested_url == requested_url
            {
                found = Some(item.snapshot);
            }
        }
        Ok(found)
    }

    pub fn get_crawl_host_retry(&self, host: &str) -> Result<Option<i64>> {
        let path = self
            .state
            .join("crawl_hosts")
            .join(format!("{}.json", hash(host.as_bytes())));
        let Some(raw) = read_opt(&path)? else {
            return Ok(None);
        };
        let v: Value = serde_json::from_str(&raw)?;
        Ok(v["retry_until"].as_i64())
    }

    pub fn set_crawl_host_retry(&self, host: &str, until: i64) -> Result<()> {
        let path = self
            .state
            .join("crawl_hosts")
            .join(format!("{}.json", hash(host.as_bytes())));
        let prev = self.get_crawl_host_retry(host)?.unwrap_or(0);
        let next = prev.max(until);
        write_atomic(&path, json!({"retry_until": next}).to_string().as_bytes())
    }

    pub fn get_crawl_profile(&self, host: &str) -> Result<Option<CrawlProfileRecord>> {
        let path = self
            .state
            .join("crawl_profiles")
            .join(format!("{}.json", hash(host.as_bytes())));
        let Some(raw) = read_opt(&path)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(&raw)?))
    }

    pub fn set_crawl_profile(&self, host: &str, profile: &CrawlProfileRecord) -> Result<()> {
        let path = self
            .state
            .join("crawl_profiles")
            .join(format!("{}.json", hash(host.as_bytes())));
        write_atomic(&path, serde_json::to_string(profile)?.as_bytes())
    }

    #[cfg(test)]
    pub fn corrupt_source_metadata(&self, id: &str) -> Result<()> {
        let path = self.state.join("sources").join(format!("{}.json", id.to_ascii_lowercase()));
        if let Some(raw) = read_opt(&path)? {
            let mut s: StoredSource = serde_json::from_str(&raw)?;
            s.metadata = "{}".into();
            write_atomic(&path, serde_json::to_string(&s)?.as_bytes())?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn corrupt_source_body(&self, id: &str) -> Result<()> {
        let path = self.state.join("sources").join(format!("{}.json", id.to_ascii_lowercase()));
        if let Some(raw) = read_opt(&path)? {
            let mut s: StoredSource = serde_json::from_str(&raw)?;
            s.body = "changed".into();
            write_atomic(&path, serde_json::to_string(&s)?.as_bytes())?;
        }
        Ok(())
    }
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
    db: &Db,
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
    pub fn lookup(db: &Db, key: &str) -> Result<Option<(String, Self)>> {
        let entry = read_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(db.state.clone(), key.to_owned()))
            .cloned();
        Ok(entry.and_then(|raw| serde_json::from_str(&raw).ok().map(|s| (raw, s))))
    }

    pub fn snapshot(
        &self,
        db: &Db,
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

    pub fn replace(&self, db: &mut Db, key: &str) -> Result<()> {
        let mut cache = read_cache().lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= 512 {
            cache.clear();
        }
        cache.insert(
            (db.state.clone(), key.to_owned()),
            serde_json::to_string(self)?,
        );
        Ok(())
    }

    pub fn update_if_match(&self, db: &Db, key: &str, expected: &str) -> Result<()> {
        let mut cache = read_cache().lock().unwrap_or_else(|e| e.into_inner());
        let map_key = (db.state.clone(), key.to_owned());
        if cache.get(&map_key).is_some_and(|v| v == expected) {
            cache.insert(map_key, serde_json::to_string(self)?);
        }
        Ok(())
    }

    pub fn remove_if_match(db: &Db, key: &str, expected: &str) -> Result<()> {
        let mut cache = read_cache().lock().unwrap_or_else(|e| e.into_inner());
        let map_key = (db.state.clone(), key.to_owned());
        if cache.get(&map_key).is_some_and(|v| v == expected) {
            cache.remove(&map_key);
        }
        Ok(())
    }
}

pub fn save_snapshot(db: &Db, body: &str, metadata: &Value) -> Result<Source> {
    let sha256 = hash(body.as_bytes());
    let metadata_str = metadata.to_string();
    let id = snapshot_id(&sha256, &metadata_str);
    let path = db.state.join("sources").join(format!("{id}.json"));
    if !path.exists() {
        let stored = StoredSource {
            sha256: sha256.clone(),
            body: body.to_owned(),
            metadata: metadata_str,
        };
        let bytes = serde_json::to_vec(&stored)?;
        if let Some(staged) = &db.staged {
            staged.lock().unwrap_or_else(|e| e.into_inner()).push((path, bytes));
        } else {
            write_atomic(&path, &bytes)?;
        }
    }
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

pub fn load(db: &Db, id: &str) -> Result<Option<Snapshot>> {
    validate_id(id)?;
    let path = db
        .state
        .join("sources")
        .join(format!("{}.json", id.to_ascii_lowercase()));
    let Some(raw) = read_opt(&path)? else {
        return Ok(None);
    };
    let stored: StoredSource = serde_json::from_str(&raw)?;
    ensure!(
        hash(stored.body.as_bytes()) == stored.sha256
            && id.eq_ignore_ascii_case(&snapshot_id(&stored.sha256, &stored.metadata)),
        "snapshot_integrity_failed"
    );
    let metadata = serde_json::from_str(&stored.metadata).context("snapshot_metadata_failed")?;
    Ok(Some(Snapshot {
        sha256: stored.sha256,
        body: stored.body,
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
    let text = wire_slice(&body[offset..], 16_000, 22_000);
    let end = offset + text.len();
    Ok(
        json!({"status":"ok","source_id":id,"sha256":sha256,"metadata":metadata,"offset":offset,
        "markdown":text,"next_offset":(end < body.len()).then_some(end)}),
    )
}
