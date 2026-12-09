use crate::store::{lock, validate_job_id};
use crate::{Engine, content, health, net, store};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    time::Duration,
};
use tokio::time::{Instant, sleep_until, timeout_at};
use url::{Origin, Url};

mod remote;

const MAX_DOCUMENTS: usize = 32;
const MAX_ATTEMPTS: u8 = 3;
pub(super) const MAX_BODY_BYTES: usize = 256 * 1024 * 1024;
pub(super) const MAX_INTERVAL_MS: u32 = 5_000;
pub(super) const DEFAULT_INTERVAL_MS: u32 = 1_000;
pub(super) const MAX_TIMEOUT_MS: u64 = 90_000;

fn default_body_bytes() -> usize {
    64 * 1024 * 1024
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CrawlArgs {
    RemoteProviders,
    RemoteStart {
        url: String,
        capability: String,
        job_id: Option<String>,
        max_pages: Option<usize>,
        max_depth: Option<usize>,
    },
    RemoteStatus {
        job_id: String,
        offset: Option<usize>,
    },
    RemoteCancel {
        job_id: String,
    },
    Profile {
        url: String,
        interval_ms: Option<u32>,
    },
    Start {
        url: String,
        #[serde(default)]
        mode: CrawlMode,
        max_pages: Option<usize>,
        max_depth: Option<usize>,
        max_body_bytes: Option<usize>,
        timeout_ms: Option<u64>,
        baseline_job_id: Option<String>,
    },
    Status {
        job_id: String,
        offset: Option<usize>,
        document_offset: Option<usize>,
    },
    Failures {
        job_id: String,
        offset: Option<usize>,
    },
    Pause {
        job_id: String,
    },
    Resume {
        job_id: String,
        timeout_ms: Option<u64>,
    },
    Cancel {
        job_id: String,
    },
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrawlMode {
    #[default]
    Recursive,
    Sitemap,
    Feed,
}

#[derive(Default, Deserialize, Serialize)]
struct Catalog {
    queue: VecDeque<(Url, usize)>,
    seen: HashSet<Url>,
    results: Vec<Value>,
}

#[derive(Deserialize, Serialize)]
struct Checkpoint {
    seed: Url,
    max_pages: usize,
    max_depth: usize,
    #[serde(default = "default_body_bytes")]
    max_body_bytes: usize,
    #[serde(default = "default_body_bytes")]
    remaining_body_bytes: usize,
    #[serde(default)]
    timeout_ms: Option<u64>,
    queue: VecDeque<(Url, usize)>,
    seen: HashSet<String>,
    final_urls: HashSet<String>,
    results: Vec<Value>,
    retry_until: Option<i64>,
    #[serde(default)]
    baseline_job_id: Option<String>,
    #[serde(default)]
    mode: CrawlMode,
    #[serde(default)]
    catalog: Catalog,
    #[serde(default)]
    attempts: HashMap<Url, u8>,
}

#[derive(Deserialize, Serialize)]
struct CachedPage {
    final_url: Url,
    validators: net::Validators,
    source_id: String,
    sha256: String,
    links: Option<Vec<Url>>,
}

impl CachedPage {
    fn from_reading(page: &net::Page, reading: &Value) -> Option<Self> {
        if page.status == 206 || reading["content_truncated"].as_bool() != Some(false) {
            return None;
        }
        let links: Vec<_> = content::links(page)
            .into_iter()
            .filter(|target| target.origin() == page.url.origin())
            .collect();
        // ponytail: re-download hubs with more than 64 links when their frontier is needed.
        // Larger crawls can store link edges separately to revalidate those pages too.
        let links = (links.len() <= 64).then_some(links);
        Some(Self {
            final_url: page.url.clone(),
            validators: page.validators.clone(),
            source_id: reading["source_id"].as_str()?.to_owned(),
            sha256: reading["sha256"].as_str()?.to_owned(),
            links,
        })
    }
}

impl Engine {
    pub(super) async fn crawl(&self, args: CrawlArgs) -> Result<Value> {
        let mut db = store::open(&self.state)?;
        let (job, offset, document_offset) = match args {
            CrawlArgs::RemoteProviders => {
                return Ok(match crate::host::capabilities("crawl").await {
                    Ok(values) => json!({"status":"ok","capabilities":values}),
                    Err(reason) => json!({"status":"unavailable","reason":reason}),
                });
            }
            CrawlArgs::RemoteStart {
                url,
                capability,
                job_id,
                max_pages,
                max_depth,
            } => {
                return self
                    .remote_start(
                        &mut db,
                        &url,
                        capability,
                        job_id,
                        max_pages.unwrap_or(5),
                        max_depth.unwrap_or(2),
                    )
                    .await;
            }
            CrawlArgs::RemoteStatus { job_id, offset } => {
                return self
                    .remote_next(&mut db, &job_id, "status", offset.unwrap_or(0))
                    .await;
            }
            CrawlArgs::RemoteCancel { job_id } => {
                return self.remote_next(&mut db, &job_id, "cancel", 0).await;
            }
            CrawlArgs::Profile { url, interval_ms } => {
                let url = net::web_url(&url)?;
                let host = url.host_str().context("missing_crawl_host")?;
                if let Some(interval) = interval_ms {
                    ensure!(
                        (DEFAULT_INTERVAL_MS..=MAX_INTERVAL_MS).contains(&interval),
                        "invalid_arguments: interval_ms must be {DEFAULT_INTERVAL_MS}–{MAX_INTERVAL_MS}"
                    );
                    db.execute(
                        "INSERT INTO crawl_profiles(host,interval_ms) VALUES (?1,?2)
                        ON CONFLICT(host) DO UPDATE SET interval_ms=excluded.interval_ms",
                        params![host, interval],
                    )?;
                }
                let stats = db.query_row(
                    "SELECT interval_ms, attempts, failures, body_bytes, last_http_status, observed_at
                     FROM crawl_profiles WHERE host=?1", [host], |row| {
                        Ok(json!({"interval_ms":row.get::<_,u32>(0)?,"attempts":row.get::<_,i64>(1)?,
                            "failures":row.get::<_,i64>(2)?,"body_bytes":row.get::<_,i64>(3)?,
                            "last_http_status":row.get::<_,Option<u16>>(4)?,"observed_at_unix":row.get::<_,Option<i64>>(5)?}))
                    }).optional()?;
                let mut profile = stats.unwrap_or_else(|| json!({"interval_ms":DEFAULT_INTERVAL_MS,"attempts":0,"failures":0,"body_bytes":0,"last_http_status":null,"observed_at_unix":null}));
                profile["status"] = json!("ok");
                profile["host"] = json!(host);
                profile["retry_until_unix"] = json!(host_retry(&self.state, &url)?);
                return Ok(profile);
            }
            CrawlArgs::Start {
                url,
                mode,
                max_pages,
                max_depth,
                max_body_bytes,
                timeout_ms,
                baseline_job_id,
            } => {
                let url = net::web_url(&url)?;
                let max_pages = max_pages.unwrap_or(20);
                let max_depth = max_depth.unwrap_or(2);
                let max_body_bytes = max_body_bytes.unwrap_or_else(default_body_bytes);
                ensure!(
                    (1..=100).contains(&max_pages)
                        && max_depth <= 4
                        && (1..=MAX_BODY_BYTES).contains(&max_body_bytes)
                        && timeout_ms.is_none_or(|ms| (1_000..=MAX_TIMEOUT_MS).contains(&ms)),
                    "invalid_arguments: crawl limits out of range"
                );
                if let Some(id) = &baseline_job_id {
                    validate_job_id(id)?;
                    let baseline = row(&self.state, id)?;
                    ensure!(
                        baseline.is_some_and(|(status, checkpoint, _)| status == "completed"
                            && checkpoint.seed == url
                            && checkpoint.mode == mode),
                        "invalid_arguments: baseline_job_id must identify a completed crawl with the same seed and mode"
                    );
                }
                let job = store::job_id()?;
                let mut checkpoint = Checkpoint {
                    seed: url.clone(),
                    max_pages,
                    max_depth,
                    max_body_bytes,
                    remaining_body_bytes: max_body_bytes,
                    timeout_ms,
                    queue: VecDeque::new(),
                    seen: HashSet::new(),
                    final_urls: HashSet::new(),
                    results: Vec::new(),
                    retry_until: None,
                    baseline_job_id,
                    mode,
                    catalog: Catalog::default(),
                    attempts: HashMap::new(),
                };
                if mode == CrawlMode::Recursive {
                    checkpoint.seen.insert(url.to_string());
                    checkpoint.queue.push_back((url, 0));
                } else {
                    checkpoint.catalog.seen.insert(url.clone());
                    checkpoint.catalog.queue.push_back((url, 0));
                }
                db.execute(
                    "INSERT INTO crawls VALUES (?1,'paused',?2,NULL)",
                    params![job, serde_json::to_string(&checkpoint)?],
                )?;
                self.start_worker(&job, None)?;
                (job, 0, 0)
            }
            CrawlArgs::Status {
                job_id,
                offset,
                document_offset,
            } => (job_id, offset.unwrap_or(0), document_offset.unwrap_or(0)),
            CrawlArgs::Failures { job_id, offset } => {
                return self.crawl_failures(&job_id, offset.unwrap_or(0));
            }
            CrawlArgs::Pause { job_id } => {
                validate_job_id(&job_id)?;
                db.execute("UPDATE crawls SET state='paused',note='requested' WHERE id=?1 AND state='running'", [&job_id])?;
                (job_id, 0, 0)
            }
            CrawlArgs::Resume { job_id, timeout_ms } => {
                validate_job_id(&job_id)?;
                ensure!(
                    timeout_ms.is_none_or(|ms| (1_000..=MAX_TIMEOUT_MS).contains(&ms)),
                    "invalid_arguments: crawl time limit must be 1 to 90 seconds"
                );
                if row(&self.state, &job_id)?.is_some() {
                    self.start_worker(&job_id, timeout_ms)?;
                }
                (job_id, 0, 0)
            }
            CrawlArgs::Cancel { job_id } => {
                validate_job_id(&job_id)?;
                db.execute("UPDATE crawls SET state='cancelled',note=NULL WHERE id=?1 AND state IN ('paused','running')", [&job_id])?;
                (job_id, 0, 0)
            }
        };
        self.crawl_status(&job, offset, document_offset)
    }

    fn crawl_status(&self, job: &str, offset: usize, document_offset: usize) -> Result<Value> {
        validate_job_id(job)?;
        let Some((mut status, mut checkpoint, mut note)) = row(&self.state, job)? else {
            return Ok(json!({"status":"unavailable","reason":"job_not_found","job_id":job}));
        };
        if status == "running"
            && let Some(_owner) = lock(&self.state, "job", job)?
        {
            (status, checkpoint, note) = row(&self.state, job)?.context("job_not_found")?;
            if status == "running" {
                status = "paused".into();
                note = Some("host_stopped".into());
                mark(&self.state, job, &status, note.as_deref())?;
            }
        }
        if status == "paused" && lock(&self.state, "job", job)?.is_none() {
            note = Some("worker_stopping".into());
        }
        let end = offset.saturating_add(7).min(checkpoint.results.len());
        let records = checkpoint.results.get(offset..end).unwrap_or_default();
        let doc_end = document_offset
            .saturating_add(2)
            .min(checkpoint.catalog.results.len());
        let documents = checkpoint
            .catalog
            .results
            .get(document_offset..doc_end)
            .unwrap_or_default();
        let retry_until = if status == "paused" && note.as_deref() == Some("retry_after") {
            checkpoint
                .retry_until
                .max(host_retry(&self.state, &checkpoint.seed)?)
        } else {
            checkpoint.retry_until
        };
        Ok(
            json!({"status":status,"reason":note,"job_id":job,"seed":checkpoint.seed,"mode":checkpoint.mode,
            "processed":checkpoint.results.len(),"pending":checkpoint.queue.len(),"results":records,
            "next_offset":(end < checkpoint.results.len()).then_some(end),
            "discovery":{"processed":checkpoint.catalog.results.len(),"pending":checkpoint.catalog.queue.len(),
                "items":documents,"next_offset":(doc_end < checkpoint.catalog.results.len()).then_some(doc_end)},
            "failure_count":failure_records(&checkpoint).count(),
            "max_pages":checkpoint.max_pages,"max_depth":checkpoint.max_depth,
            "max_body_bytes":checkpoint.max_body_bytes,"remaining_body_bytes":checkpoint.remaining_body_bytes,
            "timeout_ms":checkpoint.timeout_ms.unwrap_or(MAX_TIMEOUT_MS),
            "baseline_job_id":checkpoint.baseline_job_id,
            "retry_until_unix":retry_until}),
        )
    }

    fn crawl_failures(&self, job: &str, offset: usize) -> Result<Value> {
        validate_job_id(job)?;
        let Some((_, checkpoint, _)) = row(&self.state, job)? else {
            return Ok(json!({"status":"unavailable","reason":"job_not_found","job_id":job}));
        };
        let failures: Vec<_> = failure_records(&checkpoint).collect();
        let end = offset.saturating_add(7).min(failures.len());
        Ok(json!({"status":"ok","job_id":job,"count":failures.len(),
            "failures":failures.get(offset..end).unwrap_or_default(),
            "next_offset":(end < failures.len()).then_some(end)}))
    }

    fn start_worker(&self, job: &str, timeout_ms: Option<u64>) -> Result<()> {
        let Some(owner) = lock(&self.state, "job", job)? else {
            return Ok(());
        };
        let Some((status, mut checkpoint, _)) = row(&self.state, job)? else {
            return Ok(());
        };
        if matches!(status.as_str(), "cancelled" | "completed" | "failed") {
            return Ok(());
        }
        if let Some(timeout_ms) = timeout_ms {
            let changed = store::open(&self.state)?.execute(
                "UPDATE crawls SET checkpoint=json_set(checkpoint,'$.timeout_ms',?2)
                 WHERE id=?1 AND state IN ('paused','running')",
                params![job, timeout_ms as i64],
            )?;
            if changed == 0 {
                return Ok(());
            }
            checkpoint.timeout_ms = Some(timeout_ms);
        }
        if checkpoint
            .retry_until
            .is_some_and(|until| until > jiff::Timestamp::now().as_second())
        {
            return pause_before_start(&self.state, job, "retry_after");
        }
        let site = store::hash(checkpoint.seed.host_str().unwrap_or_default().as_bytes());
        let Some(site_owner) = lock(&self.state, "site", &site)? else {
            return pause_before_start(&self.state, job, "site_busy");
        };
        if host_retry(&self.state, &checkpoint.seed)?
            .is_some_and(|until| until > jiff::Timestamp::now().as_second())
        {
            return pause_before_start(&self.state, job, "retry_after");
        }
        let db = store::open(&self.state)?;
        let changed = db.execute("UPDATE crawls SET state='running',note=NULL WHERE id=?1 AND state IN ('paused','running')", [job])?;
        if changed == 0 {
            return Ok(());
        }
        let engine = self.clone();
        let job = job.to_owned();
        tokio::spawn(async move {
            let _owners = (owner, site_owner);
            let _ = health::measure(&engine.state, "crawl_worker", async {
                let deadline = Instant::now()
                    + Duration::from_millis(checkpoint.timeout_ms.unwrap_or(MAX_TIMEOUT_MS));
                if let Err(error) = engine.run_crawl(&job, checkpoint, deadline).await {
                    mark(&engine.state, &job, "paused", Some(&error.to_string()))?;
                }
                let (state, reason) = store::open(&engine.state)?.query_row(
                    "SELECT state,note FROM crawls WHERE id=?1",
                    [&job],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )?;
                Ok(json!({"status":state,"reason":reason}))
            })
            .await;
        });
        Ok(())
    }

    async fn run_crawl(
        &self,
        job: &str,
        mut checkpoint: Checkpoint,
        deadline: Instant,
    ) -> Result<()> {
        if current_state(&self.state, job)? != "running" {
            return Ok(());
        }
        if checkpoint.remaining_body_bytes == 0 {
            return mark(&self.state, job, "completed", Some("body_budget"));
        }
        let origin = checkpoint.seed.origin();
        let robots_url = checkpoint.seed.join("/robots.txt")?;
        let Some(rules) = self
            .crawl_request(
                job,
                &mut checkpoint.remaining_body_bytes,
                robots_url,
                &origin,
                "",
                None,
                deadline,
            )
            .await?
        else {
            return mark(&self.state, job, "paused", Some("time_budget"));
        };
        let rules = rules?;
        if checkpoint.remaining_body_bytes == 0 {
            return mark(&self.state, job, "completed", Some("body_budget"));
        }
        let robots = match rules.status {
            200..=299 if !rules.truncated && rules.text.is_some() => rules.text.unwrap_or_default(),
            404 | 410 => String::new(),
            401 | 403 => {
                return mark(&self.state, job, "failed", Some("robots_access_denied"));
            }
            _ => {
                if let Some((delay, _)) = retryable(&Ok(rules), 1) {
                    let until = retry_until(delay);
                    cool_host(&self.state, &checkpoint.seed, until)?;
                    checkpoint.retry_until = Some(until);
                }
                return checkpoint_store(
                    &self.state,
                    job,
                    &checkpoint,
                    "paused",
                    Some("robots_unavailable"),
                )
                .map(|_| ());
            }
        };
        while checkpoint.results.len() < checkpoint.max_pages {
            if current_state(&self.state, job)? != "running" {
                return Ok(());
            }
            let document = !checkpoint.catalog.queue.is_empty()
                && checkpoint.seen.len() < checkpoint.max_pages;
            let next = if document {
                checkpoint.catalog.queue.pop_front()
            } else {
                checkpoint.queue.pop_front()
            };
            let Some((url, depth)) = next else {
                break;
            };
            if checkpoint.remaining_body_bytes == 0 {
                return mark(&self.state, job, "completed", Some("body_budget"));
            }
            let mut previous = if document {
                None
            } else {
                checkpoint
                    .baseline_job_id
                    .as_deref()
                    .map(|baseline_id| cached_page(&self.state, baseline_id, &url))
                    .transpose()?
                    .flatten()
            };
            let conditions = previous
                .as_ref()
                .filter(|saved| {
                    checkpoint.mode != CrawlMode::Recursive
                        || depth == checkpoint.max_depth
                        || saved.links.is_some()
                })
                .map(|saved| (&saved.final_url, &saved.validators));
            let attempts = checkpoint
                .attempts
                .remove(&url)
                .unwrap_or(0)
                .saturating_add(1);
            let mut record = json!({"url":url,"depth":depth,"attempts":attempts,
                "kind":if document {"discovery"} else {"page"}});
            let Some(response) = self
                .crawl_request(
                    job,
                    &mut checkpoint.remaining_body_bytes,
                    url.clone(),
                    &origin,
                    &robots,
                    conditions,
                    deadline,
                )
                .await?
            else {
                return mark(&self.state, job, "paused", Some("time_budget"));
            };
            let exhausted = checkpoint.remaining_body_bytes == 0;
            let truncated_by_budget =
                exhausted && response.as_ref().is_ok_and(|page| page.truncated);
            if let Some((delay, reason)) = retryable(&response, attempts) {
                let until = retry_until(delay);
                cool_host(&self.state, &checkpoint.seed, until)?;
                let (queue, results) = if document {
                    (
                        &mut checkpoint.catalog.queue,
                        &mut checkpoint.catalog.results,
                    )
                } else {
                    (&mut checkpoint.queue, &mut checkpoint.results)
                };
                if retry_record(&mut record, attempts, &reason, response.as_ref().ok()) {
                    checkpoint.attempts.insert(url.clone(), attempts);
                    queue.push_front((url, depth));
                } else {
                    results.push(record);
                }
                let pending = checkpoint.results.len() < checkpoint.max_pages
                    && (!checkpoint.queue.is_empty()
                        || !checkpoint.catalog.queue.is_empty()
                            && checkpoint.seen.len() < checkpoint.max_pages);
                checkpoint.retry_until = pending.then_some(until);
                if exhausted && pending {
                    checkpoint.retry_until = None;
                    checkpoint_store(
                        &self.state,
                        job,
                        &checkpoint,
                        "completed",
                        Some("body_budget"),
                    )?;
                    return Ok(());
                }
                if pending && delay > 5 {
                    checkpoint_store(&self.state, job, &checkpoint, "paused", Some("retry_after"))?;
                    return Ok(());
                }
                if !checkpoint_store(&self.state, job, &checkpoint, "running", None)? {
                    return Ok(());
                }
                if pending {
                    let wake = Instant::now() + Duration::from_secs(delay + 1);
                    sleep_until(deadline.min(wake)).await;
                }
                continue;
            }
            checkpoint.retry_until = None;
            if document {
                match response {
                    Ok(page) => {
                        record_document(&mut checkpoint, &origin, depth, &page, &mut record)
                    }
                    Err(error) => {
                        record["status"] = json!("unavailable");
                        record["reason"] = json!(error.to_string());
                    }
                }
                checkpoint.catalog.results.push(record);
                if !checkpoint_store(&self.state, job, &checkpoint, "running", None)? {
                    return Ok(());
                }
                if truncated_by_budget {
                    return mark(&self.state, job, "completed", Some("body_budget"));
                }
                continue;
            }
            let mut cached = None;
            match response {
                Ok(page) => {
                    let canonical = net::dedup_url(page.url.clone()).to_string();
                    record["final_url"] = json!(page.url);
                    record["http_status"] = json!(page.status);
                    if !checkpoint.final_urls.insert(canonical) {
                        record["reason"] = json!("duplicate_final_url");
                    } else if page.status == 304 {
                        if let Some(mut saved) = previous.take().filter(|saved| {
                            page.conditional_request
                                && saved.final_url == page.url
                                && (checkpoint.mode != CrawlMode::Recursive
                                    || depth == checkpoint.max_depth
                                    || saved.links.is_some())
                        }) {
                            record["status"] = json!("ok");
                            record["change"] = json!("unchanged");
                            record["source_id"] = json!(saved.source_id);
                            record["sha256"] = json!(saved.sha256);
                            enqueue(
                                &mut checkpoint,
                                depth,
                                saved.links.iter().flatten().cloned(),
                            );
                            saved.validators = page.validators;
                            cached = Some(saved);
                        } else {
                            record["status"] = json!("unavailable");
                            record["reason"] = json!("unexpected_not_modified");
                        }
                    } else {
                        let Ok(reading) = timeout_at(deadline, self.read(&url, &page)).await else {
                            return mark(&self.state, job, "paused", Some("time_budget"));
                        };
                        let reading = reading?;
                        record["status"] = reading["status"].clone();
                        record["reason"] = reading["reason"].clone();
                        record["source_id"] = reading["source_id"].clone();
                        record["sha256"] = reading["sha256"].clone();
                        if reading["status"] == "ok" {
                            cached = CachedPage::from_reading(&page, &reading);
                            if let Some(old) = &previous {
                                record["previous_source_id"] = json!(old.source_id);
                            }
                            if checkpoint.baseline_job_id.is_some() {
                                record["change"] = json!(match (&cached, &previous) {
                                    (Some(current), Some(old))
                                        if current.sha256 == old.sha256
                                            && current.final_url == old.final_url =>
                                        "unchanged",
                                    (Some(_), Some(_)) => "changed",
                                    // A legacy baseline or incomplete crawl may lack a snapshot for the page.
                                    _ => "uncompared",
                                });
                            }
                            if checkpoint.mode == CrawlMode::Recursive
                                && depth < checkpoint.max_depth
                            {
                                let links = cached
                                    .as_ref()
                                    .and_then(|snapshot| snapshot.links.clone())
                                    .unwrap_or_else(|| content::links(&page));
                                enqueue(
                                    &mut checkpoint,
                                    depth,
                                    links.into_iter().filter(|target| target.origin() == origin),
                                );
                            }
                        }
                    }
                }
                Err(error) => {
                    record["status"] = json!("unavailable");
                    record["reason"] = json!(error.to_string());
                }
            }
            checkpoint.retry_until = None;
            checkpoint.results.push(record);
            if !commit_page(&self.state, job, &checkpoint, &url, cached.as_ref())? {
                return Ok(());
            }
            if truncated_by_budget {
                return mark(&self.state, job, "completed", Some("body_budget"));
            }
        }
        if checkpoint.mode != CrawlMode::Recursive && checkpoint.results.is_empty() {
            mark(&self.state, job, "failed", Some("no_eligible_urls"))
        } else {
            mark(&self.state, job, "completed", None)
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn crawl_request(
        &self,
        job: &str,
        remaining: &mut usize,
        url: Url,
        origin: &Origin,
        robots: &str,
        previous: Option<(&Url, &net::Validators)>,
        deadline: Instant,
    ) -> Result<Option<Result<net::Page>>> {
        if Instant::now() >= deadline {
            return Ok(None);
        }
        let mut db = store::open(&self.state)?;
        let host = url.host_str().context("missing_crawl_host")?.to_owned();
        let interval = db
            .query_row(
                "SELECT interval_ms FROM crawl_profiles WHERE host=?1",
                [&host],
                |row| row.get::<_, u32>(0),
            )
            .optional()?
            .unwrap_or(DEFAULT_INTERVAL_MS);
        let allowance = (*remaining).min(net::MAX_BODY);
        let mut reserved = allowance;
        *remaining -= reserved;
        // ponytail: debit a single page allowance ahead of the request. An interrupted
        // worker keeps that debit. A finer-grained ledger could refund unread bytes on exit.
        store_body_budget(&db, job, *remaining)?;
        let response = tokio::select! {
            biased;
            _ = sleep_until(deadline) => None,
            response = net::fetch_crawl(
                url, origin, robots, previous, &mut reserved, Duration::from_millis(interval.into()),
            ) => Some(response),
        };
        *remaining += reserved;
        let http = response
            .as_ref()
            .and_then(|response| response.as_ref().ok())
            .map(|page| page.status);
        let success = http.is_some_and(|code| (200..300).contains(&code) || code == 304);
        let tx = db.transaction()?;
        store_body_budget(&tx, job, *remaining)?;
        if response.is_some() || reserved != allowance {
            tx.execute("INSERT INTO crawl_profiles(host,attempts,failures,body_bytes,last_http_status,observed_at)
            VALUES (?1,1,?2,?3,?4,?5) ON CONFLICT(host) DO UPDATE SET attempts=attempts+1,
            failures=failures+excluded.failures, body_bytes=body_bytes+excluded.body_bytes,
            last_http_status=excluded.last_http_status,observed_at=excluded.observed_at",
            params![host,!success,(allowance-reserved) as i64,http,jiff::Timestamp::now().as_second()])?;
        }
        tx.commit()?;
        Ok(response)
    }
}

fn store_body_budget(db: &Connection, job: &str, remaining: usize) -> Result<()> {
    db.execute(
        "UPDATE crawls SET checkpoint=json_set(checkpoint, '$.remaining_body_bytes', ?2) WHERE id=?1",
        params![job, remaining as i64],
    )?;
    Ok(())
}

fn enqueue(checkpoint: &mut Checkpoint, depth: usize, links: impl Iterator<Item = Url>) {
    if checkpoint.mode != CrawlMode::Recursive || depth >= checkpoint.max_depth {
        return;
    }
    for target in links {
        // ponytail: cap discovery at 10脳 the page budget. Persist a separate frontier
        // if crawls grow beyond the current checkpoint budget.
        if checkpoint.seen.len() >= checkpoint.max_pages * 10 {
            break;
        }
        if checkpoint.seen.insert(target.to_string()) {
            checkpoint.queue.push_back((target, depth + 1));
        }
    }
}

fn record_document(
    checkpoint: &mut Checkpoint,
    origin: &Origin,
    depth: usize,
    page: &net::Page,
    record: &mut Value,
) {
    record["http_status"] = json!(page.status);
    if let Some(reason) = page.reason() {
        record["status"] = json!("unavailable");
        record["reason"] = json!(reason);
        return;
    }
    if page.truncated || page.status == 206 {
        record["status"] = json!("unavailable");
        record["reason"] = json!("incomplete_document");
        return;
    }
    let doc = content::link_document(page).filter(|doc| match checkpoint.mode {
        CrawlMode::Sitemap => doc.kind == "sitemap",
        CrawlMode::Feed => matches!(doc.kind, "rss" | "atom"),
        CrawlMode::Recursive => false,
    });
    let Some(doc) = doc else {
        record["status"] = json!("unavailable");
        record["reason"] = json!("unexpected_document_type");
        return;
    };
    let (mut pages, mut documents, mut outside, mut limited) = (0, 0, 0, 0);
    for entry in doc.entries {
        if entry.url.origin() != *origin {
            outside += 1;
            continue;
        }
        // Manifest URLs are explicit. Preserve query strings, including signatures and selectors.
        let target = entry.url;
        if entry.kind == "sitemap" {
            if checkpoint.catalog.seen.contains(&target) {
                continue;
            }
            if depth >= checkpoint.max_depth || checkpoint.catalog.seen.len() >= MAX_DOCUMENTS {
                limited += 1;
                continue;
            }
            checkpoint.catalog.seen.insert(target.clone());
            checkpoint.catalog.queue.push_back((target, depth + 1));
            documents += 1;
        } else {
            if checkpoint.catalog.seen.contains(&target)
                || checkpoint.seen.contains(target.as_str())
            {
                continue;
            }
            if checkpoint.seen.len() >= checkpoint.max_pages {
                limited += 1;
                continue;
            }
            checkpoint.seen.insert(target.to_string());
            checkpoint.queue.push_back((target, 0));
            pages += 1;
        }
    }
    record["status"] = json!("ok");
    record["document_kind"] = json!(doc.kind);
    record["added_pages"] = json!(pages);
    record["added_documents"] = json!(documents);
    record["skipped_off_origin"] = json!(outside);
    record["skipped_budget"] = json!(limited);
}

fn failure_records(checkpoint: &Checkpoint) -> impl Iterator<Item = &Value> {
    checkpoint
        .catalog
        .results
        .iter()
        .chain(&checkpoint.results)
        .filter(|item| item["status"] == "unavailable")
}

fn retryable(response: &Result<net::Page>, attempts: u8) -> Option<(u64, String)> {
    let backoff = if attempts <= 1 { 2 } else { 4 };
    match response {
        Ok(page) => match page.status {
            429 => Some((page.retry_after.unwrap_or(30), "rate_limited".into())),
            503 => Some((
                page.retry_after.unwrap_or(backoff),
                "service_unavailable".into(),
            )),
            code @ (408 | 500 | 502 | 504) => {
                Some((page.retry_after.unwrap_or(backoff), format!("http_{code}")))
            }
            _ => None,
        },
        Err(error) => {
            let reason = error.to_string();
            matches!(
                reason.as_str(),
                "timeout" | "network_error" | "dns_failed" | "body_error"
            )
            .then_some((backoff, reason))
        }
    }
}

fn retry_record(record: &mut Value, attempts: u8, reason: &str, page: Option<&net::Page>) -> bool {
    if attempts < MAX_ATTEMPTS {
        return true;
    }
    record["status"] = json!("unavailable");
    record["reason"] = json!("retry_exhausted");
    record["last_failure"] = json!(reason);
    record["http_status"] = json!(page.map(|page| page.status));
    record["dead_letter"] = json!(true);
    false
}

fn retry_until(seconds: u64) -> i64 {
    jiff::Timestamp::now()
        .as_second()
        .saturating_add(1)
        .saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX))
}

fn host_retry(state: &Path, url: &Url) -> Result<Option<i64>> {
    Ok(store::open(state)?
        .query_row(
            "SELECT retry_until FROM crawl_hosts WHERE host=?1",
            [url.host_str()],
            |row| row.get(0),
        )
        .optional()?)
}

fn cool_host(state: &Path, url: &Url, until: i64) -> Result<()> {
    store::open(state)?.execute(
        "INSERT INTO crawl_hosts VALUES (?1, ?2)
         ON CONFLICT(host) DO UPDATE SET retry_until=max(excluded.retry_until,retry_until)",
        params![url.host_str(), until],
    )?;
    Ok(())
}

fn cached_page(state: &Path, job: &str, url: &Url) -> Result<Option<CachedPage>> {
    store::open(state)?
        .query_row(
            "SELECT snapshot FROM crawl_pages WHERE job_id=?1 AND requested_url=?2",
            params![job, url.as_str()],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .map(|data| serde_json::from_str(&data).context("crawl_snapshot_invalid"))
        .transpose()
}

fn current_state(state: &Path, id: &str) -> Result<String> {
    Ok(
        store::open(state)?.query_row("SELECT state FROM crawls WHERE id=?1", [id], |row| {
            row.get(0)
        })?,
    )
}

fn row(state: &Path, id: &str) -> Result<Option<(String, Checkpoint, Option<String>)>> {
    let result = store::open(state)?
        .query_row(
            "SELECT state,checkpoint,note FROM crawls WHERE id=?1",
            [id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    result
        .map(|(status, checkpoint, note)| -> Result<_> {
            Ok((
                status,
                serde_json::from_str(&checkpoint).context("crawl_checkpoint_failed")?,
                note,
            ))
        })
        .transpose()
}

fn mark(state: &Path, id: &str, status: &str, note: Option<&str>) -> Result<()> {
    store::open(state)?.execute(
        "UPDATE crawls SET state=?2,note=?3 WHERE id=?1 AND state='running'",
        params![id, status, note],
    )?;
    Ok(())
}

fn pause_before_start(state: &Path, id: &str, note: &str) -> Result<()> {
    store::open(state)?.execute(
        "UPDATE crawls SET state='paused',note=?2 WHERE id=?1 AND state IN ('paused','running')",
        params![id, note],
    )?;
    Ok(())
}

fn checkpoint_store(
    state: &Path,
    id: &str,
    checkpoint: &Checkpoint,
    status: &str,
    note: Option<&str>,
) -> Result<bool> {
    Ok(store::open(state)?.execute(
        "UPDATE crawls SET checkpoint=?2,state=?3,note=?4 WHERE id=?1 AND state='running'",
        params![id, serde_json::to_string(checkpoint)?, status, note],
    )? != 0)
}

fn commit_page(
    state: &Path,
    id: &str,
    checkpoint: &Checkpoint,
    url: &Url,
    page: Option<&CachedPage>,
) -> Result<bool> {
    let mut db = store::open(state)?;
    let tx = db.transaction()?;
    if tx.execute(
        "UPDATE crawls SET checkpoint=?2 WHERE id=?1 AND state='running'",
        params![id, serde_json::to_string(checkpoint)?],
    )? == 0
    {
        return Ok(false);
    }
    if let Some(page) = page {
        tx.execute(
            "INSERT INTO crawl_pages(job_id, requested_url, snapshot) VALUES (?1, ?2, ?3)",
            params![id, url.as_str(), serde_json::to_string(page)?],
        )?;
    }
    tx.commit()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn crawl_deadline_preserves_the_frontier_and_unused_body_budget() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let url = "https://docs.example.com/";
        engine
            .call(
                "web_crawl",
                json!({"action":"profile","url":url,"interval_ms":5000}),
            )
            .await?;
        let launched = engine
            .call(
                "web_task",
                json!({
                    "request":format!("限时一秒爬取 {url}，最多三页，最多两层")
                }),
            )
            .await?;
        let job = launched["job_id"]
            .as_str()
            .context("crawl job did not start")?;
        for resume in [false, true] {
            if resume {
                engine
                    .call(
                        "web_task",
                        json!({"request":format!("限时两秒继续爬取 {job}")}),
                    )
                    .await?;
            }
            let stopped = tokio::time::timeout(Duration::from_secs(4), async {
                loop {
                    let status = engine.crawl_status(job, 0, 0)?;
                    if status["reason"] == "time_budget" {
                        break Ok::<_, anyhow::Error>(status);
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await??;
            assert_eq!(stopped["status"], "paused");
            assert_eq!(stopped["timeout_ms"], if resume { 2000 } else { 1000 });
            assert_eq!(stopped["max_pages"], 3);
            assert_eq!(stopped["max_depth"], 2);
            assert_eq!(stopped["processed"], 0);
            assert_eq!(stopped["pending"], 1);
            assert_eq!(stopped["remaining_body_bytes"], default_body_bytes());
        }
        let failures = engine
            .call("web_task", json!({"request":format!("查看爬取失败 {job}")}))
            .await?;
        assert_eq!(failures["count"], 0);
        Ok(())
    }

    #[tokio::test]
    async fn host_profile_persists_interval_without_resetting_observations() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let db = store::open(dir.path())?;
        db.execute("INSERT INTO crawl_profiles(host,attempts,failures,body_bytes,last_http_status) VALUES (?1,3,1,120,429)", ["docs.example.com"])?;
        let profile = engine
            .call(
                "web_crawl",
                json!({"action":"profile","url":"https://docs.example.com/a","interval_ms":1500}),
            )
            .await?;
        assert_eq!(profile["interval_ms"], 1500);
        assert_eq!(profile["attempts"], 3);
        assert_eq!(profile["body_bytes"], 120);
        let resume = Engine::new(dir.path().to_owned());
        let same_host = resume
            .call(
                "web_crawl",
                json!({"action":"profile","url":"https://docs.example.com/b"}),
            )
            .await?;
        assert_eq!(profile, same_host);
        assert!(
            resume
                .call(
                    "web_crawl",
                    json!({"action":"profile","url":"https://docs.example.com/","interval_ms":500})
                )
                .await
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn manifests_enforce_origin_depth_and_retry_budget() -> Result<()> {
        let seed = net::web_url("https://docs.example.com/site.xml")?;
        let origin = seed.origin();
        let mut checkpoint: Checkpoint = serde_json::from_value(json!({
            "seed":seed,"max_depth":1,"max_pages":2,"queue":[],"seen":[],
            "final_urls":[],"results":[],"mode":"sitemap"
        }))?;
        let mut page = net::Page {
            url: seed.clone(),
            status: 200,
            pdf: None,
            text: Some("<sitemapindex><sitemap><loc>/index.xml.gz</loc></sitemap>
                <sitemap><loc>https://elsewhere.example.com/sitemap.xml</loc></sitemap></sitemapindex>".into()),
            truncated: false,
            content_type: "application/xml".into(),
            retrieved_at: String::new(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Default::default(),
            conditional_request: false,
        };
        let mut record = json!({});
        record_document(&mut checkpoint, &origin, 0, &page, &mut record);
        assert_eq!(record["skipped_off_origin"], 1);
        let (index, depth) = checkpoint.catalog.queue.pop_front().unwrap();
        assert_eq!((index.path(), depth), ("/index.xml.gz", 1));
        page.text =
            Some("<sitemapindex><sitemap><loc>/too-deep.xml</loc></sitemap></sitemapindex>".into());
        record_document(&mut checkpoint, &origin, depth, &page, &mut record);
        assert_eq!(record["skipped_budget"], 1);
        assert!(checkpoint.catalog.queue.is_empty());
        checkpoint.mode = CrawlMode::Feed;
        page.text = Some(
            r#"<feed xmlns="http://www.w3.org/2005/Atom" xml:base="/notes/">
            <entry><link rel="self" href="metadata"/><link href="first?ref=feed"/></entry>
            <entry><link href="https://elsewhere.example.com/a"/></entry></feed>"#
                .into(),
        );
        record_document(&mut checkpoint, &origin, 0, &page, &mut record);
        assert_eq!(record["added_pages"], 1);
        assert_eq!(record["skipped_off_origin"], 1);
        assert_eq!(
            checkpoint.queue[0].0.as_str(),
            "https://docs.example.com/notes/first?ref=feed"
        );
        page.status = 429;
        page.retry_after = Some(90);
        let response = Ok(page);
        let (delay, reason) = retryable(&response, MAX_ATTEMPTS).unwrap();
        assert_eq!(delay, 90);
        let dir = tempfile::tempdir()?;
        let until = retry_until(delay);
        cool_host(dir.path(), &seed, until)?;
        cool_host(dir.path(), &seed, until - 50)?;
        assert_eq!(
            host_retry(dir.path(), &seed.join("/different")?)?,
            Some(until)
        );
        let mut record = json!({"attempts":MAX_ATTEMPTS});
        assert!(retry_record(
            &mut record,
            2,
            &reason,
            response.as_ref().ok()
        ));
        assert!(!retry_record(
            &mut record,
            MAX_ATTEMPTS,
            &reason,
            response.as_ref().ok()
        ));
        checkpoint.results.push(record);
        assert_eq!(
            failure_records(&checkpoint).next().unwrap()["last_failure"],
            "rate_limited"
        );
        Ok(())
    }

    #[tokio::test]
    async fn abandoned_worker_resumes_from_last_committed_page() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let seed = net::web_url("https://docs.example.com/")?;
        let next = seed.join("/next")?;
        let job = "1234567890abcdef1234567890abcdef";
        let checkpoint = Checkpoint {
            seed: seed.clone(),
            max_depth: 2,
            max_pages: 10,
            max_body_bytes: default_body_bytes(),
            remaining_body_bytes: default_body_bytes(),
            timeout_ms: None,
            retry_until: None,
            queue: VecDeque::from([(next.clone(), 1)]),
            final_urls: HashSet::from([seed.to_string()]),
            seen: HashSet::from([seed.to_string(), next.to_string()]),
            results: vec![json!({"url":seed,"status":"ok"})],
            baseline_job_id: None,
            mode: CrawlMode::Recursive,
            catalog: Catalog::default(),
            attempts: HashMap::new(),
        };
        let mut legacy = serde_json::to_value(&checkpoint)?;
        legacy.as_object_mut().unwrap().remove("baseline_job_id");
        legacy.as_object_mut().unwrap().remove("catalog");
        legacy.as_object_mut().unwrap().remove("mode");
        legacy.as_object_mut().unwrap().remove("attempts");
        legacy.as_object_mut().unwrap().remove("max_body_bytes");
        legacy.as_object_mut().unwrap().remove("timeout_ms");
        legacy
            .as_object_mut()
            .unwrap()
            .remove("remaining_body_bytes");
        store::open(&engine.state)?.execute(
            "INSERT INTO crawls VALUES (?1,'running',?2,NULL)",
            params![job, legacy.to_string()],
        )?;
        let first = lock(&engine.state, "job", job)?.unwrap();
        assert!(lock(&engine.state, "job", job)?.is_none());
        assert_eq!(engine.crawl_status(job, 0, 0)?["status"], "running");
        drop(first);
        let result = engine.crawl_status(job, 0, 0)?;
        assert_eq!(result["status"], "paused");
        assert_eq!(result["processed"], 1);
        assert_eq!(result["pending"], 1);
        assert_eq!(result["remaining_body_bytes"], default_body_bytes());
        assert_eq!(result["timeout_ms"], MAX_TIMEOUT_MS);
        let (_, saved, _) = row(&engine.state, job)?.unwrap();
        assert_eq!(saved.queue.front(), Some(&(next.clone(), 1)));
        assert!(!checkpoint_store(
            &engine.state,
            job,
            &saved,
            "running",
            None
        )?);
        let previous = CachedPage {
            final_url: next.clone(),
            validators: Default::default(),
            source_id: "snapshot".into(),
            sha256: "hash".into(),
            links: Some(vec![]),
        };
        assert!(!commit_page(
            &engine.state,
            job,
            &saved,
            &next,
            Some(&previous)
        )?);
        assert!(cached_page(&engine.state, job, &next)?.is_none());
        store::open(&engine.state)?
            .execute("UPDATE crawls SET state='running' WHERE id=?1", [job])?;
        assert!(commit_page(
            &engine.state,
            job,
            &saved,
            &next,
            Some(&previous)
        )?);
        assert_eq!(
            cached_page(&engine.state, job, &next)?.unwrap().source_id,
            "snapshot"
        );
        store_body_budget(&store::open(&engine.state)?, job, 0)?;
        let (_, resumed, _) = row(&engine.state, job)?.unwrap();
        assert_eq!(resumed.queue.front(), Some(&(next, 1)));
        engine
            .run_crawl(job, resumed, Instant::now() + Duration::from_secs(1))
            .await?;
        let exhausted = engine.crawl_status(job, 0, 0)?;
        assert_eq!(exhausted["remaining_body_bytes"], 0);
        assert_eq!(exhausted["reason"], "body_budget");
        assert_eq!(exhausted["processed"], 1);
        Ok(())
    }
}
