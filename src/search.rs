use crate::{Engine, content, health, host, net, reference};
use anyhow::{Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    future::{Future, poll_fn},
    pin::Pin,
    task::Poll,
    time::{Duration, Instant},
};
use tokio::{
    task::JoinSet,
    time::{Instant as Deadline, timeout_at},
};
use url::Url;

pub(crate) type Hit = (Url, String, String);
type SearchAttempt = (Value, Vec<Hit>);
type SearchSources = (&'static str, Vec<Value>, Vec<(&'static str, Vec<Hit>)>);
pub type Cache = HashMap<(String, String, usize, Category), (Instant, Value)>;

#[derive(Clone, Copy, Default, Deserialize, Serialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    #[default]
    Web,
    News,
    Academic,
    Images,
    Videos,
    Social,
}

impl Engine {
    pub(super) async fn search(
        &self,
        input: &str,
        locale: Option<&str>,
        limit: usize,
        category: Category,
    ) -> Result<Value> {
        let started = Instant::now();
        let query = input.trim();
        ensure!(
            !query.is_empty()
                && query.chars().count() <= 500
                && !query.chars().any(char::is_control),
            "invalid_arguments: enter 1–500 characters of search text"
        );
        let market = market(query, locale)?;
        let (language, region) = market.split_once('-').unwrap();
        let key = (query.to_owned(), market.clone(), limit, category);
        // A later background job or host scope can lack the authorization that
        // produced a peer result. Keep the shared cache for built-in searches.
        let cacheable = category != Category::Web || !host::active();
        if cacheable
            && let Some((_, value)) = self
                .searches
                .lock()
                .await
                .get(&key)
                .filter(|(time, _)| time.elapsed() < Duration::from_secs(300))
        {
            health::cache_hit();
            let mut result = value.clone();
            result["cache_hit"] = json!(true);
            result["timing"] = json!({"total_ms":started.elapsed().as_millis()});
            return Ok(result);
        }
        let scope = query.split_ascii_whitespace().rev().find_map(|word| {
            word.strip_prefix("site:").and_then(|domain| {
                net::source_domain(domain)
                    .ok()
                    .filter(|name| name == domain)
            })
        });
        let keyword_query = scope
            .as_deref()
            .and_then(|domain| query.strip_suffix(&format!(" site:{domain}")))
            .unwrap_or(query);
        let terms = terms(keyword_query);
        let mut host_capability = Value::Null;
        let mut host_details = serde_json::Map::new();
        let mut hit_metadata = HashMap::new();
        let mut host_ms = None;
        let sources_started = Instant::now();
        let (coverage, attempts, mut pools) = match category {
            Category::Web => {
                let (built_in, peer) = tokio::join!(
                    self.web_sources(query, language, region, limit, &terms, scope.as_deref()),
                    async {
                        let started = Instant::now();
                        let result = host::call(
                            "search",
                            json!({"query":query,"locale":market,"limit":limit}),
                        )
                        .await;
                        if result.is_some() {
                            host_ms = Some(started.elapsed().as_millis());
                        }
                        result
                    }
                );
                let (coverage, mut attempts, mut pools) = built_in?;
                if let Some(mut peer) = peer {
                    if let Some(data) = &peer.result {
                        if let Some(metadata) = public_metadata(&data["public_metadata"], 1_024) {
                            host_details.insert("public_metadata".into(), metadata.clone());
                        }
                        if let Some(answer) = grounded_answer(data)
                            && answer["citations"].as_array().is_some_and(|citations| {
                                citations.iter().all(|citation| {
                                    citation["url"]
                                        .as_str()
                                        .and_then(|url| net::web_url(url).ok())
                                        .is_some_and(|url| net::in_domain(&url, scope.as_deref()))
                                })
                            })
                        {
                            host_details.insert("grounded_answer".into(), answer);
                        }
                    }
                    let hits = peer
                        .result
                        .as_ref()
                        .and_then(|data| data["results"].as_array())
                        .map(|items| {
                            items
                                .iter()
                                .take(limit)
                                .filter_map(|item| {
                                    let url = net::web_url(item["url"].as_str()?).ok()?;
                                    let title = item["title"].as_str()?.trim();
                                    (!title.is_empty()).then(|| {
                                        let url = net::dedup_url(url);
                                        if let Some(metadata) =
                                            public_metadata(&item["public_metadata"], 512)
                                        {
                                            hit_metadata
                                                .entry(url.to_string())
                                                .or_insert_with(|| metadata.clone());
                                        }
                                        (
                                            url,
                                            crate::slice(title, 0, 256).to_owned(),
                                            crate::slice(
                                                item["snippet"].as_str().unwrap_or_default(),
                                                0,
                                                580,
                                            )
                                            .to_owned(),
                                        )
                                    })
                                })
                                .collect::<Vec<_>>()
                        });
                    if let Some(hits) = hits.filter(|hits| !hits.is_empty()) {
                        pools.push(("host", hits));
                    } else if peer.result.is_some() && !host_details.contains_key("grounded_answer")
                    {
                        peer.trace["status"] = json!("empty");
                    }
                    host_capability = peer.trace["capability"].clone();
                    attempts.push(peer.trace);
                }
                (coverage, attempts, pools)
            }
            _ => {
                let fallback_query = if matches!(category, Category::Videos)
                    && !query.to_ascii_lowercase().contains("video")
                    && !query.contains("视频")
                {
                    format!("{query} video")
                } else {
                    query.to_owned()
                };
                let has_enough = |pools: &[(&'static str, Vec<Hit>)]| {
                    enough_hits(
                        pools
                            .iter()
                            .flat_map(|(_, hits)| hits)
                            .filter(|hit| net::in_domain(&hit.0, scope.as_deref())),
                        &terms,
                        limit,
                    )
                };
                let primary = self.focused_sources(category, query, language);
                tokio::pin!(primary);
                if let Ok(res) = tokio::time::timeout(Duration::from_millis(200), primary.as_mut()).await {
                    let (mut coverage, mut attempts, mut pools) = res?;
                    if !has_enough(&pools) {
                        let (fb_coverage, fb_attempts, fb_pools) = self
                            .web_sources(
                                &fallback_query,
                                language,
                                region,
                                limit,
                                &terms,
                                scope.as_deref(),
                            )
                            .await?;
                        attempts.extend(fb_attempts);
                        pools.extend(fb_pools);
                        coverage = fb_coverage;
                    }
                    (coverage, attempts, pools)
                } else {
                    let backup = self.web_sources(
                        &fallback_query,
                        language,
                        region,
                        limit,
                        &terms,
                        scope.as_deref(),
                    );
                    tokio::pin!(backup);
                    tokio::select! {
                        res = primary.as_mut() => {
                            let (mut coverage, mut attempts, mut pools) = res?;
                            if !has_enough(&pools) {
                                let (fb_coverage, fb_attempts, fb_pools) = backup.await?;
                                attempts.extend(fb_attempts);
                                pools.extend(fb_pools);
                                coverage = fb_coverage;
                            }
                            (coverage, attempts, pools)
                        }
                        fb = backup.as_mut() => {
                            let (fb_coverage, fb_attempts, fb_pools) = fb?;
                            if let Ok(Ok((p_coverage, mut p_attempts, mut p_pools))) =
                                tokio::time::timeout(Duration::from_millis(150), primary.as_mut()).await
                            {
                                let cov = if has_enough(&p_pools) { p_coverage } else { fb_coverage };
                                p_attempts.extend(fb_attempts);
                                p_pools.extend(fb_pools);
                                (cov, p_attempts, p_pools)
                            } else {
                                (fb_coverage, fb_attempts, fb_pools)
                            }
                        }
                    }
                }
            }
        };
        let sources_ms = sources_started.elapsed().as_millis();
        let merge_started = Instant::now();
        if let Some(domain) = scope.as_deref() {
            for (_, hits) in &mut pools {
                hits.retain(|(url, _, _)| net::in_domain(url, Some(domain)));
            }
        }
        let mut results = merge(pools, limit, keyword_query, &terms);
        if matches!(category, Category::Videos) {
            results.sort_by_key(|item| !item["url"].as_str().is_some_and(is_video_url));
        }
        if !host_capability.is_null() {
            for hit in &mut results {
                let metadata = hit["url"].as_str().and_then(|url| hit_metadata.get(url));
                for source in hit["sources"].as_array_mut().into_iter().flatten() {
                    if source["provider"] == "host" {
                        source["capability"] = host_capability.clone();
                        if let Some(metadata) = metadata {
                            source["public_metadata"] = metadata.clone();
                        }
                    }
                }
            }
        }
        let status = if results.is_empty() && !host_details.contains_key("grounded_answer") {
            if attempts
                .iter()
                .all(|attempt| matches!(attempt["status"].as_str(), Some("ok" | "empty")))
            {
                "no_results"
            } else {
                "unavailable"
            }
        } else if coverage == "encyclopedia"
            || results.is_empty()
            || attempts
                .iter()
                .any(|attempt| attempt["used"] != false && attempt["status"] != "ok")
        {
            "partial"
        } else {
            "ok"
        };
        let mut result = json!({"status":status,"query":query,"locale":market,"category":category,"coverage":coverage,
            "results":results,"attempts":attempts,"cache_hit":false});
        if !host_details.is_empty() {
            host_details.insert("capability".into(), host_capability);
            result["host_search"] = Value::Object(host_details);
        }
        result["timing"] = json!({"sources_ms":sources_ms,"host_ms":host_ms,
            "merge_ms":merge_started.elapsed().as_millis(),"total_ms":started.elapsed().as_millis()});
        if cacheable && !results.is_empty() {
            let mut cache = self.searches.lock().await;
            // ponytail: per-session cache; a bounded scan is enough for 32 queries.
            if cache.len() >= 32
                && let Some(key) = cache
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(key, _)| key.clone())
            {
                cache.remove(&key);
            }
            cache.insert(key, (Instant::now(), result.clone()));
        }
        Ok(result)
    }

    pub(super) async fn search_batch(
        &self,
        queries: Vec<String>,
        locale: Option<&str>,
        limit: usize,
        category: Category,
    ) -> Result<Value> {
        let started = Instant::now();
        ensure!(
            (1..=8).contains(&queries.len()),
            "invalid_arguments: provide 1–8 queries in queries"
        );
        let mut tasks = JoinSet::new();
        for (index, query) in queries.into_iter().enumerate() {
            let engine = self.clone();
            let locale = locale.map(str::to_owned);
            tasks.spawn(health::inherit(host::inherit(async move {
                let outcome = engine
                    .search(&query, locale.as_deref(), limit, category)
                    .await;
                (index, query, outcome)
            })));
        }
        let mut ordered = vec![Value::Null; tasks.len()];
        while let Some(joined) = tasks.join_next().await {
            let (index, query, outcome) = joined?;
            ordered[index] = match outcome {
                Ok(value) => value,
                Err(error) => json!({
                    "query": query,
                    "status": "error",
                    "error": error.to_string(),
                }),
            };
        }
        Ok(json!({
            "count": ordered.len(),
            "results": ordered,
            "timing": {
                "total_ms": started.elapsed().as_millis(),
            }
        }))
    }

    async fn web_sources(
        &self,
        query: &str,
        language: &str,
        region: &str,
        limit: usize,
        terms: &HashSet<String>,
        scope: Option<&str>,
    ) -> Result<SearchSources> {
        let bing = Url::parse_with_params(
            "https://www.bing.com/search",
            &[
                ("q", query),
                ("setlang", language),
                ("cc", region),
                ("count", "10"),
            ],
        )?;
        let reference = reference::request(query, language, region)?;
        let has_reference = reference.is_some();
        let mut sources: Vec<(&'static str, Url)> = Vec::new();
        if language == "zh" {
            let candidates = [
                ("bing", bing),
                (
                    "baidu_cn",
                    Url::parse_with_params(
                        "https://www.baidu.com/s",
                        &[("wd", query), ("rn", "10")],
                    )?,
                ),
                (
                    "sogou_cn",
                    Url::parse_with_params(
                        "https://www.sogou.com/web",
                        &[("query", query), ("num", "10")],
                    )?,
                ),
                (
                    "so360_cn",
                    Url::parse_with_params("https://www.so.com/s", &[("q", query)])?,
                ),
                (
                    "toutiao_cn",
                    Url::parse_with_params(
                        "https://so.toutiao.com/search",
                        &[("keyword", query), ("pd", "synthesis")],
                    )?,
                ),
            ];
            let names: Vec<&'static str> = candidates.iter().map(|(n, _)| *n).collect();
            let ordered = health::rank_providers(&self.state, &names);
            for name in ordered.into_iter().take(3) {
                if let Some((_, url)) = candidates.iter().find(|(n, _)| *n == name) {
                    sources.push((name, url.clone()));
                }
            }
        } else {
            sources.push(("bing", bing));
            let duck_market = format!("{region}-{language}");
            let duck = Url::parse_with_params(
                "https://html.duckduckgo.com/html/",
                &[("q", query), ("kl", duck_market.as_str())],
            )?;
            sources.push(("duckduckgo", duck));
        }
        if let Some(ref_source) = reference {
            sources.push(ref_source);
        }
        let mut providers = Vec::new();
        let mut pending = Vec::new();
        for (provider, url) in sources {
            providers.push(provider);
            let queued = Instant::now();
            pending.push(Some(Box::pin(async move {
                let queue_ms = queued.elapsed().as_millis();
                let (mut attempt, mut hits) = self
                    .search_attempt(provider, url, Duration::from_secs(8))
                    .await;
                if provider.ends_with("_docs") {
                    let rank_started = Instant::now();
                    hits = reference::rank(provider, query, hits);
                    attempt["timing"]["rank_ms"] = json!(rank_started.elapsed().as_millis());
                    if hits.is_empty() && attempt["status"] == "ok" {
                        attempt["status"] = json!("empty");
                    }
                }
                attempt["timing"]["queue_ms"] = json!(queue_ms);
                (attempt, hits)
            })));
        }
        let primary = collect_primary(pending, &providers, terms, limit, scope);
        let brave = Url::parse_with_params(
            "https://search.brave.com/search",
            &[("q", query), ("country", region), ("search_lang", language)],
        )?;
        let backup = self.search_attempt("brave_web", brave, Duration::from_secs(7));
        tokio::pin!(primary, backup);
        let (completed, backup_result, hedged) = delayed_backup(
            primary.as_mut(),
            backup.as_mut(),
            Duration::from_millis(if has_reference || language == "zh" { 1_200 } else { 600 }),
        )
        .await;
        let (mut attempts, mut pools): (Vec<_>, Vec<_>) = completed
            .into_iter()
            .zip(providers.iter().copied())
            .map(|((attempt, hits), provider)| (attempt, (provider, hits)))
            .unzip();
        let in_scope = |hit: &&Hit| net::in_domain(&hit.0, scope);
        let reference_available = pools.iter().any(|(provider, hits)| {
            provider.ends_with("_docs") && hits.iter().any(|hit| in_scope(&hit))
        });
        let early = attempts
            .iter()
            .any(|attempt| attempt["status"] == "search_cutoff");
        let relevant = |hit: &Hit| in_scope(&hit) && relevance(&hit.0, &hit.1, &hit.2, terms) > 0.0;
        let enough = enough_hits(
            pools.iter().flat_map(|(_, hits)| hits).filter(in_scope),
            terms,
            limit,
        );
        let has_secondary_hit = pools
            .iter()
            .skip(1)
            .any(|(_, hits)| hits.iter().any(|hit| in_scope(&hit)));
        let primary_count = pools
            .first()
            .map(|(_, hits)| hits.iter().filter(|hit| in_scope(hit)).count())
            .unwrap_or(0);
        if !reference_available
            && (!enough || (!has_secondary_hit && primary_count < limit.min(5)))
            && (!early || backup_result.is_some())
        {
            let (mut outcome, hits) = match backup_result {
                Some(result) => result,
                None => backup.await,
            };
            outcome["route"] = json!(if hedged { "hedged" } else { "fallback" });
            attempts.push(outcome);
            pools.push(("brave_web", hits));
        } else if hedged {
            let mut outcome = backup_result
                .map(|(trace, _)| trace)
                .unwrap_or_else(|| json!({"provider":"brave_web","status":"not_needed"}));
            outcome["route"] = json!("hedged");
            outcome["used"] = json!(false);
            attempts.push(outcome);
        }
        let coverage = if reference_available {
            "general_with_references"
        } else if !pools.iter().any(|(_, hits)| hits.iter().any(relevant)) {
            let wiki = wiki_search(&format!("{language}.wikipedia.org"), query, "0")?;
            let (outcome, hits) = self
                .search_attempt("mediawiki", wiki, Duration::from_secs(6))
                .await;
            attempts.push(outcome);
            pools.push(("mediawiki", hits));
            "encyclopedia"
        } else {
            "general"
        };
        Ok((coverage, attempts, pools))
    }

    async fn focused_sources(
        &self,
        category: Category,
        query: &str,
        language: &str,
    ) -> Result<SearchSources> {
        let budget = Duration::from_secs(8);
        match category {
            Category::News => {
                let news_budget = budget.min(Duration::from_secs(3));
                if language == "zh" {
                    let (
                        (kr_status, kr_hits),
                        (it_status, it_hits),
                        (sspai_status, sspai_hits),
                        (wiki_status, wiki_hits),
                        (bbc_status, bbc_hits),
                    ) = tokio::join!(
                        self.search_attempt("36kr_rss", Url::parse("https://36kr.com/feed")?, news_budget),
                        self.search_attempt("ithome_rss", Url::parse("https://www.ithome.com/rss/")?, news_budget),
                        self.search_attempt("sspai_rss", Url::parse("https://sspai.com/feed")?, news_budget),
                        self.search_attempt("wikinews", wiki_search("zh.wikinews.org", query, "0")?, news_budget),
                        self.search_attempt("bbc_rss", Url::parse("https://feeds.bbci.co.uk/zhongwen/simp/rss.xml")?, news_budget),
                    );
                    Ok((
                        "zh_news_feeds",
                        vec![kr_status, it_status, sspai_status, wiki_status, bbc_status],
                        vec![
                            ("36kr_rss", kr_hits),
                            ("ithome_rss", it_hits),
                            ("sspai_rss", sspai_hits),
                            ("wikinews", wiki_hits),
                            ("bbc_rss", bbc_hits),
                        ],
                    ))
                } else {
                    let ((wiki_status, wiki_hits), (bbc_status, bbc_hits), (ars_status, ars_hits)) =
                        tokio::join!(
                            self.search_attempt("wikinews", wiki_search("en.wikinews.org", query, "0")?, news_budget),
                            self.search_attempt("bbc_rss", Url::parse("https://feeds.bbci.co.uk/news/rss.xml")?, news_budget),
                            self.search_attempt("arstechnica_rss", Url::parse("https://feeds.arstechnica.com/arstechnica/index")?, news_budget),
                        );
                    Ok((
                        "news_feeds",
                        vec![wiki_status, bbc_status, ars_status],
                        vec![
                            ("wikinews", wiki_hits),
                            ("bbc_rss", bbc_hits),
                            ("arstechnica_rss", ars_hits),
                        ],
                    ))
                }
            }
            Category::Academic => {
                let acad_budget = budget.min(Duration::from_secs(3));
                let crossref_url = Url::parse_with_params(
                    "https://api.crossref.org/works",
                    &[
                        ("query.bibliographic", query),
                        ("rows", "10"),
                        ("select", "title,DOI,URL,container-title"),
                    ],
                )?;
                let openalex_url = Url::parse_with_params(
                    "https://api.openalex.org/works",
                    &[("search", query), ("per-page", "10")],
                )?;
                let arxiv_query = format!("all:{query}");
                let arxiv_url = Url::parse_with_params(
                    "https://export.arxiv.org/api/query",
                    &[
                        ("search_query", arxiv_query.as_str()),
                        ("start", "0"),
                        ("max_results", "10"),
                    ],
                )?;
                let ((cr_s, cr_h), (oa_s, oa_h), (ax_s, ax_h)) = tokio::join!(
                    self.search_attempt("crossref", crossref_url, acad_budget),
                    self.search_attempt("openalex", openalex_url, acad_budget),
                    self.search_attempt("arxiv", arxiv_url, acad_budget),
                );
                Ok((
                    "scholarly_metadata",
                    vec![cr_s, oa_s, ax_s],
                    vec![("crossref", cr_h), ("openalex", oa_h), ("arxiv", ax_h)],
                ))
            }
            Category::Images => {
                let url = wiki_search(
                    "commons.wikimedia.org",
                    &format!("{query} filetype:bitmap"),
                    "6",
                )?;
                let (attempt, hits) = self.search_attempt("commons", url, budget).await;
                Ok(("wikimedia_commons", vec![attempt], vec![("commons", hits)]))
            }
            Category::Videos => {
                let sepia_budget = budget.min(Duration::from_secs(3));
                let sepia_url = Url::parse_with_params(
                    "https://sepiasearch.org/api/v1/search/videos",
                    &[("search", query), ("count", "10")],
                )?;
                if language == "zh" {
                    let bili_url = Url::parse_with_params(
                        "https://api.bilibili.com/x/web-interface/search/type",
                        &[("search_type", "video"), ("keyword", query), ("page", "1")],
                    )?;
                    let ((bili_s, bili_h), (sepia_s, sepia_h)) = tokio::join!(
                        self.search_attempt("bilibili_video", bili_url, budget),
                        self.search_attempt("sepiasearch", sepia_url, sepia_budget),
                    );
                    Ok((
                        "video_search",
                        vec![bili_s, sepia_s],
                        vec![("bilibili_video", bili_h), ("sepiasearch", sepia_h)],
                    ))
                } else {
                    let (attempt, hits) = self
                        .search_attempt("sepiasearch", sepia_url, sepia_budget)
                        .await;
                    Ok(("peertube", vec![attempt], vec![("sepiasearch", hits)]))
                }
            }
            Category::Social => {
                let hn_url = Url::parse_with_params(
                    "https://hn.algolia.com/api/v1/search",
                    &[("query", query), ("tags", "story"), ("hitsPerPage", "10")],
                )?;
                let gh_url = Url::parse_with_params(
                    "https://api.github.com/search/repositories",
                    &[("q", query), ("sort", "stars"), ("per_page", "10")],
                )?;
                if language == "zh" {
                    let v2ex_url = Url::parse("https://www.v2ex.com/api/topics/hot.json")?;
                    let ((v2_s, v2_h), (gh_s, gh_h), (hn_s, hn_h)) = tokio::join!(
                        self.search_attempt("v2ex_hot", v2ex_url, budget),
                        self.search_attempt("github_repos", gh_url, budget),
                        self.search_attempt("hn_algolia", hn_url, budget),
                    );
                    Ok((
                        "zh_community",
                        vec![v2_s, gh_s, hn_s],
                        vec![("v2ex_hot", v2_h), ("github_repos", gh_h), ("hn_algolia", hn_h)],
                    ))
                } else {
                    let ((hn_s, hn_h), (gh_s, gh_h)) = tokio::join!(
                        self.search_attempt("hn_algolia", hn_url, budget),
                        self.search_attempt("github_repos", gh_url, budget),
                    );
                    Ok((
                        "community_discussions",
                        vec![hn_s, gh_s],
                        vec![("hn_algolia", hn_h), ("github_repos", gh_h)],
                    ))
                }
            }
            Category::Web => unreachable!(),
        }
    }

    async fn search_attempt(&self, name: &str, url: Url, budget: Duration) -> SearchAttempt {
        let started = Instant::now();
        let mut catalog = if name.ends_with("_docs") && url.query().is_none() {
            reference::CatalogCache::open(&self.state, &url).ok()
        } else {
            None
        };
        let cache_read_ms = catalog.as_ref().map(|_| started.elapsed().as_millis());
        if let Some(hits) = catalog.as_mut().and_then(reference::CatalogCache::fresh) {
            health::cache_hit();
            return (
                json!({"provider":name,"status":"ok","cache_status":"hit",
                "http_status":null,"elapsed_ms":started.elapsed().as_millis(),
                "timing":{"cache_read_ms":cache_read_ms,"total_ms":started.elapsed().as_millis()}}),
                hits,
            );
        }
        let read_started = Instant::now();
        let provider = if matches!(name, "mediawiki" | "wikinews") {
            format!("{name}:{}", url.host_str().unwrap_or_default())
        } else {
            name.into()
        };
        let now = jiff::Timestamp::now().as_second();
        let cooldown = health::cooldown(&self.state, &provider, now);
        let health_read_ms = read_started.elapsed().as_millis();
        if let Ok(Some((until, last_status))) = cooldown {
            return (
                json!({"provider":name,"status":"cooldown","last_status":last_status,
                "elapsed_ms":0,"retry_after_seconds":until.saturating_sub(now),
                "timing":{"cache_read_ms":cache_read_ms,"health_read_ms":health_read_ms,
                    "total_ms":started.elapsed().as_millis()}}),
                Vec::new(),
            );
        }
        let mut outcome = attempt(name, url, budget, catalog.as_mut()).await;
        let write_started = Instant::now();
        let _ = health::observe(
            &self.state,
            &provider,
            jiff::Timestamp::now().as_second(),
            &outcome.0,
        );
        outcome.0["timing"]["health_read_ms"] = json!(health_read_ms);
        if let Some(ms) = cache_read_ms {
            outcome.0["timing"]["cache_read_ms"] = json!(ms);
        }
        outcome.0["timing"]["health_write_ms"] = json!(write_started.elapsed().as_millis());
        outcome.0["timing"]["total_ms"] = json!(started.elapsed().as_millis());
        outcome
    }
}

async fn collect_primary(
    mut pending: Vec<Option<Pin<Box<impl Future<Output = SearchAttempt>>>>>,
    providers: &[&str],
    terms: &HashSet<String>,
    limit: usize,
    scope: Option<&str>,
) -> Vec<SearchAttempt> {
    let started = Deadline::now();
    let mut cutoff = None;
    let mut outcomes = vec![None; providers.len()];
    while pending.iter().any(Option::is_some) {
        // ponytail: poll the two or three provider futures in the caller so a
        // separate Tokio worker queue cannot delay individual HTTP requests.
        let next = poll_fn(|cx| {
            for (index, slot) in pending.iter_mut().enumerate() {
                if let Some(future) = slot
                    && let Poll::Ready(outcome) = future.as_mut().poll(cx)
                {
                    *slot = None;
                    return Poll::Ready((index, outcome));
                }
            }
            Poll::Pending
        });
        let (index, outcome) = if let Some(cutoff) = cutoff {
            let Ok(outcome) = timeout_at(cutoff, next).await else {
                break;
            };
            outcome
        } else {
            next.await
        };
        let in_scope = |hit: &&Hit| crate::net::in_domain(&hit.0, scope);
        let exact_reference = matches!(providers[index], "ietf_docs" | "iana_fields_docs")
            && outcome.1.iter().any(|hit| in_scope(&hit));
        outcomes[index] = Some(outcome);
        if cutoff.is_none()
            && (exact_reference
                || enough_hits(
                    outcomes
                        .iter()
                        .flatten()
                        .flat_map(|(_, hits)| hits)
                        .filter(in_scope),
                    terms,
                    limit,
                ))
        {
            // ponytail: fixed grace for strong title matches or a verified catalog
            // lookup. Recalibrate with trace data if more provider types are added.
            let waiting_reference = providers
                .iter()
                .enumerate()
                .any(|(i, p)| p.ends_with("_docs") && outcomes[i].is_none());
            let floor_ms = if waiting_reference { 1_200 } else { 280 };
            cutoff = Some(
                (started + Duration::from_millis(floor_ms))
                    .max(Deadline::now() + Duration::from_millis(80)),
            );
        }
    }
    outcomes
        .into_iter()
        .zip(providers)
        .map(|(outcome, provider)| {
            outcome.unwrap_or_else(|| {
                (
                    json!({"provider":provider,"status":"search_cutoff",
                    "elapsed_ms":started.elapsed().as_millis()}),
                    Vec::new(),
                )
            })
        })
        .collect()
}

fn is_video_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("youtube.com/watch")
        || lower.contains("youtu.be/")
        || lower.contains("bilibili.com/video/")
        || lower.contains("vimeo.com/")
        || lower.contains("peertube")
        || lower.contains("dailymotion.com/video")
        || lower.contains("twitch.tv/")
        || lower.contains("odysee.com/")
        || lower.contains("rumble.com/")
        || lower.contains("/w/")
        || lower.contains("/watch?")
        || lower.contains("/videos/")
        || lower.contains("/video/")
}

fn enough_hits<'a>(
    hits: impl Iterator<Item = &'a Hit>,
    terms: &HashSet<String>,
    limit: usize,
) -> bool {
    let threshold = if terms.len() == 1 { 1.25 } else { 2.0 };
    let mut seen = HashSet::new();
    hits.filter(|(url, title, _)| relevance(url, title, "", terms) >= threshold && seen.insert(url))
        .take(limit.min(3))
        .count()
        >= limit.min(3)
}

async fn delayed_backup<P, B>(
    mut primary: Pin<&mut impl Future<Output = P>>,
    backup: Pin<&mut impl Future<Output = B>>,
    delay: Duration,
) -> (P, Option<B>, bool) {
    if let Ok(result) = tokio::time::timeout(delay, primary.as_mut()).await {
        return (result, None, false);
    }
    tokio::select! {
        result = primary.as_mut() => (result, None, true),
        spare = backup => (primary.await, Some(spare), true),
    }
}

fn public_metadata(metadata: &Value, max_bytes: usize) -> Option<&Value> {
    (metadata.is_object() && serde_json::to_vec(metadata).ok()?.len() <= max_bytes)
        .then_some(metadata)
}

pub(crate) fn grounded_answer(response: &Value) -> Option<Value> {
    let answer = &response["grounded_answer"];
    let text = answer["text"].as_str()?;
    if text.trim().is_empty() || serde_json::to_vec(text).ok()?.len() > 4_096 {
        return None;
    }
    let mut citations = Vec::new();
    let mut remaining = 6_144;
    let mut clipped = false;
    for raw in answer["citations"].as_array()? {
        let Some(url) = raw["url"].as_str().filter(|url| net::web_url(url).is_ok()) else {
            continue;
        };
        let mut citation = json!({"url":url});
        if raw.get("start_offset").is_some() || raw.get("end_offset").is_some() {
            let (Some(start), Some(end)) =
                (raw["start_offset"].as_u64(), raw["end_offset"].as_u64())
            else {
                continue;
            };
            if start >= end
                || end > text.len() as u64
                || !text.is_char_boundary(start as usize)
                || !text.is_char_boundary(end as usize)
            {
                continue;
            }
            citation["start_offset"] = json!(start);
            citation["end_offset"] = json!(end);
        }
        if let Some(metadata) = public_metadata(&raw["public_metadata"], 512) {
            citation["public_metadata"] = metadata.clone();
        }
        let bytes = serde_json::to_vec(&citation).ok()?.len() + 1;
        if bytes > remaining || citations.len() == 8 {
            clipped = true;
            continue;
        }
        remaining -= bytes;
        citations.push(citation);
    }
    (!citations.is_empty()).then(|| {
        json!({"status":"provider_reported","text":text,
        "offset_unit":"utf8_bytes","citations":citations,"citations_truncated":clipped})
    })
}

async fn attempt(
    name: &str,
    url: Url,
    budget: Duration,
    catalog: Option<&mut reference::CatalogCache>,
) -> SearchAttempt {
    let start = Instant::now();
    let mut fetch_ms = None;
    let mut parse_ms = None;
    let mut cache_write_ms = None;
    let mut cache_status = catalog.as_ref().map(|_| "miss");
    let response = tokio::time::timeout(budget, async {
        let scope = name.ends_with("_docs").then(|| url.origin());
        let fetch = if let Some(cache) = &catalog {
            let previous = cache
                .previous
                .as_ref()
                .map(|entry| (&entry.target, &entry.validators));
            net::fetch_catalog(url.clone(), previous).await
        } else {
            net::fetch(url.clone(), scope.as_ref()).await
        };
        fetch_ms = Some(start.elapsed().as_millis());
        let mut page = fetch?;
        let mut catalog = catalog;
        if page.status == 304
            && let Some(cache) = catalog.as_deref_mut()
        {
            if let Some(entry) = cache.previous.take()
                && page.conditional_request
                && page.url == entry.target
                && let Some(validators) = page.validators.renewed(&entry.validators)
            {
                let write_started = Instant::now();
                let _ = cache.write(&page.url, &validators, &entry.hits);
                cache_write_ms = Some(write_started.elapsed().as_millis());
                cache_status = Some("revalidated");
                health::cache_hit();
                health::revalidated();
                return Ok((page, Some(entry.hits)));
            }
            if page.validators.catalog_ttl().is_none() {
                let _ = cache.write(&page.url, &page.validators, &[]);
            }
            let fetch = net::fetch_catalog(url, None).await;
            fetch_ms = Some(start.elapsed().as_millis());
            page = fetch?;
        }
        let parse_started = Instant::now();
        let raw = page.text.as_deref().unwrap_or_default();
        let hits = match name {
            _ if page.reason().is_some() || page.truncated => None,
            "brave_web" => Some(brave_hits(&page.url, raw).await),
            "bing" | "duckduckgo" | "baidu_cn" | "sogou_cn" | "so360_cn" | "toutiao_cn" => {
                Some(html_hits(name, &page.url, raw))
            }
            _ if name.ends_with("_docs") => reference::hits(name, &page),
            _ => catalog_hits(name, &page),
        };
        parse_ms = Some(parse_started.elapsed().as_millis());
        if let Some(cache) = catalog
            && (page.status == 200 || page.validators.catalog_ttl().is_none())
        {
            let write_started = Instant::now();
            let _ = cache.write(
                &page.url,
                &page.validators,
                hits.as_deref().unwrap_or_default(),
            );
            cache_write_ms = Some(write_started.elapsed().as_millis());
        }
        Ok::<_, anyhow::Error>((page, hits))
    })
    .await;
    let (status, http_status, retry, hits) = match response {
        Err(_) => ("timeout".into(), None, None, Vec::new()),
        Ok(Err(error)) => (error.to_string(), None, None, Vec::new()),
        Ok(Ok((page, hits))) => {
            let html = page.text.as_deref().unwrap_or_default();
            let reason = if cache_status == Some("revalidated") {
                None
            } else {
                page.reason()
            };
            let status = reason.unwrap_or_else(|| {
                if hits.as_ref().is_some_and(|hits| !hits.is_empty()) {
                    return "ok";
                }
                if page.truncated {
                    return "response_over_limit";
                }
                if !matches!(
                    name,
                    "bing"
                        | "duckduckgo"
                        | "brave_web"
                        | "baidu_cn"
                        | "sogou_cn"
                        | "so360_cn"
                        | "toutiao_cn"
                ) && hits.is_some()
                {
                    return "empty";
                }
                if html.contains("anomaly-modal")
                    || html.contains("b_captcha")
                    || html.contains("challenge-form")
                    || html.contains("brave-captcha")
                    || html.contains("wappass.baidu.com")
                    || html.contains("百度安全验证")
                    || html.contains("antispider")
                    || html.contains("验证码")
                {
                    return "challenge";
                } else if html.contains("b_no") || html.contains("no-results") {
                    return "empty";
                }
                "unrecognized_response"
            });
            (
                status.into(),
                Some(page.status),
                page.retry_after,
                hits.unwrap_or_default(),
            )
        }
    };
    let mut trace = json!({"provider":name,"status":status,"http_status":http_status,
        "elapsed_ms":start.elapsed().as_millis(),"retry_after_seconds":retry,
        "timing":{"fetch_ms":fetch_ms,"parse_ms":parse_ms}});
    if let Some(value) = cache_status {
        trace["cache_status"] = json!(value);
        trace["timing"]["cache_write_ms"] = json!(cache_write_ms);
    }
    (trace, hits)
}

fn sel(slot: &'static std::sync::OnceLock<Selector>, css: &str) -> &'static Selector {
    slot.get_or_init(|| Selector::parse(css).unwrap())
}

async fn brave_hits(base: &Url, raw: &str) -> Vec<Hit> {
    static ROW: std::sync::OnceLock<Selector> = std::sync::OnceLock::new();
    static TITLE: std::sync::OnceLock<Selector> = std::sync::OnceLock::new();
    static ANCHOR: std::sync::OnceLock<Selector> = std::sync::OnceLock::new();
    static SUMMARY: std::sync::OnceLock<Selector> = std::sync::OnceLock::new();
    let mut pending = JoinSet::new();
    let hits: Vec<_> = {
        let slice = if let Some(marker) = raw
            .find("data-type=\"web\"")
            .or_else(|| raw.find("data-type=web"))
        {
            let start = raw[..marker].rfind("<div").unwrap_or(marker);
            let end = raw[start..]
                .find("</main>")
                .map(|rel| start + rel + 7)
                .unwrap_or_else(|| raw.len().min(start + 512 * 1024));
            &raw[start..end]
        } else {
            raw
        };
        let stripped = strip_heavy_tags(slice);
        let doc = Html::parse_fragment(&stripped);
        let row = sel(&ROW, ".snippet[data-type=web]");
        let title = sel(&TITLE, ".search-snippet-title");
        let anchor = sel(&ANCHOR, "a.l1[href]");
        let summary = sel(&SUMMARY, ".generic-snippet .content");
        doc.select(row)
            .filter_map(|result| {
                let url = net::link(base, result.select(anchor).next()?.attr("href")?)?;
                let title = compact(result.select(title).next()?.text());
                let snippet = result
                    .select(summary)
                    .next()
                    .map(|node| compact(node.text()))
                    .unwrap_or_default();
                Some((url, title, snippet))
            })
            .take(5)
            .collect()
    };
    for (rank, (url, title, snippet)) in hits.into_iter().enumerate() {
        pending.spawn(health::inherit(async move {
            if url.host_str() != Some("search.brave.com") {
                return Some((rank, (url, title, snippet)));
            }
            let (direct, preview) = net::inspect_search_link(url.clone()).await.ok()?;
            let target = direct.or_else(|| brave_destination(&url, &preview))?;
            if target.host_str() == Some("search.brave.com") {
                return None;
            }
            Some((rank, (net::dedup_url(target), title, snippet)))
        }));
    }
    let mut resolved = Vec::new();
    while let Some(item) = pending.join_next().await {
        if let Ok(Some(item)) = item {
            resolved.push(item);
        }
    }
    resolved.sort_by_key(|(rank, _)| *rank);
    resolved.into_iter().map(|(_, hit)| hit).collect()
}

fn brave_destination(base: &Url, html: &str) -> Option<Url> {
    static DEST: std::sync::OnceLock<Selector> = std::sync::OnceLock::new();
    let doc = Html::parse_document(html);
    let destination = sel(&DEST, "a.destination[href]");
    net::link(base, doc.select(destination).next()?.attr("href")?)
}

fn find_ascii_ci(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
}

fn strip_heavy_tags(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len().min(256 * 1024));
    let mut pos = 0usize;
    while pos < bytes.len() {
        let Some(rel_lt) = bytes[pos..].iter().position(|&b| b == b'<') else {
            out.push_str(&html[pos..]);
            break;
        };
        let lt = pos + rel_lt;
        out.push_str(&html[pos..lt]);
        let rest = &bytes[lt..];
        let close_tag: Option<&[u8]> = if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"<script")
        {
            Some(b"</script>")
        } else if rest.len() >= 6 && rest[..6].eq_ignore_ascii_case(b"<style") {
            Some(b"</style>")
        } else if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(b"<svg") {
            Some(b"</svg>")
        } else {
            None
        };
        if let Some(end_marker) = close_tag {
            if let Some(rel_end) = find_ascii_ci(rest, end_marker) {
                pos = lt + rel_end + end_marker.len();
            } else {
                break;
            }
        } else {
            out.push('<');
            pos = lt + 1;
        }
    }
    out
}

pub(crate) fn html_hits(name: &str, base: &Url, source: &str) -> Vec<Hit> {
    static BING_SEL: std::sync::OnceLock<(Selector, Selector, Selector)> = std::sync::OnceLock::new();
    static BAIDU_SEL: std::sync::OnceLock<(Selector, Selector, Selector)> = std::sync::OnceLock::new();
    static SOGOU_SEL: std::sync::OnceLock<(Selector, Selector, Selector)> = std::sync::OnceLock::new();
    static SO360_SEL: std::sync::OnceLock<(Selector, Selector, Selector)> = std::sync::OnceLock::new();
    static TOUTIAO_SEL: std::sync::OnceLock<(Selector, Selector, Selector)> = std::sync::OnceLock::new();
    static DEFAULT_SEL: std::sync::OnceLock<(Selector, Selector, Selector)> = std::sync::OnceLock::new();
    let stripped = strip_heavy_tags(source);
    let doc = Html::parse_document(&stripped);
    let (slot, (r, a, s)) = match name {
        "bing" => (&BING_SEL, ("li.b_algo", "h2 a", ".b_caption p, p")),
        "baidu_cn" => (
            &BAIDU_SEL,
            (
                "div.result, div.c-container",
                "h3 a",
                ".content-right_8Zs40, .c-abstract, .c-span-last p, [class*=\"content-right\"]",
            ),
        ),
        "sogou_cn" => (&SOGOU_SEL, (".vrwrap, .rb", "h3 a", ".str_info, .ft, .space-txt, p")),
        "so360_cn" => (&SO360_SEL, ("li.res-list", "h3 a", ".res-desc, p.res-desc, .res-rich")),
        "toutiao_cn" => (&TOUTIAO_SEL, (".result-content, div[data-i]", "a[href]", "p, .text-ellipsis")),
        _ => (&DEFAULT_SEL, (".result", "a.result__a", ".result__snippet")),
    };
    let (row, anchor, summary) = slot.get_or_init(|| {
        (
            Selector::parse(r).unwrap(),
            Selector::parse(a).unwrap(),
            Selector::parse(s).unwrap(),
        )
    });
    doc.select(row)
        .filter_map(|node| {
            let anchor = node.select(anchor).next()?;
            let raw_href = if name == "baidu_cn" {
                node.value()
                    .attr("mu")
                    .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
                    .or_else(|| anchor.attr("href"))?
            } else {
                anchor.attr("href")?
            };
            let url = search_link(base, raw_href)?;
            let title = compact(anchor.text());
            let snippet = node
                .select(summary)
                .next()
                .map(|node| compact(node.text()))
                .unwrap_or_default();
            (!title.is_empty()).then_some((url, title, snippet))
        })
        .take(15)
        .collect()
}

fn search_link(base: &Url, href: &str) -> Option<Url> {
    let url = net::link(base, href)?;
    let host = url.host_str()?;
    let redirect = if host == "duckduckgo.com" || host.ends_with(".duckduckgo.com") {
        url.query_pairs()
            .find(|(key, _)| key == "uddg")
            .map(|(_, v)| v.into_owned())
    } else if (host == "bing.com" || host.ends_with(".bing.com")) && url.path().starts_with("/ck/")
    {
        let (_, encoded) = url.query_pairs().find(|(key, _)| key == "u")?;
        let encoded = encoded.strip_prefix("a1").unwrap_or(&encoded);
        let bytes = URL_SAFE_NO_PAD.decode(encoded.trim_end_matches('=')).ok()?;
        Some(String::from_utf8(bytes).ok()?)
    } else {
        None
    };
    redirect
        .map_or(Some(url), |target| net::web_url(&target).ok())
        .map(net::dedup_url)
}

fn wiki_search(host: &str, query: &str, namespace: &str) -> Result<Url> {
    Ok(Url::parse_with_params(
        &format!("https://{host}/w/api.php"),
        &[
            ("action", "query"),
            ("list", "search"),
            ("srsearch", query),
            ("srnamespace", namespace),
            ("srlimit", "10"),
            ("format", "json"),
            ("utf8", "1"),
        ],
    )?)
}

fn catalog_hits(name: &str, page: &net::Page) -> Option<Vec<Hit>> {
    if matches!(
        name,
        "bbc_rss" | "36kr_rss" | "ithome_rss" | "sspai_rss" | "arstechnica_rss" | "arxiv"
    ) {
        let doc = content::link_document(page)
            .filter(|doc| doc.kind == "rss" || doc.kind == "atom")?;
        return Some(
            doc.entries
                .into_iter()
                .filter_map(|entry| {
                    Some((
                        entry.url,
                        entry.title?,
                        text_from_markup(entry.description.as_deref().unwrap_or_default()),
                    ))
                })
                .take(64)
                .collect(),
        );
    }
    let json: Value = serde_json::from_str(page.text.as_deref()?).ok()?;
    let rows = match name {
        "mediawiki" | "commons" | "wikinews" => &json["query"]["search"],
        "crossref" => &json["message"]["items"],
        "openalex" => &json["results"],
        "sepiasearch" => &json["data"],
        "bilibili_video" => &json["data"]["result"],
        "hn_algolia" => &json["hits"],
        "github_repos" => &json["items"],
        "v2ex_hot" => &json,
        _ => return None,
    };
    Some(
        rows.as_array()?
            .iter()
            .take(16)
            .filter_map(|row| {
                let (url, title, snippet) = match name {
                    "crossref" => (
                        row["URL"].as_str()?.to_owned(),
                        row["title"][0].as_str()?,
                        row["container-title"][0].as_str(),
                    ),
                    "openalex" => {
                        let landing = row["primary_location"]["landing_page_url"]
                            .as_str()
                            .or_else(|| row["doi"].as_str())
                            .or_else(|| row["id"].as_str())?;
                        (
                            landing.to_owned(),
                            row["title"].as_str()?,
                            row["primary_location"]["source"]["display_name"].as_str(),
                        )
                    }
                    "sepiasearch" => (
                        row["url"].as_str()?.to_owned(),
                        row["name"].as_str()?,
                        row["description"].as_str(),
                    ),
                    "bilibili_video" => (
                        row["arcurl"].as_str()?.to_owned(),
                        row["title"].as_str()?,
                        row["description"].as_str(),
                    ),
                    "hn_algolia" => {
                        let id = row["objectID"].as_str()?.parse::<u64>().ok()?;
                        (
                            format!("https://news.ycombinator.com/item?id={id}"),
                            row["title"].as_str()?,
                            row["story_text"].as_str(),
                        )
                    }
                    "github_repos" => (
                        row["html_url"].as_str()?.to_owned(),
                        row["full_name"].as_str()?,
                        row["description"].as_str(),
                    ),
                    "v2ex_hot" => (
                        row["url"].as_str()?.to_owned(),
                        row["title"].as_str()?,
                        row["content"].as_str(),
                    ),
                    _ => {
                        let id = row["pageid"].as_u64()?;
                        let url = page.url.join(&format!("/?curid={id}")).ok()?;
                        (url.into(), row["title"].as_str()?, row["snippet"].as_str())
                    }
                };
                let title = if matches!(name, "crossref" | "bilibili_video") {
                    text_from_markup(title)
                } else {
                    compact(std::iter::once(title))
                };
                let url = net::web_url(&url).ok().map(net::dedup_url)?;
                (!title.is_empty())
                    .then(|| (url, title, text_from_markup(snippet.unwrap_or_default())))
            })
            .collect(),
    )
}

fn text_from_markup(text: &str) -> String {
    if !text.contains('<') && !text.contains('&') {
        return compact(std::iter::once(text));
    }
    if !text.contains('&') {
        let mut plain = String::with_capacity(text.len());
        let mut in_tag = false;
        for ch in text.chars() {
            match ch {
                '<' => {
                    in_tag = true;
                    plain.push(' ');
                }
                '>' => in_tag = false,
                _ if !in_tag => plain.push(ch),
                _ => {}
            }
        }
        return compact(std::iter::once(plain.as_str()));
    }
    let fragment = Html::parse_fragment(text);
    compact(fragment.root_element().text())
}

pub(crate) fn compact<'a>(text: impl Iterator<Item = &'a str>) -> String {
    text.flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

struct Ranked {
    title: String,
    snippet: String,
    url: Url,
    score: f64,
    sources: Vec<Value>,
}

fn merge(
    pools: Vec<(&str, Vec<Hit>)>,
    limit: usize,
    query: &str,
    terms: &HashSet<String>,
) -> Vec<Value> {
    let query_title = title_key(query);
    let mut unique = HashMap::new();
    for (provider, hits) in pools {
        let mut seen = HashSet::new();
        for (i, (url, title, snippet)) in hits.into_iter().enumerate() {
            let relevance = relevance(&url, &title, &snippet, terms);
            let reference = provider.ends_with("_docs");
            if relevance == 0.0 && !reference || !seen.insert(url.as_str().to_owned()) {
                continue;
            }
            let exact_title = !query_title.is_empty() && title_key(&title) == query_title;
            let rank = unique
                .entry(url.as_str().to_owned())
                .or_insert_with(|| Ranked {
                    title: crate::slice(&title, 0, 256).to_owned(),
                    snippet: String::new(),
                    url,
                    score: 0.0,
                    sources: Vec::new(),
                });
            if snippet.len() > rank.snippet.len() {
                rank.snippet = crate::slice(&snippet, 0, 580).to_owned();
            }
            let confidence = match provider {
                _ if reference => 1.7,
                "brave_web" => 1.2,
                _ => 1.0,
            };
            let title_weight = if exact_title { 1.5 } else { 1.0 };
            rank.score += confidence * title_weight * (1.0 + relevance) / (21 + i) as f64;
            rank.sources.push(json!({"provider":provider,"rank":i+1}));
        }
    }
    let mut ordered = unique.into_values().collect::<Vec<_>>();
    ordered.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.url.as_str().cmp(b.url.as_str()))
    });
    ordered
        .into_iter()
        .take(limit)
        .map(|item| {
            json!({"kind":"search_snippet","url":item.url,
        "title":item.title,"snippet":item.snippet,"sources":item.sources})
        })
        .collect()
}

pub(crate) fn title_key(text: &str) -> String {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn relevance(url: &Url, title: &str, snippet: &str, query: &HashSet<String>) -> f64 {
    if query.is_empty() {
        return 1.0;
    }
    let title = terms(&format!(
        "{title} {} {}",
        url.host_str().unwrap_or_default(),
        url.path()
    ));
    let snippet = terms(snippet);
    let strong = query.intersection(&title).count();
    let weak = query.intersection(&snippet).count();
    if strong == 0 && weak < query.len().min(2) {
        return 0.0;
    }
    (strong as f64 * 2.5 + weak as f64) / query.len().max(2) as f64
}

pub(super) fn market(query: &str, locale: Option<&str>) -> Result<String> {
    let market = locale
        .map(|locale| locale.replace('_', "-").to_ascii_lowercase())
        .unwrap_or_else(|| {
            if query.chars().any(cjk) {
                "zh-cn".into()
            } else {
                "en-us".into()
            }
        });
    let parts: Vec<_> = market.split('-').collect();
    ensure!(
        parts.len() == 2
            && parts
                .iter()
                .all(|part| part.len() == 2 && part.bytes().all(|c| c.is_ascii_lowercase())),
        "invalid_arguments: locale must use language-region, such as zh-CN"
    );
    Ok(market)
}

fn cjk(ch: char) -> bool {
    matches!(ch, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}')
}

pub fn terms(query: &str) -> HashSet<String> {
    let mut terms = HashSet::new();
    for word in query.split(|ch: char| !ch.is_alphanumeric()) {
        let mut latin = String::new();
        let mut previous = None;
        for ch in word.chars() {
            if cjk(ch) {
                add_term(&mut terms, &latin);
                latin.clear();
                if let Some(first) = previous {
                    terms.insert([first, ch].into_iter().collect());
                }
                previous = Some(ch);
            } else {
                previous = None;
                latin.extend(ch.to_lowercase());
            }
        }
        add_term(&mut terms, &latin);
    }
    terms
}

fn add_term(terms: &mut HashSet<String>, word: &str) {
    if word.len() >= 2
        && !matches!(
            word,
            "a" | "an"
                | "and"
                | "are"
                | "be"
                | "by"
                | "can"
                | "did"
                | "do"
                | "does"
                | "for"
                | "from"
                | "how"
                | "in"
                | "is"
                | "it"
                | "its"
                | "of"
                | "on"
                | "or"
                | "that"
                | "the"
                | "to"
                | "was"
                | "were"
                | "what"
                | "where"
                | "who"
                | "when"
                | "which"
                | "why"
                | "with"
                | "official"
                | "documentation"
                | "document"
                | "manual"
        )
    {
        terms.insert(word.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn delayed_search_overlaps_a_slow_primary_and_skips_spare_for_a_fast_primary() {
        let release = tokio::sync::Notify::new();
        let primary = async {
            release.notified().await;
            1
        };
        let spare = async {
            release.notify_one();
            2
        };
        tokio::pin!(primary, spare);
        assert_eq!(
            delayed_backup(primary.as_mut(), spare.as_mut(), Duration::ZERO).await,
            (1, Some(2), true)
        );
        let primary = async { 3 };
        let spare = async { panic!("spare should stay idle") };
        tokio::pin!(primary, spare);
        assert_eq!(
            delayed_backup(primary.as_mut(), spare.as_mut(), Duration::from_millis(10)).await,
            (3, None, false)
        );
    }

    #[tokio::test]
    async fn returns_strong_in_scope_hits_without_waiting_for_the_slow_source() -> Result<()> {
        let hits = ["one", "two", "three"]
            .into_iter()
            .map(|page| {
                Ok((
                    net::web_url(&format!("https://docs.example.org/{page}"))?,
                    "Cargo workspaces".to_owned(),
                    String::new(),
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let terms = terms("Cargo workspaces");
        assert!(!enough_hits(
            [&hits[0], &hits[0], &hits[0]].into_iter(),
            &terms,
            5
        ));
        let tasks = [None, Some(hits)]
            .into_iter()
            .map(|hits| {
                Some(Box::pin(async move {
                    let Some(hits) = hits else {
                        return std::future::pending().await;
                    };
                    (json!({"status":"ok"}), hits)
                }))
            })
            .collect();
        let outcomes = tokio::time::timeout(
            Duration::from_secs(4),
            collect_primary(
                tasks,
                &["bing", "duckduckgo"],
                &terms,
                5,
                Some("example.org"),
            ),
        )
        .await?;
        assert_eq!(outcomes[0].0["status"], "search_cutoff");
        assert_eq!(outcomes[1].1.len(), 3);
        Ok(())
    }

    #[test]
    fn grounding_keeps_utf8_witness_offsets_and_public_native_coordinates() {
        let response = json!({"grounded_answer":{"text":"文档: yes","citations":[
            {"url":"https://example.org/help#point","start_offset":0,"end_offset":6,"public_metadata":{"provider_span":[0,2]}},
            {"url":"https://example.org/wrong","start_offset":1,"end_offset":6},
            {"url":"http://127.0.0.1/hidden"}
        ]}});
        let answer = grounded_answer(&response).unwrap();
        assert_eq!(answer["text"], "文档: yes");
        assert_eq!(answer["citations"].as_array().unwrap().len(), 1);
        assert_eq!(
            answer["citations"][0],
            response["grounded_answer"]["citations"][0]
        );
    }

    #[test]
    fn combines_successful_searches_and_keeps_snippets_separate() -> Result<()> {
        let bing = Url::parse("https://www.bing.com/search")?;
        let duck = Url::parse("https://html.duckduckgo.com/html/")?;
        let a = html_hits(
            "bing",
            &bing,
            r#"<li class="b_algo"><h2><a href="https://www.rust-lang.org/learn?utm_test=x">Rust</a></h2><p>English snippet</p></li>"#,
        );
        let b = html_hits(
            "duckduckgo",
            &duck,
            r#"<div class="result"><a class="result__a" href="https://duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.rust-lang.org%2Flearn">Rust</a></div>"#,
        );
        let ranked = merge(
            vec![("bing", a), ("duckduckgo", b)],
            5,
            "Rust",
            &terms("Rust"),
        );
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0]["sources"].as_array().unwrap().len(), 2);
        assert_eq!(ranked[0]["kind"], "search_snippet");
        assert_eq!(ranked[0]["url"], "https://www.rust-lang.org/learn");
        assert_eq!(
            brave_destination(
                &Url::parse("https://search.brave.com/go/v1/path")?,
                r#"<a class="destination" href="https://doc.rust-lang.org/std/">Public target</a>"#
            )
            .unwrap()
            .as_str(),
            "https://doc.rust-lang.org/std/"
        );
        Ok(())
    }

    #[test]
    fn discovery_catalog_entries_preserve_public_source_links() -> Result<()> {
        let mut page = net::Page {
            url: net::web_url("https://commons.wikimedia.org/w/api.php")?,
            status: 200,
            text: None,
            truncated: false,
            content_type: "application/json".into(),
            retrieved_at: String::new(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Default::default(),
            pdf: None,
            conditional_request: false,
        };
        for (provider, body, expected) in [
            (
                "crossref",
                r#"{"message":{"items":[{"URL":"https://doi.org/10.1/demo","title":["<i>Cargo workspaces</i>"]},{"URL":"http://127.0.0.1/","title":["Invalid"]}]}}"#,
                "https://doi.org/10.1/demo",
            ),
            (
                "commons",
                r#"{"query":{"search":[{"pageid":123,"title":"File:Saturn.jpg","snippet":"Planet <span>Saturn</span>"}]}}"#,
                "https://commons.wikimedia.org/?curid=123",
            ),
            (
                "sepiasearch",
                r#"{"data":[{"url":"https://video.example.com/w/episode","name":"Rust video"}]}"#,
                "https://video.example.com/w/episode",
            ),
            (
                "hn_algolia",
                r#"{"hits":[{"objectID":"123","title":"Rust workspace","url":"https://example.com/article"}]}"#,
                "https://news.ycombinator.com/item?id=123",
            ),
            (
                "bbc_rss",
                "<rss><channel><item><title>Saturn news</title><description>Planet Saturn</description><link>https://www.bbc.com/news/story</link></item></channel></rss>",
                "https://www.bbc.com/news/story",
            ),
        ] {
            page.text = Some(body.into());
            let hits = catalog_hits(provider, &page).unwrap();
            assert_eq!(hits.len(), 1, "{provider}");
            assert_eq!(hits[0].0.as_str(), expected, "{provider}");
        }
        let query = "Deep Residual Learning for Image Recognition";
        let hits = vec![
            (
                net::web_url("https://doi.org/10.3390/app12188972")?,
                format!("{query}: A Survey"),
                String::new(),
            ),
            (
                net::web_url("https://doi.org/10.1109/cvpr.2016.90")?,
                query.to_owned(),
                String::new(),
            ),
        ];
        let ranked = merge(vec![("crossref", hits)], 2, query, &terms(query));
        assert_eq!(ranked[0]["url"], "https://doi.org/10.1109/cvpr.2016.90");
        Ok(())
    }

    #[test]
    fn domestic_engines_parse_html_and_only_target_chinese() -> Result<()> {
        assert_eq!(market("Rust workspace", None)?, "en-us");
        assert_eq!(market("中文搜索引擎", None)?, "zh-cn");

        let baidu_base = Url::parse("https://www.baidu.com/s?wd=test")?;
        let baidu_html = r#"<div class="result c-container" mu="https://example.org/rust-zh"><h3><a href="https://www.baidu.com/link?url=abc">Rust 中文文档</a></h3><span class="content-right_8Zs40">官方中文指南</span></div>"#;
        let baidu = html_hits("baidu_cn", &baidu_base, baidu_html);
        assert_eq!(baidu.len(), 1);
        assert_eq!(baidu[0].0.as_str(), "https://example.org/rust-zh");
        assert_eq!(baidu[0].1, "Rust 中文文档");
        assert_eq!(baidu[0].2, "官方中文指南");

        let sogou_base = Url::parse("https://www.sogou.com/web?query=test")?;
        let sogou_html = r#"<div class="vrwrap"><h3><a href="https://example.com/sogou">搜狗结果</a></h3><p class="str_info">搜狗摘要</p></div>"#;
        let sogou = html_hits("sogou_cn", &sogou_base, sogou_html);
        assert_eq!(sogou.len(), 1);
        assert_eq!(sogou[0].0.as_str(), "https://example.com/sogou");

        let so360_base = Url::parse("https://www.so.com/s?q=test")?;
        let so360_html = r#"<ul><li class="res-list"><h3><a href="https://example.net/360">360结果</a></h3><p class="res-desc">360摘要</p></li></ul>"#;
        let so360 = html_hits("so360_cn", &so360_base, so360_html);
        assert_eq!(so360.len(), 1);
        assert_eq!(so360[0].0.as_str(), "https://example.net/360");

        let toutiao_base = Url::parse("https://so.toutiao.com/search?keyword=test")?;
        let toutiao_html = r#"<div class="result-content"><a href="https://example.org/tt">头条结果</a><p>头条摘要</p></div>"#;
        let toutiao = html_hits("toutiao_cn", &toutiao_base, toutiao_html);
        assert_eq!(toutiao.len(), 1);
        assert_eq!(toutiao[0].0.as_str(), "https://example.org/tt");

        let mut json_page = net::Page {
            url: Url::parse("https://api.openalex.org/works")?,
            status: 200,
            content_type: "application/json".into(),
            text: Some(
                json!({
                    "results": [{
                        "title": "Attention Is All You Need",
                        "primary_location": {
                            "landing_page_url": "https://arxiv.org/abs/1706.03762",
                            "source": { "display_name": "NeurIPS" }
                        }
                    }]
                })
                .to_string(),
            ),
            pdf: None,
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Default::default(),
            conditional_request: false,
        };
        let oa = catalog_hits("openalex", &json_page).unwrap();
        assert_eq!(oa[0].0.as_str(), "https://arxiv.org/abs/1706.03762");
        assert_eq!(oa[0].1, "Attention Is All You Need");

        json_page.url = Url::parse("https://www.v2ex.com/api/topics/hot.json")?;
        json_page.text = Some(
            json!([{"url": "https://www.v2ex.com/t/100001", "title": "Rust 异步并发讨论", "content": "内容摘要"}])
                .to_string(),
        );
        let v2 = catalog_hits("v2ex_hot", &json_page).unwrap();
        assert_eq!(v2[0].0.as_str(), "https://www.v2ex.com/t/100001");

        json_page.url = Url::parse("https://api.github.com/search/repositories")?;
        json_page.text = Some(
            json!({"items": [{"html_url": "https://github.com/agentex-ai/drj", "full_name": "agentex-ai/drj", "description": "Zero-Config Web Intelligence Engine"}]})
                .to_string(),
        );
        let gh = catalog_hits("github_repos", &json_page).unwrap();
        assert_eq!(gh[0].0.as_str(), "https://github.com/agentex-ai/drj");
        Ok(())
    }
}
