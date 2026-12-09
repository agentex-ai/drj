use crate::{
    Engine, content, evidence, health, host, net, reference, search, site, store, wire_slice,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    future::Future,
    time::Duration,
};
use tokio::{
    task::JoinSet,
    time::{Instant, timeout_at},
};
use url::Url;

pub(crate) const MAX_TIMEOUT_MS: u64 = 34_000;
const OFFICIAL_EVIDENCE_READY: &str = "research_official_evidence_ready";

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    #[default]
    Run,
    Start,
    Status,
    Pause,
    Resume,
    Cancel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchArgs {
    #[serde(default)]
    action: Action,
    job_id: Option<String>,
    query: Option<String>,
    locale: Option<String>,
    max_sources: Option<usize>,
    urls: Option<Vec<String>>,
    source_domain: Option<String>,
    browser_target_id: Option<String>,
    timeout_ms: Option<u64>,
    #[serde(default)]
    exhaustive: bool,
    #[serde(default)]
    trace: bool,
    #[serde(default)]
    synthesize: bool,
}

#[derive(Deserialize, Serialize)]
struct Request {
    query: String,
    locale: Option<String>,
    maximum: usize,
    urls: Option<Vec<Url>>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    source_domain: Option<String>,
    #[serde(default)]
    browser_target_id: Option<String>,
    #[serde(default)]
    compact_evidence: bool,
}

impl Request {
    fn deadline(&self) -> Instant {
        Instant::now() + Duration::from_millis(self.timeout_ms.unwrap_or(MAX_TIMEOUT_MS))
    }
}

#[derive(Deserialize, Serialize)]
struct Checkpoint {
    request: Request,
    discovery: Option<Discovery>,
}

#[derive(Deserialize, Serialize)]
struct Discovery {
    search_status: Value,
    search_attempts: Value,
    #[serde(default)]
    search_query: Option<String>,
    #[serde(default)]
    priority_sources: usize,
    urls: Vec<Url>,
    results: Vec<Option<Outcome>>,
    #[serde(default)]
    elapsed_ms: Vec<Option<u64>>,
    #[serde(default)]
    discovery_ms: Option<u64>,
    #[serde(default)]
    search_timing: Value,
}

#[derive(Deserialize, Serialize)]
enum Outcome {
    Evidence {
        site: String,
        sha256: String,
        coverage: usize,
        excerpts: Vec<Value>,
        #[serde(default)]
        complete_on_origin: bool,
        #[serde(default)]
        original_on_origin: bool,
    },
    Gap(Value),
}

impl Engine {
    pub(super) async fn research(&self, args: ResearchArgs) -> Result<Value> {
        let mut db = store::open(&self.state)?;
        let job = match args.action {
            Action::Run | Action::Start => {
                let mut checkpoint = Checkpoint {
                    request: args.request()?,
                    discovery: None,
                };
                if matches!(args.action, Action::Run) {
                    let deadline = checkpoint.request.deadline();
                    let stop_reason = self
                        .collect_research(
                            &mut db,
                            None,
                            &mut checkpoint,
                            deadline,
                            !args.synthesize && !args.exhaustive,
                            read_source,
                        )
                        .await?;
                    let mut output = checkpoint.result(stop_reason, args.trace, true)?;
                    if args.synthesize {
                        let summarized = if args.timeout_ms.is_none() {
                            Some(summarize(&mut output).await)
                        } else if Instant::now() < deadline {
                            timeout_at(deadline, summarize(&mut output)).await.ok()
                        } else {
                            None
                        };
                        match summarized {
                            Some(result) => result?,
                            None => {
                                output["synthesis"] =
                                    json!({"status":"unavailable","reason":"research_deadline"})
                            }
                        }
                    }
                    return Ok(output);
                }
                ensure!(
                    !args.synthesize,
                    "invalid_arguments: synthesize requires action=run"
                );
                let job = store::job_id()?;
                db.execute(
                    "INSERT INTO research_jobs VALUES (?1,'paused',?2,NULL)",
                    params![job, serde_json::to_string(&checkpoint)?],
                )?;
                self.start_research_worker(&db, &job)?;
                job
            }
            Action::Status | Action::Pause | Action::Resume | Action::Cancel => {
                let job = args.job()?;
                match args.action {
                    Action::Pause => {
                        mark(&db, &job, "paused", Some("requested"))?;
                    }
                    Action::Resume => self.start_research_worker(&db, &job)?,
                    Action::Cancel => {
                        db.execute(
                            "UPDATE research_jobs SET state='cancelled',note=NULL
                             WHERE id=?1 AND state IN ('paused','running')",
                            [&job],
                        )?;
                    }
                    _ => {}
                }
                job
            }
        };
        self.research_status(&db, &job, args.trace)
    }

    fn start_research_worker(&self, db: &Connection, job: &str) -> Result<()> {
        let Some(owner) = store::lock(&self.state, "research", job)? else {
            return Ok(());
        };
        let Some((status, mut checkpoint, _)) = row(db, job)? else {
            return Ok(());
        };
        if !matches!(status.as_str(), "paused" | "running")
            || db.execute(
                "UPDATE research_jobs SET state='running',note=NULL
                 WHERE id=?1 AND state IN ('paused','running')",
                [job],
            )? == 0
        {
            return Ok(());
        }
        let engine = self.clone();
        let job = job.to_owned();
        tokio::spawn(async move {
            let _owner = owner;
            let _ = health::measure(&engine.state, "research_worker", async {
                let mut db = store::open(&engine.state)?;
                let deadline = checkpoint.request.deadline();
                let result = engine
                    .collect_research(
                        &mut db,
                        Some(&job),
                        &mut checkpoint,
                        deadline,
                        false,
                        read_source,
                    )
                    .await;
                match result {
                    Ok(None) => mark(&db, &job, "completed", None)?,
                    Ok(Some(_)) => mark(&db, &job, "paused", Some("time_budget"))?,
                    Err(error) => mark(&db, &job, "paused", Some(&error.to_string()))?,
                }
                let (state, reason) = db.query_row(
                    "SELECT state,note FROM research_jobs WHERE id=?1",
                    [&job],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )?;
                Ok(json!({"status":state,"reason":reason}))
            })
            .await;
        });
        Ok(())
    }

    fn research_status(&self, db: &Connection, job: &str, trace: bool) -> Result<Value> {
        let Some((mut status, mut checkpoint, mut note)) = row(db, job)? else {
            return Ok(json!({"status":"unavailable","reason":"job_not_found","job_id":job}));
        };
        if status == "running"
            && let Some(_owner) = store::lock(&self.state, "research", job)?
        {
            mark(db, job, "paused", Some("host_stopped"))?;
            (status, checkpoint, note) = row(db, job)?.context("job_not_found")?;
        }
        if status == "paused" && store::lock(&self.state, "research", job)?.is_none() {
            note = Some("worker_stopping".into());
        }
        let discovery = checkpoint.discovery.as_ref();
        let mut result = checkpoint.result(None, trace, true)?;
        result["result_status"] = result["status"].take();
        result["status"] = json!(status);
        result["reason"] = json!(note);
        result["job_id"] = json!(job);
        result["total_sources"] = json!(discovery.map(|items| items.urls.len()));
        result["processed_sources"] =
            json!(discovery.map_or(0, |items| items.results.iter().flatten().count()));
        Ok(result)
    }

    async fn collect_research<F>(
        &self,
        db: &mut Connection,
        job: Option<&str>,
        checkpoint: &mut Checkpoint,
        deadline: Instant,
        allow_early: bool,
        read: impl Fn(Url, Option<String>, Option<String>) -> F,
    ) -> Result<Option<&'static str>>
    where
        F: Future<Output = Result<(net::Page, content::Reading)>> + Send + 'static,
    {
        if checkpoint.discovery.is_none() {
            if deadline <= Instant::now() {
                return Ok(Some("research_discovery_deadline"));
            }
            let Ok(discovery) =
                timeout_at(deadline, self.research_discovery(&checkpoint.request)).await
            else {
                return Ok(Some("research_discovery_deadline"));
            };
            checkpoint.discovery = Some(discovery?);
            if let Some(job) = job
                && !persist(db, job, checkpoint)?
            {
                return Ok(Some("research_stopped"));
            }
        }
        let terms = evidence::topic_terms(&checkpoint.request.query);
        let lookup = if allow_early && checkpoint.request.urls.is_none() {
            lookup_clauses(&checkpoint.request.query)
        } else {
            None
        };
        let focused = checkpoint.request.compact_evidence
            && lookup.as_ref().is_none_or(|clauses| clauses.len() == 1);
        let discovery = checkpoint.discovery.as_ref().unwrap();
        let mut pending = discovery
            .urls
            .iter()
            .zip(&discovery.results)
            .enumerate()
            .filter(|(_, (_, result))| result.is_none())
            .map(|(rank, (url, _))| (rank, url.clone()))
            .collect::<Vec<_>>()
            .into_iter();
        let mut tasks = JoinSet::new();
        let fetch_started = Instant::now();
        let hard_deadline = deadline.min(fetch_started + Duration::from_secs(24));
        let mut cutoff = hard_deadline;
        let mut draining = false;
        loop {
            while !draining && tasks.len() < 4 && cutoff > Instant::now() {
                let Some((rank, requested)) = pending.next() else {
                    break;
                };
                let result = read(
                    requested.clone(),
                    checkpoint.request.source_domain.clone(),
                    checkpoint.request.browser_target_id.clone(),
                );
                tasks.spawn(health::inherit(host::inherit(async move {
                    let started = Instant::now();
                    (rank, requested, result.await, started)
                })));
            }
            let finished = match tasks.try_join_next() {
                Some(finished) => Some(finished),
                None if cutoff <= Instant::now() => break,
                None => match timeout_at(cutoff, tasks.join_next()).await {
                    Ok(finished) => finished,
                    Err(_) => break,
                },
            };
            let Some(finished) = finished else {
                if draining && pending.len() != 0 {
                    break;
                }
                return Ok(None);
            };
            let (rank, requested, result, started) = finished?;
            // ponytail: at most ten sources per job. Store the small checkpoint together
            // with the snapshot. Split source outcomes into rows if source limits grow.
            let tx = db.transaction()?;
            let outcome =
                source_outcome(&tx, &terms, &checkpoint.request.query, &requested, result)?;
            let discovery = checkpoint.discovery.as_mut().unwrap();
            let official_enough = rank < discovery.priority_sources
                && lookup
                    .as_ref()
                    .is_some_and(|clauses| outcome.covers_lookup(clauses));
            discovery.results[rank] = Some(outcome);
            discovery.elapsed_ms.resize(discovery.urls.len(), None);
            discovery.elapsed_ms[rank] = Some(started.elapsed().as_millis() as u64);
            if let Some(job) = job
                && !persist(&tx, job, checkpoint)?
            {
                return Ok(Some("research_stopped"));
            }
            tx.commit()?;
            if tasks.is_empty() && pending.len() == 0 {
                return Ok(None);
            }
            if official_enough {
                return Ok(Some(OFFICIAL_EVIDENCE_READY));
            }
            if allow_early
                && !draining
                && cutoff == hard_deadline
                && let Some(floor) = checkpoint.collection_floor(&terms, focused)?
            {
                // ponytail: give in-flight reads one grace window. With strong
                // official coverage, leave queued supplemental sources pending.
                draining = floor.is_zero();
                cutoff = cutoff
                    .min((fetch_started + floor).max(Instant::now() + Duration::from_millis(400)));
            }
        }
        Ok(Some(if draining || cutoff < hard_deadline {
            "research_evidence_ready"
        } else {
            "research_deadline"
        }))
    }

    async fn research_discovery(&self, request: &Request) -> Result<Discovery> {
        let started = Instant::now();
        let (mut urls, search, search_query, priority_sources) = if let Some(urls) = &request.urls {
            (
                urls.clone(),
                json!({"status":"provided_urls","attempts":[]}),
                None,
                0,
            )
        } else {
            let scoped = |query: &str| {
                request.source_domain.as_deref().map_or_else(
                    || query.to_owned(),
                    |domain| format!("{query} site:{domain}"),
                )
            };
            let mut query = scoped(&discovery_query(&request.query));
            let original = scoped(&request.query);
            let mut search = self
                .search(&query, request.locale.as_deref(), 10, search::Category::Web)
                .await?;
            if query != original
                && search["results"].as_array().is_none_or(Vec::is_empty)
                && let Ok(result) = tokio::time::timeout(
                    Duration::from_secs(4),
                    self.search(
                        &original,
                        request.locale.as_deref(),
                        10,
                        search::Category::Web,
                    ),
                )
                .await
            {
                query = original;
                let mut original = result?;
                let mut attempts = search["attempts"].as_array().cloned().unwrap_or_default();
                if let Some(retry) = original["attempts"].as_array_mut() {
                    for attempt in retry.iter_mut() {
                        attempt["query_variant"] = json!("original");
                    }
                    attempts.append(retry);
                }
                original["attempts"] = json!(attempts);
                search = original;
            }
            let mut hits = search["results"]
                .as_array()
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            let official_rank = |hit: &Value| {
                hit["sources"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|source| {
                        source["provider"]
                            .as_str()?
                            .ends_with("_docs")
                            .then(|| source["rank"].as_u64())
                            .flatten()
                    })
                    .min()
                    .unwrap_or(u64::MAX)
            };
            hits.sort_by_key(|hit| official_rank(hit));
            let mut ranked_sites = HashMap::new();
            let mut priority_sources = 0;
            let urls = hits
                .into_iter()
                .filter_map(|hit| {
                    let url = net::web_url(hit["url"].as_str()?).ok()?;
                    if !net::in_domain(&url, request.source_domain.as_deref()) {
                        return None;
                    }
                    let count = ranked_sites.entry(site(&url)).or_insert(0);
                    *count += 1;
                    if *count > 2 {
                        return None;
                    }
                    priority_sources += usize::from(official_rank(hit) != u64::MAX);
                    Some(url)
                })
                .collect();
            (urls, search, Some(query), priority_sources)
        };
        let mut visited = HashSet::new();
        urls.retain(|url| visited.insert(url.clone()));
        let results = (0..urls.len()).map(|_| None).collect();
        Ok(Discovery {
            search_status: search["status"].clone(),
            search_attempts: search["attempts"].clone(),
            search_timing: search["timing"].clone(),
            discovery_ms: Some(started.elapsed().as_millis() as u64),
            search_query,
            priority_sources,
            urls,
            results,
            elapsed_ms: Vec::new(),
        })
    }
}

async fn read_source(
    url: Url,
    domain: Option<String>,
    browser_target_id: Option<String>,
) -> Result<(net::Page, content::Reading)> {
    let mut page = if browser_target_id
        .as_deref()
        .is_some_and(|target_id| !target_id.trim().is_empty())
    {
        net::Page::browser_placeholder(url.clone())
    } else {
        net::fetch_research(url, domain.as_deref()).await?
    };
    let reading = content::read_with_host_target(&mut page, browser_target_id.as_deref()).await?;
    ensure!(
        net::in_domain(&page.url, domain.as_deref()),
        "research_outside_source_domain"
    );
    Ok((page, reading))
}

fn needs_broad_evidence(query: &str) -> bool {
    let words = search::title_key(query);
    let padded = format!(" {words} ");
    [
        "compare",
        "comparison",
        "difference",
        "differences",
        "versus",
        "vs",
        "alternatives",
        "tradeoffs",
        "trade offs",
        "best",
        "latest",
        "current",
        "recommend",
        "across sources",
        "multiple sources",
        "different sources",
        "conflicting",
        "pros and cons",
    ]
    .iter()
    .any(|word| padded.contains(&format!(" {word} ")))
        || [
            "区别",
            "差异",
            "对比",
            "比较",
            "各家",
            "多个来源",
            "不同来源",
            "多方",
            "冲突",
            "交叉",
            "优缺点",
            "推荐",
            "最新",
        ]
        .iter()
        .any(|word| query.contains(word))
}

fn lookup_clauses(query: &str) -> Option<Vec<HashSet<String>>> {
    if needs_broad_evidence(query) {
        return None;
    }
    let query = query.to_ascii_lowercase();
    let words = search::title_key(&query);
    if !["what ", "which "]
        .iter()
        .any(|prefix| words.starts_with(prefix))
        && !["什么是", "是什么", "哪些", "哪个"]
            .iter()
            .any(|marker| query.contains(marker))
    {
        return None;
    }
    // ponytail: split common lookup clauses. Chinese question words inside a
    // clause separate parts that each need evidence. Ambiguous requests use normal collection.
    let clauses = [
        " and ", " or ", " 和 ", "以及", "并且", "；", "哪些", "哪个",
    ]
    .into_iter()
    .fold(query, |text, separator| text.replace(separator, "\n"));
    let clauses = clauses
        .split('\n')
        .filter(|clause| !clause.trim().is_empty())
        .map(|clause| {
            let clause = clause.replace("什么是", " ").replace("是什么", " ");
            let topic = clause
                .split_whitespace()
                .filter(|word| {
                    !matches!(
                        *word,
                        "中文文档" | "英文文档" | "中文" | "英文" | "官方" | "官方文档"
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            search::terms(&topic)
                .into_iter()
                .map(lookup_word)
                .collect::<HashSet<_>>()
        })
        .collect::<Vec<_>>();
    ((1..=4).contains(&clauses.len()) && clauses.iter().all(|clause| !clause.is_empty()))
        .then_some(clauses)
}

fn lookup_word(word: String) -> String {
    match word.as_str() {
        "lockfile" | "lockfiles" => "lock".to_owned(),
        "shares" | "shared" | "sharing" => "share".to_owned(),
        _ => word,
    }
}

impl Outcome {
    fn covers_lookup(&self, clauses: &[HashSet<String>]) -> bool {
        let Self::Evidence {
            excerpts,
            complete_on_origin: true,
            ..
        } = self
        else {
            return false;
        };
        let passages = excerpts
            .iter()
            .filter_map(|excerpt| excerpt["text_span"].as_str())
            .map(|excerpt| {
                evidence::passage_terms(excerpt)
                    .into_iter()
                    .map(lookup_word)
                    .collect()
            })
            .collect::<Vec<HashSet<_>>>();
        clauses.iter().all(|clause| {
            passages
                .iter()
                .any(|visible| clause.intersection(visible).count() * 3 >= clause.len() * 2)
        })
    }
}

fn discovery_query(query: &str) -> String {
    if query.contains('"')
        || query.split_whitespace().any(|word| {
            word.starts_with('-') || word.starts_with("site:") || word.starts_with("filetype:")
        })
    {
        return query.to_owned();
    }
    let plain = query.trim_end_matches(['?', '？', '。']);
    let plain = ["是做什么的", "有什么区别", "是什么"]
        .iter()
        .find_map(|suffix| plain.strip_suffix(suffix))
        .unwrap_or(plain);
    // ponytail: keep the question and its evidence terms intact. Remove common
    // question words for source discovery, and use explicit sources for exact queries.
    let compact = plain
        .split_whitespace()
        .filter(|word| {
            let version_or_section = word.contains('.')
                && word
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
            (!evidence::topic_terms(word).is_empty()
                || version_or_section
                || matches!(*word, "C" | "R" | "Go"))
                && !matches!(*word, "的" | "和" | "中" | "如何")
        })
        .collect::<Vec<_>>()
        .join(" ");
    if compact.is_empty() {
        query.to_owned()
    } else {
        compact
    }
}

impl ResearchArgs {
    fn request(&self) -> Result<Request> {
        ensure!(
            self.job_id.is_none(),
            "invalid_arguments: job_id requires a job action"
        );
        let query = self.query.as_deref().unwrap_or_default().trim();
        ensure!(
            !evidence::topic_terms(query).is_empty()
                && query.chars().count() <= 500
                && !query.chars().any(char::is_control),
            "invalid_arguments: query must contain searchable text of at most 500 characters"
        );
        let maximum = self.max_sources.unwrap_or(6);
        ensure!(
            (1..=6).contains(&maximum),
            "invalid_arguments: max_sources must be 1–6"
        );
        ensure!(
            self.timeout_ms
                .is_none_or(|ms| (1_000..=MAX_TIMEOUT_MS).contains(&ms)),
            "invalid_arguments: timeout_ms must be 1000–{MAX_TIMEOUT_MS}"
        );
        if let Some(target_id) = self.browser_target_id.as_deref() {
            ensure!(
                !target_id.trim().is_empty()
                    && target_id == target_id.trim()
                    && target_id.len() <= 128
                    && !target_id.bytes().any(|byte| matches!(byte, b'\r' | b'\n')),
                "invalid_arguments: browser_target_id is invalid"
            );
        }
        let domain = self
            .source_domain
            .as_deref()
            .map(net::source_domain)
            .transpose()?;
        ensure!(
            domain
                .as_ref()
                .is_none_or(|name| query.chars().count() + 6 + name.len() <= 500),
            "invalid_arguments: query too long for a domain-restricted search"
        );
        let urls = self
            .urls
            .as_ref()
            .map(|urls| {
                ensure!(
                    (1..=maximum).contains(&urls.len()),
                    "invalid_arguments: urls must contain 1 to max_sources public URLs"
                );
                urls.iter()
                    .map(|url| {
                        let url = net::web_url(url)?;
                        ensure!(
                            net::in_domain(&url, domain.as_deref()),
                            "invalid_arguments: URL falls outside source_domain"
                        );
                        Ok(url)
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        if urls.is_none() {
            search::market(query, self.locale.as_deref())?;
        }
        Ok(Request {
            query: query.to_owned(),
            maximum,
            locale: self.locale.clone(),
            urls,
            source_domain: domain,
            browser_target_id: self.browser_target_id.clone(),
            timeout_ms: self.timeout_ms,
            compact_evidence: !self.exhaustive && !self.synthesize && !needs_broad_evidence(query),
        })
    }

    fn job(&self) -> Result<String> {
        ensure!(
            self.query.is_none()
                && self.urls.is_none()
                && self.source_domain.is_none()
                && self.max_sources.is_none()
                && self.locale.is_none()
                && self.browser_target_id.is_none()
                && self.timeout_ms.is_none()
                && !self.exhaustive
                && !self.synthesize,
            "invalid_arguments: use job_id with a job action"
        );
        let id = self.job_id.as_deref().unwrap_or_default();
        store::validate_job_id(id)?;
        Ok(id.to_ascii_lowercase())
    }
}

async fn summarize(output: &mut Value) -> Result<()> {
    let excerpts = output["evidence"]
        .as_array()
        .into_iter()
        .flatten()
        .take(8)
        .enumerate()
        .map(|(index, excerpt)| {
            json!({"index":index + 1,"citation_url":excerpt["citation_url"],
            "text":excerpt["text_span"]})
        })
        .collect::<Vec<_>>();
    if excerpts.is_empty() {
        output["synthesis"] = json!({"status":"unavailable","reason":"no_evidence"});
        return Ok(());
    }
    let Some(response) = host::call(
        "model",
        json!({"query":output["query"],"evidence":excerpts}),
    )
    .await
    else {
        output["synthesis"] = json!({"status":"unavailable","reason":"host_model_unavailable"});
        return Ok(());
    };
    if let Some(claims) = response
        .result
        .as_ref()
        .and_then(|data| data["claims"].as_array())
        && claims.len() <= 4
    {
        let claims = claims
            .iter()
            .map(|claim| {
                let statement = claim["statement"].as_str()?.trim();
                let sources = claim["sources"].as_array()?;
                if statement.is_empty()
                    || statement.len() > 600
                    || !(1..=4).contains(&sources.len())
                {
                    return None;
                }
                let ids = sources
                    .iter()
                    .map(|id| {
                        id.as_u64()
                            .filter(|id| (1..=excerpts.len() as u64).contains(id))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(json!({"statement":statement,"evidence_indices":ids}))
            })
            .collect::<Option<Vec<_>>>();
        if let Some(claims) = claims {
            let mut synthesis = if claims.is_empty() {
                json!({"status":"unavailable","reason":"insufficient_evidence"})
            } else {
                json!({"status":"ok","kind":"model_synthesis","claims":claims})
            };
            synthesis["attempt"] = response.trace;
            if let Some(usage) = response
                .result
                .as_ref()
                .and_then(|data| data["usage"].as_object())
            {
                let counted = |field| usage.get(field).and_then(Value::as_u64);
                synthesis["usage"] = json!({"input_tokens":counted("input_tokens"),
                    "output_tokens":counted("output_tokens"),"total_tokens":counted("total_tokens")});
            }
            output["synthesis"] = synthesis;
            if serde_json::to_vec(output)?.len() <= 40 * 1024 {
                return Ok(());
            }
            output["synthesis"] = json!({"status":"unavailable","reason":"research_output_budget"});
            return Ok(());
        }
    }
    output["synthesis"] = json!({"status":"unavailable","reason":if response.result.is_some() {
        "host_invalid_response"
    } else { response.trace["status"].as_str().unwrap_or("host_unavailable") },"attempt":response.trace});
    Ok(())
}

fn source_outcome(
    db: &Connection,
    terms: &HashSet<String>,
    query: &str,
    requested: &Url,
    result: Result<(net::Page, content::Reading)>,
) -> Result<Outcome> {
    let (page, reading) = match result {
        Ok(result) => result,
        Err(error) => {
            return Ok(Outcome::Gap(
                json!({"url":requested,"reason":error.to_string()}),
            ));
        }
    };
    let Some(body) = reading.body.as_deref() else {
        return Ok(Outcome::Gap(
            json!({"url":page.url,"reason":reading.reason,"host_read":reading.host_trace}),
        ));
    };
    let passages = evidence::passages(body, terms, &[], 3);
    let mut spans = if terms.contains("javascript") {
        evidence::exact_call_examples(body, query)
    } else {
        Vec::new()
    };
    // An example already near the start of the highest-ranked passage keeps
    // its surrounding explanation. Multiple calls need separate excerpts.
    if let [example] = spans.as_slice()
        && passages.first().is_some_and(|passage| {
            passage.start <= example.start
                && passage.end >= example.end
                && body[passage.start..example.end].chars().take(401).count() <= 400
        })
    {
        spans.clear();
    }
    let example_count = spans.len();
    if terms.contains("wcag") && !passages.is_empty() {
        spans.extend(reference::wcag_criterion_excerpt(&page.url, body));
    }
    for passage in passages {
        if spans.len() == 3 {
            break;
        }
        if !spans
            .iter()
            .any(|span| passage.start < span.end && span.start < passage.end)
        {
            spans.push(passage);
        }
    }
    if spans.is_empty() {
        return Ok(Outcome::Gap(
            json!({"url":page.url,"reason":"no_relevant_passage"}),
        ));
    }
    let coverage = spans
        .iter()
        .flat_map(|span| evidence::passage_terms(&body[span.clone()]))
        .filter(|term| terms.contains(term))
        .collect::<HashSet<_>>()
        .len();
    let metadata = store::reading_metadata(requested, &page, &reading);
    let source = store::save_snapshot(db, body, &metadata)?;
    let excerpts = spans
        .into_iter()
        .enumerate()
        .map(|(index, span)| {
            let mut excerpt = json!({
                "source_id":source.id,"sha256":source.sha256,"citation_url":page.url,
                "title":wire_slice(&reading.title, 180, 240),"text_span":&body[span.clone()],
                "start_offset":span.start,"end_offset":span.end,"retrieved_at":page.retrieved_at
            });
            if let Some(location) = store::pdf_location(&metadata, span) {
                excerpt["pdf_location"] = location;
            }
            if index < example_count {
                excerpt["matches_example"] = json!(true);
            }
            excerpt
        })
        .collect();
    let original_on_origin =
        requested.origin() == page.url.origin() && reading.host_trace.is_none();
    Ok(Outcome::Evidence {
        site: site(&page.url),
        sha256: source.sha256,
        coverage,
        excerpts,
        complete_on_origin: original_on_origin && !page.truncated && !reading.truncated,
        original_on_origin,
    })
}

impl Checkpoint {
    fn collection_floor(&self, terms: &HashSet<String>, focused: bool) -> Result<Option<Duration>> {
        let Some(discovery) = &self.discovery else {
            return Ok(None);
        };
        let minimum = self.request.maximum.min(3);
        if self.request.urls.is_some()
            || discovery
                .results
                .iter()
                .take(discovery.priority_sources.max(2))
                .any(Option::is_none)
            || discovery
                .results
                .iter()
                .filter(|result| matches!(result, Some(Outcome::Evidence { .. })))
                .count()
                < minimum
        {
            return Ok(None);
        }
        let output = self.result(None, false, false)?;
        if output["selected_sources"].as_u64().unwrap_or(0) < minimum as u64
            || output["distinct_sites"].as_u64().unwrap_or(0) < self.request.maximum.min(2) as u64
        {
            return Ok(None);
        }
        let covered = output["evidence"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|excerpt| excerpt["text_span"].as_str())
            .flat_map(evidence::passage_terms)
            .filter(|term| terms.contains(term))
            .collect::<HashSet<_>>();
        if covered.len() < terms.len().div_ceil(2) {
            return Ok(None);
        }
        let leading_source = output["evidence"][0]["source_id"].as_str();
        let strong = focused
            && covered.len() * 3 >= terms.len() * 2
            && leading_source.is_some()
            && discovery.results.iter().take(discovery.priority_sources).flatten().any(|outcome| {
                matches!(outcome,
                    Outcome::Evidence { original_on_origin: true, excerpts, .. }
                    | Outcome::Evidence { complete_on_origin: true, excerpts, .. }
                    if excerpts.first().and_then(|excerpt| excerpt["source_id"].as_str()) == leading_source)
            });
        Ok(Some(if strong {
            Duration::ZERO
        } else {
            Duration::from_secs(4)
        }))
    }

    fn result(
        &self,
        stop_reason: Option<&str>,
        trace: bool,
        final_selection: bool,
    ) -> Result<Value> {
        let mut candidates = Vec::new();
        let mut gaps = Vec::new();
        let mut pending = 0;
        let mut count = 0;
        let mut search_status = &Value::Null;
        let mut search_attempts = &Value::Null;
        let mut search_query = None;
        let mut sources = Vec::new();
        let mut preferred = None;
        let terms = evidence::topic_terms(&self.request.query);
        if let Some(discovery) = &self.discovery {
            count = discovery.urls.len();
            search_status = &discovery.search_status;
            search_attempts = &discovery.search_attempts;
            search_query = discovery.search_query.as_deref();
            if (stop_reason == Some(OFFICIAL_EVIDENCE_READY)
                || final_selection && self.request.compact_evidence && self.request.urls.is_none())
                && let Some(clauses) = lookup_clauses(&self.request.query)
            {
                preferred = discovery
                    .results
                    .iter()
                    .take(discovery.priority_sources)
                    .position(|outcome| {
                        outcome
                            .as_ref()
                            .is_some_and(|outcome| outcome.covers_lookup(&clauses))
                    });
            }
            for (rank, result) in discovery.results.iter().enumerate() {
                match result {
                    Some(Outcome::Gap(gap)) => gaps.push(gap.clone()),
                    Some(Outcome::Evidence {
                        site,
                        sha256,
                        coverage,
                        excerpts,
                        complete_on_origin,
                        original_on_origin,
                    }) => {
                        // ponytail: a captured section of a long original can rank
                        // first. Ending collection early still requires a complete read.
                        let official = rank < discovery.priority_sources
                            && (*original_on_origin || *complete_on_origin)
                            && *coverage >= terms.len().clamp(1, 2);
                        candidates.push((
                            Reverse(*coverage),
                            rank,
                            official,
                            site,
                            sha256,
                            excerpts,
                        ));
                    }
                    None => pending += 1,
                }
                if trace {
                    let url = &discovery.urls[rank];
                    let (status, source_id, reason) = match result {
                        Some(Outcome::Evidence { excerpts, .. }) => (
                            "evidence",
                            excerpts
                                .first()
                                .and_then(|quote| quote["source_id"].as_str()),
                            None,
                        ),
                        Some(Outcome::Gap(gap)) => ("gap", None, gap["reason"].as_str()),
                        None => ("pending", None, None),
                    };
                    // ponytail: keep one small row per candidate. Long URLs stay
                    // verifiable by their full URL hash without crowding out quotes.
                    let ordinary_url = url.as_str().len() <= 512;
                    let mut item = json!({"rank":rank + 1,"status":status,
                        "url":ordinary_url.then(|| url.as_str()),
                        "elapsed_ms":discovery.elapsed_ms.get(rank).copied().flatten(),
                        "source_id":source_id,"reason":reason.map(|reason| wire_slice(reason, 128, 160))});
                    if !ordinary_url {
                        item["url_sha256"] = json!(store::hash(url.as_str().as_bytes()));
                    }
                    sources.push(item);
                }
            }
        }
        if let Some(reason) = stop_reason {
            gaps.push(json!({"reason":reason,"pending_sources":pending}));
        }
        let compact = self.request.compact_evidence
            && self.request.urls.is_none()
            && candidates.iter().any(|candidate| candidate.2);
        candidates.sort_by_key(|&(coverage, rank, official, _, _, excerpts)| {
            let matched_example = official
                && excerpts
                    .iter()
                    .any(|excerpt| excerpt["matches_example"] == true);
            (
                Some(rank) != preferred,
                compact && !official,
                !matched_example,
                coverage,
                rank,
            )
        });
        let mut selected = 0;
        let mut sites = HashMap::new();
        let mut hashes = HashSet::new();
        let mut quotes = HashSet::new();
        let mut covered = HashSet::new();
        let mut supplemental_omitted = 0;
        let mut evidence = Vec::new();
        let query = &self.request.query;
        let mut collection = json!({"candidate_count":count,"processed_sources":count-pending,
            "pending_sources":pending,"stop_reason":stop_reason,"timeout_ms":self.request.timeout_ms});
        if let Some(domain) = &self.request.source_domain {
            collection["source_domain"] = json!(domain);
        }
        if let Some(rank) = preferred {
            collection["official_source_rank"] = json!(rank + 1);
        }
        if trace {
            collection["sources"] = json!(sources);
            if let Some(discovery) = &self.discovery {
                collection["discovery_ms"] = json!(discovery.discovery_ms);
                collection["search_timing"] = discovery.search_timing.clone();
            }
        }
        let mut remaining = (38 * 1024_usize).saturating_sub(
            serde_json::to_vec(&gaps)?.len()
                + serde_json::to_vec(search_attempts)?.len()
                + serde_json::to_vec(&collection)?.len()
                + query.len() * 6
                + search_query.map_or(0, |value| value.len() * 6)
                + 768,
        );
        let seeded = self.request.urls.is_some();
        for (_, rank, official, site, sha256, excerpts) in candidates {
            if selected >= self.request.maximum {
                break;
            }
            if !seeded && sites.get(site).copied().unwrap_or(0) >= 2 || !hashes.insert(sha256) {
                continue;
            }
            let before = evidence.len();
            let mut limited = false;
            let supplemental = compact && (!official || preferred.is_some_and(|best| best != rank));
            // ponytail: keep one independent corroborating source while a lookup
            // is unresolved. Term overlap is only a proxy for redundant passages.
            let same_site = sites.contains_key(site);
            let require_new_term =
                final_selection && (preferred.is_some() || same_site || sites.len() >= 2);
            for excerpt in excerpts {
                let quote = excerpt["text_span"].as_str().unwrap_or_default();
                let matched = if compact {
                    evidence::passage_terms(quote)
                } else {
                    HashSet::new()
                };
                if supplemental {
                    let overlap = matched.intersection(&terms);
                    let weak_side_page = preferred.is_some()
                        && same_site
                        && overlap.clone().count() < terms.len().min(2);
                    if weak_side_page
                        || (require_new_term || evidence.len() > before)
                            && overlap.into_iter().all(|term| covered.contains(term))
                    {
                        supplemental_omitted += 1;
                        continue;
                    }
                }
                if !quotes.insert(quote.split_whitespace().collect::<Vec<_>>().join(" ")) {
                    continue;
                }
                let size = serde_json::to_vec(excerpt)?.len() + 1;
                if size > remaining {
                    limited = true;
                    break;
                }
                remaining -= size;
                evidence.push(excerpt);
                covered.extend(matched.into_iter().filter(|term| terms.contains(term)));
            }
            if evidence.len() > before {
                selected += 1;
                *sites.entry(site).or_default() += 1;
            }
            if limited {
                gaps.push(json!({"reason":"research_output_budget"}));
                break;
            }
        }
        if compact {
            collection["supplemental_excerpts_omitted"] = json!(supplemental_omitted);
        }
        let enough = if seeded {
            selected == count
        } else {
            preferred.is_some() || sites.len() >= 2
        };
        let status = if evidence.is_empty() {
            "unavailable"
        } else if !enough || pending != 0 || !gaps.is_empty() {
            "partial"
        } else {
            "ok"
        };
        Ok(
            json!({"status":status,"query":query,"evidence":evidence,"gaps":gaps,
            "selected_sources":selected,"distinct_sites":sites.len(),"search_status":search_status,
            "search_attempts":search_attempts,"search_query":search_query,
            "reason":stop_reason,"collection":collection}),
        )
    }
}

fn row(db: &Connection, job: &str) -> Result<Option<(String, Checkpoint, Option<String>)>> {
    db.query_row(
        "SELECT state,checkpoint,note FROM research_jobs WHERE id=?1",
        [job],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get(2)?,
            ))
        },
    )
    .optional()?
    .map(|(state, checkpoint, note)| {
        Ok((
            state,
            serde_json::from_str(&checkpoint).context("research_checkpoint_invalid")?,
            note,
        ))
    })
    .transpose()
}

fn mark(db: &Connection, job: &str, status: &str, note: Option<&str>) -> Result<()> {
    db.execute(
        "UPDATE research_jobs SET state=?2,note=?3 WHERE id=?1 AND state='running'",
        params![job, status, note],
    )?;
    Ok(())
}

fn persist(db: &Connection, job: &str, checkpoint: &Checkpoint) -> Result<bool> {
    Ok(db.execute(
        "UPDATE research_jobs SET checkpoint=?2 WHERE id=?1 AND state='running'",
        params![job, serde_json::to_string(checkpoint)?],
    )? != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn research_request_preserves_an_authorized_browser_target() -> Result<()> {
        let args: ResearchArgs = serde_json::from_value(json!({
            "query":"Cargo workspace",
            "browser_target_id":"tab-research"
        }))?;
        assert_eq!(
            args.request()?.browser_target_id.as_deref(),
            Some("tab-research")
        );
        Ok(())
    }

    #[test]
    fn chinese_lookup_requires_evidence_for_both_sides_of_the_question_word() {
        let clauses = lookup_clauses("Kubernetes 中文文档 ConfigMap 保存哪些配置数据？").unwrap();
        let evidence = |spans: &[&str]| Outcome::Evidence {
            site: "kubernetes.io".into(),
            sha256: String::new(),
            coverage: 0,
            excerpts: spans.iter().map(|span| json!({"text_span":span})).collect(),
            complete_on_origin: true,
            original_on_origin: true,
        };
        assert!(!evidence(&["ConfigMap 包含供 Pod 使用的配置数据。"]).covers_lookup(&clauses));
        assert!(!evidence(&["ConfigMap 保存非机密数据。"]).covers_lookup(&clauses));
        assert!(
            evidence(&[
                "ConfigMap 将非机密性的数据保存到键值对中。",
                "ConfigMap 可以保存系统中其他组件要使用的配置数据。",
            ])
            .covers_lookup(&clauses)
        );
    }

    #[tokio::test]
    async fn official_lookup_requires_original_evidence_for_each_clause() -> Result<()> {
        let query = "What is a Cargo workspace and which lockfile does it share?";
        let clauses = lookup_clauses(query).unwrap();
        assert!(lookup_clauses("What are the differences between two Cargo workspaces?").is_none());
        assert!(lookup_clauses("研究 Cargo workspace").is_none());
        let dir = tempfile::tempdir()?;
        let mut db = store::open(dir.path())?;
        let url = net::web_url("https://doc.rust-lang.org/cargo/reference/workspaces.html")?;
        let save = |body: &str, truncated| net::Page {
            url: url.clone(),
            status: 200,
            content_type: "text/plain".into(),
            text: Some(body.into()),
            truncated,
            pdf: None,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Default::default(),
            conditional_request: false,
        };
        let terms = search::terms(query);
        let paragraphs = "A Cargo workspace is a collection of packages managed together.\n\nAll workspace packages share a common Cargo.lock file.";
        for (page, covered) in [
            (
                save(
                    "A Cargo workspace is a collection of packages managed together.",
                    false,
                ),
                false,
            ),
            (save(paragraphs, true), false),
            (save(paragraphs, false), true),
        ] {
            let reading = content::read(&page).await?;
            let outcome = source_outcome(&db, &terms, query, &url, Ok((page, reading)))?;
            assert_eq!(outcome.covers_lookup(&clauses), covered);
        }
        let engine = Engine::new(dir.path().to_owned());
        let slow = net::web_url("https://example.org/slow")?;
        for allow_early in [true, false] {
            let mut checkpoint = Checkpoint {
                request: serde_json::from_value::<ResearchArgs>(json!({
                    "query":query,"max_sources":1
                }))?
                .request()?,
                discovery: Some(Discovery {
                    search_status: json!("ok"),
                    search_attempts: json!([]),
                    search_query: None,
                    priority_sources: 1,
                    urls: vec![url.clone(), slow.clone()],
                    results: vec![None, None],
                    elapsed_ms: Vec::new(),
                    discovery_ms: None,
                    search_timing: Value::Null,
                }),
            };
            let outcome = tokio::time::timeout(
                Duration::from_secs(2),
                engine.collect_research(
                    &mut db,
                    None,
                    &mut checkpoint,
                    Instant::now() + Duration::from_secs(5),
                    allow_early,
                    |destination, _, _| {
                        let mut page = save(paragraphs, false);
                        let slow = destination == slow;
                        page.url = destination;
                        async move {
                            if slow && allow_early {
                                std::future::pending::<()>().await;
                            }
                            let reading = content::read(&page).await?;
                            Ok((page, reading))
                        }
                    },
                ),
            )
            .await??;
            let output = checkpoint.result(outcome, true, true)?;
            if allow_early {
                assert_eq!(outcome, Some(OFFICIAL_EVIDENCE_READY));
                assert_eq!(output["collection"]["pending_sources"], 1);
                assert_eq!(output["collection"]["official_source_rank"], 1);
                let excerpt = &output["evidence"][0];
                assert_eq!(excerpt["citation_url"], url.as_str());
                assert_eq!(
                    store::evidence(
                        dir.path(),
                        excerpt["source_id"].as_str().unwrap(),
                        Some(excerpt["start_offset"].as_u64().unwrap() as usize),
                        excerpt["text_span"].as_str()
                    )?["verified"],
                    true
                );
            } else {
                assert_eq!(outcome, None);
                assert_eq!(output["collection"]["processed_sources"], 2);
            }
        }
        Ok(())
    }

    #[test]
    fn focused_research_prioritizes_official_excerpts_and_keeps_new_terms() -> Result<()> {
        let args = |exhaustive| {
            serde_json::from_value::<ResearchArgs>(json!({
                    "query":"Vue v-for key identity ordering","exhaustive":exhaustive
            }))?
            .request()
        };
        let evidence = |site: &str, coverage, spans: &[&str]| {
            Some(Outcome::Evidence {
                site: site.to_owned(),
                sha256: site.to_owned(),
                coverage,
                excerpts: spans.iter().map(|span| json!({"text_span":span})).collect(),
                complete_on_origin: false,
                original_on_origin: true,
            })
        };
        let mut checkpoint = Checkpoint {
            request: args(false)?,
            discovery: Some(Discovery {
                search_status: Value::Null,
                search_attempts: Value::Null,
                search_query: None,
                priority_sources: 1,
                urls: [
                    "https://vuejs.org/guide",
                    "https://example.org/tutorial",
                    "https://example.net/tutorial",
                ]
                .iter()
                .map(|url| net::web_url(url))
                .collect::<Result<_>>()?,
                results: vec![
                    evidence("vuejs.org", 3, &["Vue uses keys for `v-for`."]),
                    evidence(
                        "example.org",
                        5,
                        &[
                            "Set a key for every `v-for` item in Vue.",
                            "A key also works with `v-for` on a template.",
                            "A stable key protects item identity during ordering.",
                        ],
                    ),
                    evidence("example.net", 3, &["Use a key on a Vue `v-for` element."]),
                ],
                elapsed_ms: Vec::new(),
                discovery_ms: None,
                search_timing: Value::Null,
            }),
        };
        let basic = checkpoint.result(None, false, false)?;
        assert_eq!(basic["selected_sources"], 3);
        let output = checkpoint.result(None, false, true)?;
        assert_eq!(
            output["evidence"][0]["text_span"],
            "Vue uses keys for `v-for`."
        );
        assert_eq!(output["evidence"].as_array().unwrap().len(), 3);
        assert_eq!(
            output["evidence"][2]["text_span"],
            "A stable key protects item identity during ordering."
        );
        assert_eq!(output["collection"]["supplemental_excerpts_omitted"], 2);
        checkpoint.request = args(true)?;
        let output = checkpoint.result(None, false, true)?;
        assert_eq!(output["evidence"].as_array().unwrap().len(), 5);
        assert!(output["collection"]["supplemental_excerpts_omitted"].is_null());
        Ok(())
    }

    #[test]
    fn resolved_lookup_keeps_its_official_answer_over_same_site_glossary() -> Result<()> {
        let query = "MDN Fetch API 的 Request 和 Response 对象是什么？";
        let page = |sha256: &str, spans: &[&str]| {
            let excerpts = spans
                .iter()
                .map(|text| json!({"text_span":text}))
                .collect::<Vec<_>>();
            json!({"Evidence":{"site":"mozilla.org","sha256":sha256,"coverage":2,
                "excerpts":excerpts,"complete_on_origin":true}})
        };
        let checkpoint: Checkpoint = serde_json::from_value(json!({
            "request":{"query":query,"maximum":6,"compact_evidence":true},
            "discovery":{"search_status":null,"search_attempts":null,"priority_sources":2,
                "urls":["https://developer.mozilla.org/zh-CN/docs/Web/API/Fetch_API",
                        "https://developer.mozilla.org/zh-CN/docs/Glossary/Object"],
                "results":[page("a",&["Fetch API 使用 Request 对象接收请求，使用 Response 对象返回响应。"]),
                           page("b",&["对象由一组属性组成。","这篇文章由 MDN 社区翻译。"])]}
        }))?;
        assert_eq!(
            checkpoint.result(None, false, false)?["selected_sources"],
            2
        );
        let output = checkpoint.result(None, true, true)?;
        assert_eq!(output["status"], "ok");
        assert_eq!(output["selected_sources"], 1);
        assert_eq!(output["collection"]["official_source_rank"], 1);
        assert_eq!(output["collection"]["processed_sources"], 2);
        assert_eq!(output["collection"]["supplemental_excerpts_omitted"], 2);
        Ok(())
    }

    #[test]
    fn fast_research_waits_for_priority_sources_and_enough_distinct_evidence() -> Result<()> {
        let request = serde_json::from_value::<ResearchArgs>(json!({
            "query":"Cargo workspace lockfile","max_sources":2
        }))?
        .request()?;
        let terms = search::terms(&request.query);
        let evidence = |site: &str, text: &str, hash: &str| {
            Some(Outcome::Evidence {
                site: site.to_owned(),
                sha256: hash.to_owned(),
                coverage: 2,
                excerpts: vec![json!({"text_span":text})],
                complete_on_origin: true,
                original_on_origin: true,
            })
        };
        let mut checkpoint = Checkpoint {
            request,
            discovery: Some(Discovery {
                search_status: Value::Null,
                search_attempts: Value::Null,
                search_query: None,
                priority_sources: 4,
                urls: (0..5)
                    .map(|i| net::web_url(&format!("https://docs.example.com/{i}")))
                    .collect::<Result<_>>()?,
                results: vec![
                    evidence("site-one", "Cargo workspace shares a file.", "a"),
                    evidence("site-one", "The workspace shares a lockfile.", "b"),
                    Some(Outcome::Gap(json!({"reason":"timeout"}))),
                    None,
                    None,
                ],
                elapsed_ms: vec![Some(47), Some(90), Some(75), None, None],
                discovery_ms: None,
                search_timing: Value::Null,
            }),
        };
        assert_eq!(checkpoint.collection_floor(&terms, true)?, None);
        checkpoint.discovery.as_mut().unwrap().results[3] =
            evidence("site-two", "The workspace shares a lockfile.", "b");
        assert_eq!(checkpoint.collection_floor(&terms, true)?, None);
        checkpoint.discovery.as_mut().unwrap().results[1] =
            evidence("site-two", "Members share a lockfile.", "c");
        assert_eq!(
            checkpoint.collection_floor(&terms, true)?,
            Some(Duration::from_secs(4))
        );
        let output = checkpoint.result(Some("research_evidence_ready"), true, true)?;
        assert_eq!(output["status"], "partial");
        assert_eq!(output["selected_sources"], 2);
        assert_eq!(output["collection"]["processed_sources"], 4);
        assert_eq!(output["gaps"][1]["pending_sources"], 1);
        assert_eq!(output["collection"]["sources"][0]["elapsed_ms"], 47);
        assert_eq!(output["collection"]["sources"][2]["reason"], "timeout");
        assert_eq!(output["collection"]["sources"][4]["status"], "pending");
        checkpoint.request.maximum = 6;
        assert_eq!(
            checkpoint.collection_floor(&terms, false)?,
            Some(Duration::from_secs(4))
        );
        Ok(())
    }

    #[tokio::test]
    async fn strong_catalog_evidence_finishes_without_starting_queued_sources() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let mut db = store::open(dir.path())?;
        let source = |id: &str, site: &str, quote: &str| {
            json!({"Evidence":{"site":site,"sha256":id,"coverage":4,"original_on_origin":true,
                "excerpts":[{"source_id":id,"text_span":quote}]}})
        };
        let mut checkpoint: Checkpoint = serde_json::from_value(json!({
            "request":{"query":"Cargo workspace member profile","maximum":6,"compact_evidence":true},
            "discovery":{"search_status":null,"search_attempts":null,"priority_sources":1,
                "urls":["https://docs.example.com/a","https://example.net/b","https://example.org/c",
                        "https://example.org/d","https://example.org/e","https://example.org/f",
                        "https://example.org/g"],
                "results":[source("official","example.com","Cargo workspace member profiles can be shared."),
                           source("peer","example.net","The Cargo workspace can contain a member package."),
                           null,null,null,null,null]}
        }))?;
        let started = std::cell::Cell::new(0);
        let reason = tokio::time::timeout(
            Duration::from_secs(2),
            engine.collect_research(
                &mut db,
                None,
                &mut checkpoint,
                Instant::now() + Duration::from_secs(8),
                true,
                |url, _, _| {
                    started.set(started.get() + 1);
                    async move {
                        if url.path() != "/c" {
                            std::future::pending::<()>().await;
                        }
                        let page = net::Page {
                            url,
                            status: 200,
                            content_type: "text/plain".into(),
                            text: Some(
                                "Configure a Cargo workspace profile for member packages.".into(),
                            ),
                            pdf: None,
                            truncated: false,
                            retrieved_at: String::new(),
                            retry_after: None,
                            redirects: Vec::new(),
                            validators: Default::default(),
                            conditional_request: false,
                        };
                        let reading = content::read(&page).await?;
                        Ok((page, reading))
                    }
                },
            ),
        )
        .await??;
        assert_eq!(reason, Some("research_evidence_ready"));
        let output = checkpoint.result(reason, true, false)?;
        assert_eq!(output["selected_sources"], 3);
        assert_eq!(output["collection"]["pending_sources"], 4);
        assert_eq!(started.get(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn expired_budget_stops_discovery_and_preserves_completed_sources() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let mut db = store::open(dir.path())?;
        let request = serde_json::from_value::<ResearchArgs>(json!({
            "query":"cargo workspace","urls":["https://example.com/one","https://example.com/two"],"timeout_ms":1000
        }))?.request()?;
        let mut checkpoint = Checkpoint {
            request,
            discovery: None,
        };
        let expired = Instant::now();
        assert_eq!(
            engine
                .collect_research(&mut db, None, &mut checkpoint, expired, false, read_source)
                .await?,
            Some("research_discovery_deadline")
        );
        let mut discovery = engine.research_discovery(&checkpoint.request).await?;
        discovery.results[0] = Some(Outcome::Evidence {
            site: "example.com".into(),
            sha256: "a".into(),
            coverage: 2,
            excerpts: vec![
                json!({"source_id":"completed","text_span":"Cargo workspace definition"}),
            ],
            complete_on_origin: true,
            original_on_origin: true,
        });
        checkpoint.discovery = Some(discovery);
        let reason = engine
            .collect_research(&mut db, None, &mut checkpoint, expired, false, read_source)
            .await?;
        let output = checkpoint.result(reason, true, true)?;
        assert_eq!(output["status"], "partial");
        assert_eq!(output["reason"], "research_deadline");
        assert_eq!(output["evidence"][0]["source_id"], "completed");
        assert_eq!(output["collection"]["sources"][1]["status"], "pending");
        assert!(
            engine
                .call(
                    "web_research",
                    json!({"query":"cargo workspace", "timeout_ms":999})
                )
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn restart_keeps_completed_sources_and_cancel_blocks_late_evidence() -> Result<()> {
        assert_eq!(
            discovery_query("What is a Cargo workspace?"),
            "Cargo workspace"
        );
        assert_eq!(
            discovery_query(r#"site:example.org "C API""#),
            r#"site:example.org "C API""#
        );
        assert_eq!(
            discovery_query("WCAG 2.2 的 1.4.4 Resize Text？"),
            "WCAG 2.2 1.4.4 Resize Text"
        );
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let mut db = store::open(dir.path())?;
        let job = store::job_id()?;
        let request = serde_json::from_value::<ResearchArgs>(json!({
            "query":"cargo workspace","urls":["https://example.com/cargo","https://example.org/cargo"]
        }))?.request()?;
        let url = request.urls.as_ref().unwrap()[0].clone();
        let mut checkpoint = Checkpoint {
            discovery: Some(engine.research_discovery(&request).await?),
            request,
        };
        let mut legacy = serde_json::to_value(&checkpoint)?;
        let discovery = legacy["discovery"].as_object_mut().unwrap();
        discovery.remove("search_query");
        discovery.remove("elapsed_ms");
        legacy["request"]
            .as_object_mut()
            .unwrap()
            .remove("timeout_ms");
        db.execute(
            "INSERT INTO research_jobs VALUES (?1,'running',?2,NULL)",
            params![job, legacy.to_string()],
        )?;
        let page = |text: &str| net::Page {
            url: url.clone(),
            status: 200,
            text: Some(text.into()),
            truncated: false,
            content_type: "text/plain".into(),
            retrieved_at: "2026-12-04T00:00:00Z".into(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Default::default(),
            pdf: None,
            conditional_request: false,
        };
        let first_page = page("A Cargo workspace makes multiple packages share a single lockfile.");
        let reading = content::read(&first_page).await?;
        let tx = db.transaction()?;
        let terms = search::terms(&checkpoint.request.query);
        let first = source_outcome(
            &tx,
            &terms,
            &checkpoint.request.query,
            &url,
            Ok((first_page, reading)),
        )?;
        checkpoint.discovery.as_mut().unwrap().results[0] = Some(first);
        assert!(persist(&tx, &job, &checkpoint)?);
        tx.commit()?;
        let status = engine.research_status(&db, &job, true)?;
        assert_eq!(
            status["collection"]["sources"][0]["elapsed_ms"],
            Value::Null
        );
        assert_eq!(status["status"], "paused");
        assert_eq!(status["reason"], "host_stopped");
        assert_eq!(status["processed_sources"], 1);
        assert_eq!(status["result_status"], "partial");
        let excerpt = &status["evidence"][0];
        assert_eq!(
            store::evidence(
                dir.path(),
                excerpt["source_id"].as_str().unwrap(),
                Some(excerpt["start_offset"].as_u64().unwrap() as usize),
                excerpt["text_span"].as_str()
            )?["verified"],
            true
        );
        engine
            .research(serde_json::from_value(
                json!({"action":"cancel","job_id":job}),
            )?)
            .await?;
        let page = page("A Cargo workspace can also configure shared dependencies.");
        let reading = content::read(&page).await?;
        let tx = db.transaction()?;
        let late = source_outcome(
            &tx,
            &terms,
            &checkpoint.request.query,
            &url,
            Ok((page, reading)),
        )?;
        let Outcome::Evidence { excerpts, .. } = &late else {
            panic!("expected evidence");
        };
        let late_id = excerpts[0]["source_id"].as_str().unwrap().to_owned();
        checkpoint.discovery.as_mut().unwrap().results[1] = Some(late);
        assert!(!persist(&tx, &job, &checkpoint)?);
        drop(tx);
        assert!(store::load(&db, &late_id)?.is_none());
        let cancelled = engine.research_status(&db, &job, false)?;
        assert_eq!(cancelled["status"], "cancelled");
        assert_eq!(cancelled["processed_sources"], 1);
        Ok(())
    }
}
