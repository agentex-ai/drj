mod browser_install;
mod content;
mod crawl;
mod evidence;
mod extract;
mod health;
mod host;
mod media;
mod monitor;
mod net;
mod pdf;
mod reference;
mod research;
mod search;
mod store;
mod task;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

pub use content::render_worker;
pub use host::{EXTENSION as HOST_CAPABILITIES_EXTENSION, Host, Request as HostRequest};
pub use net::{warmup as warmup_net, web_url};
pub use pdf::worker as pdf_worker;

#[doc(hidden)]
pub async fn benchmark_read_html(reader: impl std::io::Read) -> Result<Value> {
    use std::io::Read as _;

    let mut html = String::new();
    reader
        .take((net::MAX_BODY + 1) as u64)
        .read_to_string(&mut html)?;
    ensure!(
        html.len() <= net::MAX_BODY,
        "HTML fixture exceeds the HTTP body limit"
    );
    let page = net::Page {
        url: url::Url::parse("https://example.org/")?,
        status: 200,
        content_type: "text/html".into(),
        text: Some(html),
        pdf: None,
        truncated: false,
        retrieved_at: String::new(),
        retry_after: None,
        redirects: vec![],
        validators: Default::default(),
        conditional_request: false,
    };
    let started = std::time::Instant::now();
    let reading = content::read(&page).await?;
    Ok(json!({
        "markdown": reading.body,
        "method": reading.method,
        "reason": reading.reason,
        "truncated": reading.truncated,
        "elapsed_us": started.elapsed().as_micros(),
    }))
}

#[doc(hidden)]
pub async fn benchmark_read_pdf(mut reader: impl std::io::Read) -> Result<Value> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    let started = std::time::Instant::now();
    match pdf::read(&bytes).await {
        Ok(text) => Ok(json!({
            "status": "ok",
            "page_count": text.page_count,
            "chars": text.body.len(),
            "truncated": text.truncated,
            "elapsed_us": started.elapsed().as_micros(),
        })),
        Err(err) => Ok(json!({
            "status": "error",
            "reason": err.reason(),
            "elapsed_us": started.elapsed().as_micros(),
        })),
    }
}

#[doc(hidden)]
pub async fn benchmark_offline_features(iterations: usize) -> Result<Value> {
    let iters = iterations.max(1);

    // 1. SiteAdapter structured extraction (Bilibili TimedText XML + Zhihu js-initialData + Next.js __NEXT_DATA__)
    let bili_xml = r#"<?xml version="1.0" encoding="utf-8"?><transcript><text start="0.5" dur="2.1">Hello Direnjie benchmark</text><text start="3.0" dur="1.8">Pure Rust SiteAdapter subtitle test</text></transcript>"#;
    let yt_xml = r#"<?xml version="1.0" encoding="utf-8"?><timedtext format="3"><body><p t="500" d="2000"><s>YouTube</s><s> subtitle</s></p></body></timedtext>"#;
    let zhihu_html = r#"<html><head><title>知乎测试</title></head><body><script id="js-initialData" type="text/json">{"initialState":{"entities":{"questions":{"1":{"title":"Rust 异步性能优化","detail":"使用 tokio 并发抓取与内存缓存。"}},"answers":{"1":{"content":"<p>通过移除 SQLite 与启用 LTO，体积与延迟大幅下降。</p>","voteupCount":128}}}}}</script></body></html>"#;
    let xhs_html = r#"<html><head><title>小红书测试</title></head><body><script>window.__INITIAL_STATE__={"note":{"noteDetailMap":{"abc":{"note":{"title":"Rust 并发实践","desc":"零配置开箱即用体验分享","user":{"nickname":"orca"}}}}}}</script></body></html>"#;
    let reddit_json = r#"[{"data":{"children":[{"data":{"title":"Reddit Rust Thread","selftext":"Pure Rust JSON adapter benchmark","score":42}}]}},{"data":{"children":[{"data":{"author":"alice","body":"Fast and clean!"}}]}}]"#;
    let hn_json = r#"{"id":1,"title":"Show HN: DiRenJie v0.29.7","url":"https://example.org","score":120,"text":"Lightweight Rust web agent"}"#;
    let next_html = r#"<html><body><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"article":{"title":"Next.js Hydration Benchmark","body":"Fast structured extraction without headless browser."}}}}</script></body></html>"#;

    let site_pages = [
        net::Page {
            url: url::Url::parse("https://www.bilibili.com/video/BV1xx411c7mD")?,
            status: 200,
            content_type: "text/xml".into(),
            text: Some(bili_xml.into()),
            pdf: None,
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            conditional_request: false,
        },
        net::Page {
            url: url::Url::parse("https://www.youtube.com/api/timedtext?v=dQw4w9WgXcQ")?,
            status: 200,
            content_type: "text/xml".into(),
            text: Some(yt_xml.into()),
            pdf: None,
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            conditional_request: false,
        },
        net::Page {
            url: url::Url::parse("https://www.zhihu.com/question/1")?,
            status: 200,
            content_type: "text/html".into(),
            text: Some(zhihu_html.into()),
            pdf: None,
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            conditional_request: false,
        },
        net::Page {
            url: url::Url::parse("https://www.xiaohongshu.com/explore/abc")?,
            status: 200,
            content_type: "text/html".into(),
            text: Some(xhs_html.into()),
            pdf: None,
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            conditional_request: false,
        },
        net::Page {
            url: url::Url::parse("https://www.reddit.com/r/rust/comments/1/test.json")?,
            status: 200,
            content_type: "application/json".into(),
            text: Some(reddit_json.into()),
            pdf: None,
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            conditional_request: false,
        },
        net::Page {
            url: url::Url::parse("https://hacker-news.firebaseio.com/v0/item/1.json")?,
            status: 200,
            content_type: "application/json".into(),
            text: Some(hn_json.into()),
            pdf: None,
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            conditional_request: false,
        },
        net::Page {
            url: url::Url::parse("https://example.org/post")?,
            status: 200,
            content_type: "text/html".into(),
            text: Some(next_html.into()),
            pdf: None,
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            conditional_request: false,
        },
    ];
    let site_started = std::time::Instant::now();
    let mut site_bytes = 0usize;
    for i in 0..iters {
        let reading = content::read(&site_pages[i % site_pages.len()]).await?;
        site_bytes += reading.body.as_deref().map_or(0, str::len);
    }
    let site_us = site_started.elapsed().as_micros();

    // 2. Pure-Rust 48kHz stereo WAV -> 16kHz mono resampling + 45s segment planning (10s synthetic WAV per iter)
    let sample_rate = 48_000u32;
    let channels = 2u16;
    let total_frames = sample_rate as usize * 10;
    let data_bytes = (total_frames * channels as usize * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * channels as u32 * 2).to_le_bytes());
    wav.extend_from_slice(&(channels * 2).to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..total_frames {
        let v = ((i % 100) as i16) * 100;
        wav.extend_from_slice(&v.to_le_bytes());
        wav.extend_from_slice(&(-v).to_le_bytes());
    }

    let wav_iters = (iters / 10).max(5);
    let wav_started = std::time::Instant::now();
    let mut wav_out_bytes = 0usize;
    for _ in 0..wav_iters {
        let mono = media::decode_wav_to_16k_mono(&wav)?;
        let _segs = media::plan_audio_segments(180, 45);
        let encoded = media::encode_16k_mono_wav(&mono);
        wav_out_bytes += encoded.len();
    }
    let wav_us = wav_started.elapsed().as_micros();

    // 3. Zero-SQLite in-memory cache + atomic JSON/JSONL store
    let tmp = tempfile::tempdir()?;
    let db = store::open(tmp.path())?;
    let meta = json!({
        "url": "https://example.org/bench",
        "title": "Bench",
        "status": 200,
    });
    let store_started = std::time::Instant::now();
    let store_iters = (iters / 2).max(20);
    for i in 0..store_iters {
        let body = format!("Snapshot body #{i} for zero-SQLite JSONL store benchmark.");
        let src = store::save_snapshot(&db, &body, &meta)?;
        let loaded = store::load(&db, &src.id)?;
        ensure!(loaded.is_some(), "snapshot missing");
    }
    let store_us = store_started.elapsed().as_micros();

    // 4. Domestic CN 4-engine HTML parsing + dynamic Top-3 health ranking
    let cn_fixtures = [
        (
            "baidu_cn",
            url::Url::parse("https://www.baidu.com/s?wd=rust")?,
            r#"<html><body><div class="result c-container"><h3><a href="https://www.rust-lang.org/">Rust 语言官网</a></h3><div class="c-abstract">安全并发的系统编程语言。</div></div><div class="result c-container"><h3><a href="https://doc.rust-lang.org/">Rust 官方文档</a></h3><div class="c-abstract">Cargo 与标准库参考。</div></div></body></html>"#,
        ),
        (
            "sogou_cn",
            url::Url::parse("https://www.sogou.com/web?query=rust")?,
            r#"<html><body><div class="vrwrap"><h3 class="vr-title"><a href="https://crates.io/">crates.io 仓库</a></h3><p class="str_info">Rust 包管理中心。</p></div></body></html>"#,
        ),
        (
            "so360_cn",
            url::Url::parse("https://www.so.com/s?q=rust")?,
            r#"<html><body><li class="res-list"><h3 class="res-title"><a href="https://tokio.rs/">Tokio 异步运行时</a></h3><p class="res-desc">Rust 高性能网络运行时。</p></li></body></html>"#,
        ),
        (
            "toutiao_cn",
            url::Url::parse("https://so.toutiao.com/search?keyword=rust")?,
            r#"<html><body><div class="result-content"><h3><a href="https://example.org/rust-cn">Rust 中文社区实践</a></h3><p class="abstract">并发抓取与零配置部署。</p></div></body></html>"#,
        ),
    ];
    let cn_started = std::time::Instant::now();
    let mut cn_hits_total = 0usize;
    let providers = ["baidu_cn", "sogou_cn", "so360_cn", "toutiao_cn"];
    for i in 0..iters {
        let (engine, base, html) = &cn_fixtures[i % cn_fixtures.len()];
        cn_hits_total += search::html_hits(engine, base, html).len();
        let _ranked = health::rank_providers(tmp.path(), &providers);
    }
    let cn_us = cn_started.elapsed().as_micros();

    // 5. Downloader 8-way chunk planning (256 MB)
    let dl_started = std::time::Instant::now();
    let mut dl_chunks_total = 0usize;
    for _ in 0..iters {
        dl_chunks_total += browser_install::plan_chunks(256 * 1024 * 1024, 8).len();
    }
    let dl_us = dl_started.elapsed().as_micros();

    Ok(json!({
        "site_adapter": {
            "iterations": iters,
            "total_us": site_us,
            "avg_us": site_us as f64 / iters as f64,
            "output_bytes": site_bytes,
        },
        "media_wav_16k_mono_10s": {
            "iterations": wav_iters,
            "total_us": wav_us,
            "avg_us": wav_us as f64 / wav_iters as f64,
            "output_bytes": wav_out_bytes,
        },
        "store_jsonl_snapshot": {
            "iterations": store_iters,
            "total_us": store_us,
            "avg_us": store_us as f64 / store_iters as f64,
        },
        "domestic_cn_parser_and_ranking": {
            "iterations": iters,
            "total_us": cn_us,
            "avg_us": cn_us as f64 / iters as f64,
            "hits_parsed": cn_hits_total,
        },
        "downloader_chunk_planner": {
            "iterations": iters,
            "total_us": dl_us,
            "avg_us": dl_us as f64 / iters as f64,
            "chunks_planned": dl_chunks_total,
        }
    }))
}

pub const TOOL_NAMES: [&str; 14] = [
    "web_task",
    "web_search",
    "web_fetch",
    "web_read",
    "web_discover",
    "web_crawl",
    "web_research",
    "web_evidence",
    "web_monitor",
    "web_status",
    "web_extract",
    "web_verify",
    "web_compare",
    "browser_session",
];

#[derive(Clone)]
pub struct Engine {
    state: PathBuf,
    searches: Arc<tokio::sync::Mutex<search::Cache>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    query: Option<String>,
    queries: Option<Vec<String>>,
    locale: Option<String>,
    limit: Option<usize>,
    source_domain: Option<String>,
    #[serde(default)]
    category: search::Category,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FetchArgs {
    url: String,
    #[serde(default)]
    download: bool,
    browser_target_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    url: Option<String>,
    urls: Option<Vec<String>>,
    extract: Option<extract::ExtractOptions>,
    browser_target_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserSessionArgs {
    action: String,
    session_id: Option<String>,
    browser_target_id: Option<String>,
    target_node_id: Option<String>,
    url: Option<String>,
    profile_id: Option<String>,
    engine: Option<String>,
    command: Option<Value>,
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoverArgs {
    url: String,
    offset: Option<usize>,
}

fn argument<T: serde::de::DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).context("invalid_arguments")
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": description, "inputSchema": {
        "type": "object", "properties": properties, "required": required,
        "additionalProperties": false
    }})
}

pub fn tool_definitions() -> Vec<Value> {
    let url = json!({"type":"string","description":"Public HTTP(S) URL"});
    let locale = json!({"type":"string","description":"Search locale, for example zh-CN or en-US"});
    let query = json!({"type":"string","minLength":1,"maxLength":500});
    let quote = json!({"type":"string","minLength":1,"maxLength":1000});
    let ids = json!({"type":"array","minItems":1,"maxItems":6,"items":{"type":"string","pattern":"^[0-9A-Fa-f]{64}$"}});
    let values = json!({"type":"array","maxItems":8,"items":{"type":"string","minLength":1,"maxLength":100}});
    let expected = json!({"type":"string","minLength":1,"maxLength":100});
    let alternatives = json!({"type":"array","maxItems":7,"items":expected});
    let normalization = json!({"type":"object","required":["kind"],"additionalProperties":false,
        "properties":{"kind":{"type":"string","enum":["duration","data_size","date","instant","version"]},
        "context":{"type":"array","maxItems":4,"items":{"type":"string","minLength":1,"maxLength":100}}}});
    let fields = json!({"type":"array","maxItems":8,"items":{"type":"object","required":["name"],"additionalProperties":false,
        "properties":{"name":{"type":"string","maxLength":48},"selector":{"type":"string","maxLength":256},
            "attribute":{"type":"string","maxLength":64},"pointer":{"type":"string","maxLength":256}}}});
    let host_budget = json!({"type":"object","additionalProperties":false,"minProperties":1,
        "description":"Maximum permitted host usage for this tool request. A provider must declare a bound for every supplied limit.",
        "properties":{"max_cost_microusd":{"type":"integer","minimum":0,"description":"One unit is one millionth of a US dollar"},
            "max_tokens":{"type":"integer","minimum":0}}});
    vec![
        tool(
            "web_task",
            "Give DRJ one natural-language requirement in Chinese or English. Include any reference URL, saved task ID, or exact quotation in the sentence. For example, 用十秒查一下 Retry-After 有哪些合法格式，给我 RFC 原文. DRJ interprets the request and returns evidence or job status.",
            json!({"request":{"type":"string","minLength":1,"maxLength":1600}}),
            &["request"],
        ),
        tool(
            "web_search",
            "Find public sources when someone needs links or starting points. Search the web, news, academic work, images, videos, or public discussions. Supports a single query or up to 8 concurrent queries. Open the original source before quoting it.",
            json!({"query":query,"queries":{"type":"array","items":{"type":"string","minLength":1,"maxLength":500},"minItems":1,"maxItems":8,"description":"Optional list of 1-8 queries to execute concurrently"},
                "locale":locale,"limit":{"type":"integer","minimum":1,"maximum":10},
                "category":{"type":"string","enum":["web","news","academic","images","videos","social"]},
                "source_domain":{"type":"string","description":"Limit web search results to this domain and its subdomains"},"host_budget":host_budget}),
            &[],
        ),
        tool(
            "web_fetch",
            "Inspect the HTTP response for a public URL or download the original file. A complete download of up to 8 MiB includes its local path and SHA-256.",
            json!({"url":url,"download":{"type":"boolean"},"browser_target_id":{"type":"string","maxLength":128,"description":"Reuse an authorized browser tab/session for an authenticated rendered read. Not available for downloads."}}),
            &["url"],
        ),
        tool(
            "web_read",
            "Read the original text at one or more public webpages (up to 8 concurrently) or a PDF with a text layer. Get a citable snapshot and PDF page locations, or pull specific fields from HTML and JSON.",
            json!({"url":url,"urls":{"type":"array","minItems":1,"maxItems":8,"items":url,"description":"Batch of 1–8 public URLs to read concurrently."},"browser_target_id":{"type":"string","maxLength":128,"description":"Reuse an authorized browser tab/session for login, challenge, or dynamic pages."},"extract":{"type":"object","properties":{"fields":fields},"additionalProperties":false},"host_budget":host_budget}),
            &[],
        ),
        tool(
            "web_discover",
            "Find a site's feeds and sitemaps, or list published entries from a feed or sitemap the user provides.",
            json!({"url":url,"offset":{"type":"integer","minimum":0}}),
            &["url"],
        ),
        tool(
            "web_crawl",
            "Collect pages across one site, its sitemap or its feed. Start or resume a saved crawl, compare against an earlier crawl, or inspect failed pages. A host may offer an authorized remote crawler for the same task.",
            json!({
                "action":{"type":"string","enum":["start","status","failures","pause","resume","cancel","profile",
                    "remote_providers","remote_start","remote_status","remote_cancel"]},
                "url":url,"job_id":{"type":"string"},
                "capability":{"type":"string","minLength":1,"maxLength":128,"description":"A selected permitted remote crawler"},
                "mode":{"type":"string","enum":["recursive","sitemap","feed"]},
                "baseline_job_id":{"type":"string","description":"Compare a new crawl with a completed crawl of the same seed"},
                "max_pages":{"type":"integer","minimum":1,"maximum":100},
                "max_depth":{"type":"integer","minimum":0,"maximum":4},
                "timeout_ms":{"type":"integer","minimum":1000,"maximum":crawl::MAX_TIMEOUT_MS,
                    "description":"Wall-time budget per local crawl run. A resume may update it."},
                "interval_ms":{"type":"integer","minimum":crawl::DEFAULT_INTERVAL_MS,"maximum":crawl::MAX_INTERVAL_MS},
                "max_body_bytes":{"type":"integer","minimum":1,"maximum":crawl::MAX_BODY_BYTES,
                    "description":"Total admitted HTTP response body bytes across runs, including robots and discovery"},
                "offset":{"type":"integer","minimum":0},
                "document_offset":{"type":"integer","minimum":0},"host_budget":host_budget
            }),
            &["action"],
        ),
        tool(
            "web_research",
            "Research a question by reading public sources and returning exact excerpts with citations. Use the references the user specifies. Honor their time limit, process every discovered candidate when requested, and report what remains. Save longer jobs so they can be resumed.",
            json!({"action":{"type":"string","enum":["run","start","status","pause","resume","cancel"]},
                "job_id":{"type":"string","pattern":"^[0-9A-Fa-f]{32}$"},"query":query,"locale":locale,
                "max_sources":{"type":"integer","minimum":1,"maximum":6},
                "timeout_ms":{"type":"integer","minimum":1000,"maximum":research::MAX_TIMEOUT_MS,"description":"Time limit for this run or each background attempt, in milliseconds. Convert a user request for ten seconds to 10000."},
                "exhaustive":{"type":"boolean","description":"Use when asked to check every discovered candidate within the time limit."},
                "trace":{"type":"boolean","description":"Use when the user wants to see which sources were handled, slow or still pending."},
                "urls":{"type":"array","minItems":1,"maxItems":6,"items":url},
                "source_domain":{"type":"string","description":"Keep evidence from this public domain and its subdomains"},
                "browser_target_id":{"type":"string","maxLength":128,"description":"Reuse an authorized browser tab/session for authenticated or challenge-protected sources."},
                "synthesize":{"type":"boolean"},"host_budget":host_budget}),
            &[],
        ),
        tool(
            "web_evidence",
            "Check an exact quotation or factual claim against saved original text, find a relevant passage, or compare what several sources say. PDF quotations include page locations.",
            json!({"source_id":{"type":"string"},"offset":{"type":"integer","minimum":0},
                "quote":quote,"action":{"type":"string","enum":["read","find","verify","check","compare"]},
                "source_ids":ids,"topic":query,"values":values,"normalization":normalization,
                "expected":expected,"alternatives":alternatives}),
            &[],
        ),
        tool(
            "web_monitor",
            "Check whether a public page has changed since a saved check, review its baseline, or inspect tool health and recent host calls.",
            json!({"url":url,"action":{"type":"string","enum":["check","status","runtime","trace"]},
                "before":{"type":"integer","minimum":1}}),
            &[],
        ),
        tool(
            "web_status",
            "Read local provider health and aggregate request, body, cache and outcome counts.",
            json!({}),
            &[],
        ),
        tool(
            "web_extract",
            "Extract metadata, CSS selector fields, or JSON Pointer values from a public HTTP(S) response.",
            json!({"url":url,"fields":fields}),
            &["url"],
        ),
        tool(
            "web_verify",
            "Find an exact quote in saved snapshots. Use action=check with source IDs, a topic, an expected value and normalization to check a structured claim.",
            json!({"source_ids":ids,"quote":quote,"action":{"type":"string","enum":["check"]},
                "topic":query,"expected":expected,"alternatives":alternatives,"normalization":normalization}),
            &["source_ids"],
        ),
        tool(
            "web_compare",
            "Compare topical passages and optional literal values or typed observations across saved readable snapshots.",
            json!({"source_ids":ids,"topic":query,"values":values,"normalization":normalization}),
            &["source_ids", "topic"],
        ),
        tool(
            "browser_session",
            "Create or reuse an authorized interactive browser session for navigation, snapshots, monitoring, and user-approved handoff.",
            json!({
                "action":{"type":"string","enum":["list","get","create","navigate","snapshot","screenshot","monitor","execute","close","handoff","takeover","transfer"]},
                "session_id":{"type":"string","maxLength":128},
                "browser_target_id":{"type":"string","maxLength":128,"description":"Existing browser tab/session ID."},
                "target_node_id":{"type":"string","maxLength":128,"description":"Opaque host-owned family or relay node target for handoff."},
                "url":url,
                "profile_id":{"type":"string","maxLength":128,"description":"Opaque host-owned browser profile reference."},
                "engine":{"type":"string","enum":["lightpanda","chromium_managed","chromium_relay"]},
                "command":{"type":"object","description":"Host-defined browser action payload for an approved session."},
                "timeout_ms":{"type":"integer","minimum":1000,"maximum":300000},
                "host_budget":host_budget
            }),
            &["action"],
        ),
    ]
}

impl Engine {
    pub fn for_user() -> Result<Self> {
        Ok(Self::new(
            dirs::data_local_dir()
                .context("no_user_data_directory")?
                .join("drj"),
        ))
    }

    pub fn new(state: PathBuf) -> Self {
        Self {
            state,
            searches: Default::default(),
        }
    }

    pub async fn call(&self, name: &str, args: Value) -> Result<Value> {
        if name == "web_task" {
            let input: task::Args = argument(args)?;
            let (operation, args) = task::parse(&input.request)?;
            let mut result = self.call_structured(operation, args).await?;
            result["operation"] = json!(operation);
            return Ok(result);
        }
        self.call_structured(name, args).await
    }

    async fn call_structured(&self, name: &str, mut args: Value) -> Result<Value> {
        if name == "web_status"
            || name == "web_monitor" && matches!(args["action"].as_str(), Some("runtime" | "trace"))
            || !TOOL_NAMES.contains(&name)
        {
            return self.call_tool(name, args).await;
        }
        let budget = if matches!(
            name,
            "web_search" | "web_read" | "web_research" | "web_crawl" | "browser_session"
        ) && let Some(value) = args
            .as_object_mut()
            .and_then(|args| args.remove("host_budget"))
        {
            let budget: host::Budget = argument(value)?;
            ensure!(
                budget.max_cost_microusd.is_some() || budget.max_tokens.is_some(),
                "invalid_arguments: host_budget requires a cost or token limit"
            );
            Some(budget)
        } else {
            None
        };
        let call = health::measure(&self.state, name, self.call_tool(name, args));
        match budget {
            Some(budget) => host::limited(budget, call).await,
            None => call.await,
        }
    }

    async fn call_tool(&self, name: &str, args: Value) -> Result<Value> {
        match name {
            "web_search" => {
                let args: SearchArgs = argument(args)?;
                let limit = args.limit.unwrap_or(5);
                ensure!(
                    (1..=10).contains(&limit),
                    "invalid_arguments: limit must be 1–10"
                );
                let domain_suffix = if let Some(domain) = args.source_domain {
                    ensure!(
                        args.category == search::Category::Web,
                        "invalid_arguments: a source domain requires a web search topic"
                    );
                    Some(format!(" site:{}", net::source_domain(&domain)?))
                } else {
                    None
                };
                match (args.query, args.queries) {
                    (Some(mut query), None) => {
                        if let Some(suffix) = domain_suffix {
                            ensure!(
                                !query.trim().is_empty(),
                                "invalid_arguments: a source domain requires a web search topic"
                            );
                            query.push_str(&suffix);
                        }
                        self.search(&query, args.locale.as_deref(), limit, args.category)
                            .await
                    }
                    (None, Some(mut queries)) => {
                        ensure!(
                            (1..=8).contains(&queries.len()),
                            "invalid_arguments: provide 1–8 queries in queries"
                        );
                        if let Some(suffix) = domain_suffix {
                            for query in &mut queries {
                                ensure!(
                                    !query.trim().is_empty(),
                                    "invalid_arguments: a source domain requires a web search topic"
                                );
                                query.push_str(&suffix);
                            }
                        }
                        self.search_batch(queries, args.locale.as_deref(), limit, args.category)
                            .await
                    }
                    _ => anyhow::bail!(
                        "invalid_arguments: provide either query or queries (not both)"
                    ),
                }
            }
            "web_fetch" => {
                let args: FetchArgs = argument(args)?;
                let url = web_url(&args.url)?;
                if let Some(target_id) = args.browser_target_id.as_deref() {
                    ensure!(
                        !target_id.trim().is_empty()
                            && target_id == target_id.trim()
                            && target_id.len() <= 128
                            && !target_id.bytes().any(|byte| matches!(byte, b'\r' | b'\n')),
                        "invalid_arguments: browser_target_id is invalid"
                    );
                    ensure!(
                        !args.download,
                        "invalid_arguments: browser_target_id cannot be used with download"
                    );
                    return self.fetch_with_browser_session(url, target_id).await;
                }
                if !args.download {
                    return Ok(net::fetch(url, None).await?.output());
                }
                let (page, bytes) = net::download(url.clone()).await?;
                let mut result = page.output();
                if page.status == 200 && !page.truncated {
                    let (path, sha256) = store::save_download(&self.state, &bytes)?;
                    result["status"] = json!("ok");
                    result["reason"] = Value::Null;
                    result["download"] = json!({"path":path,"bytes":bytes.len(),"sha256":sha256,"requested_url":url});
                } else if page.truncated || (200..300).contains(&page.status) {
                    result["reason"] = json!(if page.truncated {
                        "download_too_large"
                    } else {
                        "incomplete_representation"
                    });
                }
                Ok(result)
            }
            "web_read" => {
                let args: ReadArgs = argument(args)?;
                if let Some(target_id) = args.browser_target_id.as_deref() {
                    ensure!(
                        !target_id.trim().is_empty()
                            && target_id == target_id.trim()
                            && target_id.len() <= 128
                            && !target_id.bytes().any(|byte| matches!(byte, b'\r' | b'\n')),
                        "invalid_arguments: browser_target_id is invalid"
                    );
                }
                match (args.url, args.urls) {
                    (Some(url), None) => {
                        if let Some(extract) = args.extract {
                            ensure!(
                                args.browser_target_id.is_none(),
                                "invalid_arguments: browser_target_id cannot be combined with extract"
                            );
                            return self.extract(&url, extract.fields).await;
                        }
                        self.read_public(web_url(&url)?, args.browser_target_id.as_deref())
                            .await
                    }
                    (None, Some(urls)) => {
                        ensure!(
                            (1..=8).contains(&urls.len()),
                            "invalid_arguments: urls must contain 1–8 URLs"
                        );
                        ensure!(
                            args.extract.is_none(),
                            "invalid_arguments: urls cannot be combined with extract"
                        );
                        let started = tokio::time::Instant::now();
                        let parsed: Vec<url::Url> = urls
                            .iter()
                            .map(|u| web_url(u))
                            .collect::<Result<Vec<_>>>()?;
                        let target_id = args.browser_target_id.as_deref();
                        let mut pending: Vec<_> = parsed
                            .into_iter()
                            .map(|u| {
                                let label = u.to_string();
                                Some(Box::pin(async move {
                                    match self.read_public(u, target_id).await {
                                        Ok(val) => val,
                                        Err(err) => json!({
                                            "status": "unavailable",
                                            "url": label,
                                            "reason": err.to_string(),
                                        }),
                                    }
                                }))
                            })
                            .collect();
                        let mut ordered = vec![Value::Null; pending.len()];
                        while pending.iter().any(Option::is_some) {
                            let (idx, val) = std::future::poll_fn(|cx| {
                                for (idx, slot) in pending.iter_mut().enumerate() {
                                    if let Some(fut) = slot
                                        && let std::task::Poll::Ready(val) = fut.as_mut().poll(cx)
                                    {
                                        *slot = None;
                                        return std::task::Poll::Ready((idx, val));
                                    }
                                }
                                std::task::Poll::Pending
                            })
                            .await;
                            ordered[idx] = val;
                        }
                        Ok(json!({
                            "status": "ok",
                            "results": ordered,
                            "timing": {
                                "total_ms": started.elapsed().as_millis(),
                            }
                        }))
                    }
                    _ => anyhow::bail!("invalid_arguments: pass either url or urls"),
                }
            }
            "web_discover" => {
                let args: DiscoverArgs = argument(args)?;
                let page = net::fetch(web_url(&args.url)?, None).await?;
                content::discover(&page, args.offset.unwrap_or(0)).await
            }
            "web_crawl" => self.crawl(argument(args)?).await,
            "web_research" => self.research(argument(args)?).await,
            "web_monitor" => self.monitor(argument(args)?).await,
            "web_status" => {
                ensure!(
                    args.as_object().is_some_and(|args| args.is_empty()),
                    "invalid_arguments: web_status takes no parameters"
                );
                health::status(&self.state)
            }
            "web_evidence" => self.evidence(args),
            "web_extract" => {
                let args: extract::ExtractArgs = argument(args)?;
                self.extract(&args.url, args.fields).await
            }
            "web_verify" if args["action"] == "check" => self.evidence(args),
            "web_verify" => self.verify(args),
            "web_compare" => self.compare(args),
            "browser_session" => self.browser_session(args).await,
            _ => anyhow::bail!("unknown_tool"),
        }
    }

    async fn browser_session(&self, value: Value) -> Result<Value> {
        let args: BrowserSessionArgs = argument(value)?;
        let action = match args.action.trim() {
            "takeover" | "transfer" => "handoff",
            action => action,
        };
        ensure!(
            matches!(
                action,
                "list"
                    | "get"
                    | "create"
                    | "navigate"
                    | "snapshot"
                    | "screenshot"
                    | "monitor"
                    | "execute"
                    | "close"
                    | "handoff"
            ),
            "invalid_arguments: unsupported browser session action"
        );
        let session_id = args
            .session_id
            .as_deref()
            .or(args.browser_target_id.as_deref());
        ensure!(
            args.session_id
                .as_deref()
                .zip(args.browser_target_id.as_deref())
                .is_none_or(|(left, right)| left == right),
            "invalid_arguments: session_id and browser_target_id must match"
        );
        if let Some(url) = args.url.as_deref() {
            web_url(url)?;
        }
        if action == "navigate" {
            ensure!(
                args.url
                    .as_deref()
                    .is_some_and(|url| !url.trim().is_empty()),
                "invalid_arguments: browser session navigate requires url"
            );
        }
        if let Some(node_id) = args.target_node_id.as_deref() {
            ensure!(
                action == "handoff",
                "invalid_arguments: target_node_id requires handoff"
            );
            ensure!(
                !node_id.trim().is_empty()
                    && node_id == node_id.trim()
                    && node_id.len() <= 128
                    && !node_id.bytes().any(|byte| matches!(byte, b'\r' | b'\n')),
                "invalid_arguments: target_node_id is invalid"
            );
        }
        if matches!(
            action,
            "get" | "snapshot" | "screenshot" | "monitor" | "execute" | "close" | "handoff"
        ) {
            ensure!(
                session_id.is_some_and(|id| !id.trim().is_empty()),
                "invalid_arguments: browser session action requires session_id"
            );
        }
        if action == "execute" {
            ensure!(
                args.command.as_ref().is_some_and(Value::is_object),
                "invalid_arguments: browser session execute requires command"
            );
        }
        if args.command.is_some() {
            ensure!(
                matches!(action, "execute" | "handoff"),
                "invalid_arguments: command requires execute or handoff"
            );
        }
        if args.profile_id.is_some() {
            ensure!(
                action == "create",
                "invalid_arguments: profile_id requires create"
            );
        }
        for value in [
            args.session_id.as_deref(),
            args.browser_target_id.as_deref(),
            args.target_node_id.as_deref(),
            args.profile_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            ensure!(
                !value.trim().is_empty()
                    && value == value.trim()
                    && value.len() <= 128
                    && !value.bytes().any(|byte| matches!(byte, b'\r' | b'\n')),
                "invalid_arguments: browser session reference is invalid"
            );
        }
        if let Some(engine) = &args.engine {
            ensure!(
                matches!(
                    engine.as_str(),
                    "lightpanda" | "chromium_managed" | "chromium_relay"
                ),
                "invalid_arguments: unsupported browser session engine"
            );
            ensure!(
                matches!(action, "create" | "navigate"),
                "invalid_arguments: engine requires create or navigate"
            );
            if action == "navigate" {
                ensure!(
                    session_id.is_none(),
                    "invalid_arguments: engine cannot change an existing session"
                );
            }
        }
        let mut forwarded = json!({"action":action});
        let object = forwarded.as_object_mut().expect("browser session object");
        if let Some(id) = session_id {
            object.insert("session_id".into(), json!(id));
            object.insert("browser_target_id".into(), json!(id));
        }
        if let Some(url) = args.url {
            object.insert("url".into(), json!(url));
        }
        if let Some(node_id) = args.target_node_id {
            object.insert("target_node_id".into(), json!(node_id));
        }
        if let Some(profile_id) = args.profile_id {
            object.insert("profile_id".into(), json!(profile_id));
        }
        if let Some(engine) = args.engine {
            object.insert("engine".into(), json!(engine));
        }
        if let Some(command) = args.command {
            object.insert("command".into(), command);
        }
        if let Some(timeout_ms) = args.timeout_ms {
            ensure!(
                (1_000..=300_000).contains(&timeout_ms),
                "invalid_arguments: timeout_ms must be between 1000 and 300000"
            );
            object.insert("timeout_ms".into(), json!(timeout_ms));
        }
        let Some(response) = host::call("browser-session", forwarded).await else {
            return Ok(json!({
                "status":"unavailable",
                "reason":"host_capability_missing"
            }));
        };
        let mut result = response.result.unwrap_or_else(|| {
            json!({
                "status":"unavailable",
                "reason":response.trace["status"],
                "trace":response.trace
            })
        });
        redact_browser_session_value(&mut result);
        if result.is_object() {
            result["host_trace"] = response.trace;
        }
        Ok(result)
    }

    async fn fetch_with_browser_session(&self, url: url::Url, target_id: &str) -> Result<Value> {
        let Some(response) =
            host::call("browser", json!({"url":url,"browser_target_id":target_id})).await
        else {
            return Ok(json!({
                "status":"unavailable",
                "reason":"host_capability_missing",
                "url":url
            }));
        };
        let Some(data) = response.result else {
            return Ok(json!({
                "status":"unavailable",
                "reason":response.trace["status"],
                "url":url,
                "host_read":response.trace
            }));
        };
        let body = data["text"].as_str().context("host_invalid_response")?;
        let final_url = web_url(data["url"].as_str().context("host_invalid_response")?)?;
        Ok(json!({
            "status":"ok",
            "url":final_url,
            "http_status":200,
            "content_type":"text/markdown",
            "body":body,
            "truncated":data["truncated"],
            "reason":Value::Null,
            "method":"host_browser",
            "title":data["title"],
            "host_read":response.trace
        }))
    }

    async fn read(&self, requested: &url::Url, page: &net::Page) -> Result<Value> {
        let reading = content::read(page).await?;
        read_output(&store::open(&self.state)?, requested, page, &reading)
    }

    async fn read_public(&self, url: url::Url, browser_target_id: Option<&str>) -> Result<Value> {
        let mut db = store::open(&self.state)?;
        let session_bound = browser_target_id.is_some_and(|id| !id.trim().is_empty());
        // The version scopes the cache to the same HTTP user agent and extraction rules.
        let key = format!("{}\n{url}", env!("CARGO_PKG_VERSION"));
        // Session-backed reads may contain private content, so never reuse or populate the
        // anonymous public read cache for them.
        let cached = (!session_bound)
            .then(|| store::CachedRead::lookup(&db, &key))
            .transpose()?
            .flatten();
        let conditions = cached
            .as_ref()
            .map(|(_, saved)| (&saved.target, &saved.validators));
        let fetch_started = tokio::time::Instant::now();
        let deadline = fetch_started + net::FETCH_TIMEOUT;
        let mut page = if session_bound {
            net::Page::browser_placeholder(url.clone())
        } else {
            net::fetch_conditional(url.clone(), conditions).await?
        };
        let mut fetch_ms = fetch_started.elapsed().as_millis();
        if let Some((entry, mut saved)) = cached {
            if let Some((snapshot, validators)) = saved.snapshot(&db, &url, &page) {
                saved.validators = validators;
                saved.update_if_match(&db, &key, &entry)?;
                health::cache_hit();
                let mut output = reading_json(
                    &saved.source_id,
                    &snapshot.sha256,
                    &snapshot.body,
                    &snapshot.metadata,
                );
                output["cache_hit"] = json!(true);
                output["validated_at"] = json!(page.retrieved_at);
                output["timing"] = json!({"fetch_ms":fetch_ms,"extract_ms":0});
                return Ok(output);
            }
            store::CachedRead::remove_if_match(&db, &key, &entry)?;
            if page.status == 304 {
                page = tokio::time::timeout_at(deadline, net::fetch_conditional(url.clone(), None))
                    .await
                    .context("timeout")??;
                fetch_ms = fetch_started.elapsed().as_millis();
            }
        }
        if page.status == 304 {
            return Ok(
                json!({"status":"unavailable","reason":"unexpected_not_modified","url":page.url,"http_status":304,
                    "timing":{"fetch_ms":fetch_ms,"extract_ms":0}}),
            );
        }
        let extract_started = tokio::time::Instant::now();
        let reading = content::read_with_host_target(&mut page, browser_target_id).await?;
        let extract_ms = extract_started.elapsed().as_millis();
        let mut output = read_output(&db, &url, &page, &reading)?;
        if page.status == 200
            && !page.truncated
            && !page.validators.is_empty()
            && matches!(reading.method, "http" | "http_markdown" | "http_pdf")
            && !reading.truncated
            && !session_bound
            && reading.host_trace.is_none()
            && (!cfg!(feature = "blitz") || !reading.attempts.contains(&"blitz_unavailable"))
            && let Some(source_id) = output["source_id"].as_str()
        {
            store::CachedRead {
                target: page.url,
                validators: page.validators,
                source_id: source_id.to_owned(),
            }
            .replace(&mut db, &key)?;
        }
        output["cache_hit"] = json!(false);
        output["timing"] = json!({"fetch_ms":fetch_ms,"extract_ms":extract_ms});
        Ok(output)
    }
}

fn read_output(
    db: &store::Db,
    requested: &url::Url,
    page: &net::Page,
    reading: &content::Reading,
) -> Result<Value> {
    let Some(body) = reading.body.as_deref() else {
        return Ok(
            json!({"status":"unavailable","reason":reading.reason, "url":page.url,
            "http_status":page.status, "attempts":reading.attempts,"host_read":reading.host_trace}),
        );
    };
    let metadata = store::reading_metadata(requested, page, reading);
    let source = store::save_snapshot(db, body, &metadata)?;
    Ok(reading_json(&source.id, &source.sha256, body, &metadata))
}

fn reading_json(id: &str, sha256: &str, body: &str, metadata: &Value) -> Value {
    let display = wire_slice(body, 20_000, 22_000);
    let mut output = json!({"status":"ok","source_id":id,"citation_url":metadata["citation_url"],
        "title":metadata["title"],"canonical_url":metadata["canonical_url"],
        "published_at":metadata["published_at"],"retrieved_at":metadata["retrieved_at"],
        "content_type":metadata["content_type"],"sha256":sha256,
        "method":metadata["method"],"markdown":display,"truncated":display.len() < body.len(),
        "content_truncated":metadata["content_truncated"],
        "next_offset":(display.len() < body.len()).then_some(display.len()),
        "attempts":metadata["attempts"],"host_read":metadata["host_read"]});
    if let Some(pdf) = metadata.get("pdf") {
        output["pdf"] = pdf.clone();
    }
    output
}

fn redact_browser_session_value(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(redact_browser_session_value),
        Value::Object(object) => {
            let sensitive: Vec<_> = object
                .keys()
                .filter(|key| {
                    matches!(
                        key.to_ascii_lowercase().replace('-', "_").as_str(),
                        "cookie"
                            | "cookies"
                            | "set_cookie"
                            | "headers"
                            | "authorization"
                            | "password"
                            | "secret"
                            | "api_key"
                            | "client_secret"
                            | "private_key"
                            | "token"
                            | "tokens"
                            | "access_token"
                            | "refresh_token"
                            | "credentials"
                            | "username"
                            | "proxy"
                            | "local_storage"
                            | "session_storage"
                    )
                })
                .cloned()
                .collect();
            for key in sensitive {
                object.remove(&key);
            }
            object.values_mut().for_each(redact_browser_session_value);
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

pub(crate) fn site(url: &url::Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let host = host.strip_prefix("www.").unwrap_or(host);
    psl::domain_str(host).unwrap_or(host).to_owned()
}

pub fn slice(text: &str, offset: usize, limit: usize) -> &str {
    &text[offset..text.floor_char_boundary(offset.saturating_add(limit).min(text.len()))]
}

pub(crate) fn wire_slice(text: &str, byte_limit: usize, escaped_limit: usize) -> &str {
    let mut escaped_bytes = 0;
    let mut end = 0;
    for ch in slice(text, 0, byte_limit).chars() {
        escaped_bytes += match ch {
            '\u{0000}'..='\u{001f}' => 6,
            '"' | '\\' => 2,
            _ => ch.len_utf8(),
        };
        if escaped_bytes > escaped_limit {
            break;
        }
        end += ch.len_utf8();
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_section_named_content_does_not_replace_a_whole_document() -> Result<()> {
        let page = net::Page {
            url: web_url("https://docs.example.com/standard")?,
            status: 200,
            content_type: "text/html".into(),
            text: Some(format!(
                "<body><h1>Protocol</h1><div id='content'><p>Representation metadata.</p></div><section><h2>Rate limits</h2><p>{}</p><p>Clients should honor Retry-After.</p></section></body>",
                "The protocol specifies multiple response conditions. ".repeat(10)
            )),
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            pdf: None,
            conditional_request: false,
        };
        let reading = content::read(&page).await?;
        let body = reading.body.unwrap();
        assert!(body.contains("Representation metadata."));
        assert!(body.contains("Clients should honor Retry-After."));
        Ok(())
    }

    #[tokio::test]
    async fn read_cache_requires_matched_304_and_intact_evidence() -> Result<()> {
        use reqwest::header::{CACHE_CONTROL, ETAG, HeaderMap, HeaderValue};
        let url = web_url("https://example.com/article")?;
        let temp = tempfile::tempdir()?;
        let mut db = store::open(temp.path())?;
        let mut headers = HeaderMap::new();
        headers.insert(ETAG, HeaderValue::from_static("\"stable\""));
        let mut page = net::Page {
            url: url.clone(),
            status: 200,
            content_type: "text/html".into(),
            text: Some(format!(
                "<main><h1>Evidence</h1><p>{}</p></main>",
                "Visible article text. ".repeat(15)
            )),
            truncated: false,
            retrieved_at: "2026-12-04T00:00:00Z".into(),
            retry_after: None,
            redirects: vec![],
            validators: net::Validators::from_headers(&headers),
            pdf: None,
            conditional_request: false,
        };
        let result = read_output(&db, &url, &page, &content::read(&page).await?)?;
        assert_eq!(result["method"], "http_markdown");
        let saved = store::CachedRead {
            target: url.clone(),
            validators: page.validators.clone(),
            source_id: result["source_id"].as_str().unwrap().into(),
        };
        saved.replace(&mut db, "test")?;
        let (_, saved) = store::CachedRead::lookup(&db, "test")?.unwrap();
        page.status = 304;
        page.validators = Default::default();
        assert!(saved.snapshot(&db, &url, &page).is_none());
        page.conditional_request = true;
        let (snapshot, renewed) = saved.snapshot(&db, &url, &page).unwrap();
        assert!(!renewed.is_empty());
        assert_eq!(
            reading_json(
                &saved.source_id,
                &snapshot.sha256,
                &snapshot.body,
                &snapshot.metadata
            ),
            result
        );
        page.url.set_path("/different");
        assert!(saved.snapshot(&db, &url, &page).is_none());
        page.url = url.clone();
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        page.validators = net::Validators::from_headers(&headers);
        assert!(saved.snapshot(&db, &url, &page).is_none());
        page.validators = Default::default();
        db.corrupt_source_body(&saved.source_id)?;
        assert!(saved.snapshot(&db, &url, &page).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn runtime_monitor_exposes_the_same_local_status_as_mcp_status() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        assert_eq!(
            engine.call("web_status", json!({})).await?,
            engine
                .call("web_monitor", json!({"action":"runtime"}))
                .await?
        );
        Ok(())
    }

    #[tokio::test]
    async fn browser_session_tool_forwards_handoff_without_returning_credentials() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let (host, mut requests) = Host::channel();
        let call = host.scope(engine.call(
            "browser_session",
            json!({"action":"transfer","session_id":"tab-1","target_node_id":"family-2"}),
        ));
        let broker = async {
            requests
                .recv()
                .await
                .unwrap()
                .reply
                .send(Ok(
                    json!({"capabilities":[{"id":"relay/browser","kind":"browser-session"}]}),
                ))
                .unwrap();
            let request = requests.recv().await.unwrap();
            assert_eq!(request.params["arguments"]["action"], "handoff");
            assert_eq!(request.params["arguments"]["browser_target_id"], "tab-1");
            assert_eq!(request.params["arguments"]["target_node_id"], "family-2");
            request
                .reply
                .send(Ok(json!({
                    "status":"ok",
                    "id":"tab-1",
                    "node":"family-node",
                    "cookies":[{"name":"sid","value":"private"}]
                })))
                .unwrap();
        };
        let (result, _) = tokio::join!(call, broker);
        let result = result?;
        assert_eq!(result["status"], "ok");
        assert!(result.get("cookies").is_none());
        assert_eq!(result["host_trace"]["kind"], "browser-session");
        Ok(())
    }

    #[tokio::test]
    async fn browser_session_rejects_profile_changes_on_existing_sessions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let error = engine
            .call(
                "browser_session",
                json!({
                    "action":"navigate",
                    "session_id":"tab-1",
                    "profile_id":"private"
                }),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().starts_with("invalid_arguments"));
        Ok(())
    }

    #[tokio::test]
    async fn browser_session_accepts_get_and_screenshot_actions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let (host, mut requests) = Host::channel();
        let call = host.scope(engine.call(
            "browser_session",
            json!({"action":"get","browser_target_id":"tab-1"}),
        ));
        let broker = async {
            requests
                .recv()
                .await
                .unwrap()
                .reply
                .send(Ok(
                    json!({"capabilities":[{"id":"relay/browser","kind":"browser-session"}]}),
                ))
                .unwrap();
            let request = requests.recv().await.unwrap();
            assert_eq!(
                request.params["arguments"],
                json!({
                    "action":"get",
                    "session_id":"tab-1",
                    "browser_target_id":"tab-1"
                })
            );
            request
                .reply
                .send(Ok(
                    json!({"status":"active","id":"tab-1","engine":"chromium_relay"}),
                ))
                .unwrap();
        };
        let (result, _) = tokio::join!(call, broker);
        let result = result?;
        assert_eq!(result["status"], "active");
        assert_eq!(result["host_trace"]["status"], "ok");
        Ok(())
    }

    #[tokio::test]
    async fn web_fetch_reuses_browser_session_for_rendered_reads() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let (host, mut requests) = Host::channel();
        let call = host.scope(engine.call(
            "web_fetch",
            json!({"url":"https://example.org/private","browser_target_id":"tab-7"}),
        ));
        let broker = async {
            requests
                .recv()
                .await
                .unwrap()
                .reply
                .send(Ok(
                    json!({"capabilities":[{"id":"relay/browser","kind":"browser"}]}),
                ))
                .unwrap();
            let request = requests.recv().await.unwrap();
            assert_eq!(request.params["arguments"]["browser_target_id"], "tab-7");
            request
                .reply
                .send(Ok(json!({
                    "status":"ok",
                    "url":"https://example.org/private",
                    "title":"Private",
                    "text":"Authenticated rendered text from the browser session.",
                    "truncated":false
                })))
                .unwrap();
        };
        let (result, _) = tokio::join!(call, broker);
        let result = result?;
        assert_eq!(result["method"], "host_browser");
        assert_eq!(
            result["body"],
            "Authenticated rendered text from the browser session."
        );
        Ok(())
    }

    #[test]
    fn access_notices_are_distinct_from_normal_articles() {
        let doc = scraper::Html::parse_document("<form id='captcha'></form>");
        assert_eq!(
            content::access_issue(&doc, "Security check"),
            Some("captcha_required")
        );
        let empty = scraper::Html::parse_document("");
        assert_eq!(
            content::access_issue(&empty, "WAF logs and how to read them"),
            None
        );
        assert_eq!(
            content::access_issue(&empty, "Sucuri Website Firewall - Access Denied"),
            Some("waf_blocked")
        );
        assert_eq!(
            content::access_issue(&empty, "Content not available in your region"),
            Some("geo_restricted")
        );
        assert_eq!(
            content::access_issue(&empty, "Robot or human?"),
            Some("bot_blocked")
        );
    }

    #[test]
    fn browser_session_results_do_not_expose_profile_material() {
        let mut value = json!({
            "id":"tab-1",
            "cookies":[{"name":"sid","value":"private"}],
            "nested":{"authorization":"Bearer private","api-key":"private","title":"Safe"},
            "Cookie":"private"
        });
        redact_browser_session_value(&mut value);
        assert_eq!(value, json!({"id":"tab-1","nested":{"title":"Safe"}}));
    }

    #[test]
    fn downloaded_file_is_atomically_saved_by_content_hash() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let content = b"\0\xFF%PDF-1.4\n";
        let first = store::save_download(dir.path(), content)?;
        assert_eq!(first, store::save_download(dir.path(), content)?);
        assert_eq!(
            first.0.parent(),
            Some(dir.path().join("downloads").as_path())
        );
        assert_eq!(first.1, store::hash(content));
        assert_eq!(std::fs::read(first.0)?, content);
        Ok(())
    }

    #[tokio::test]
    async fn reading_keeps_outer_heading_and_valid_section_links() -> Result<()> {
        let url = web_url("https://docs.example.com/guide")?;
        let page = net::Page {
            url,
            status: 200,
            content_type: "text/html".into(),
            text: Some(format!(
                "<h1>Public Guide</h1><p id='subtitle'>Current edition</p><main>\
                 <template shadowrootmode='open'><style>slot {{ display: none; }}</style></template>\
                 <h2>Settings<a class='headerlink' href='#settings'>¶</a></h2>\
                 <p>{}<a href='#settings'>Settings</a><a href='javascript:void(0)'>unsafe</a></p>\
                 <code>display: none</code></main>",
                "The default options are ready to use. ".repeat(6)
            )),
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Default::default(),
            pdf: None,
            conditional_request: false,
        };
        let reading = content::read(&page).await?;
        assert_eq!(reading.attempts, ["http"]);
        let body = reading.body.unwrap();
        assert!(body.starts_with("# Public Guide\n\nCurrent edition\n\n## Settings"));
        assert!(body.contains("[Settings](https://docs.example.com/guide#settings)"));
        assert!(body.contains("display: none"));
        assert!(!body.contains('¶') && !body.contains("javascript:"));
        Ok(())
    }

    #[tokio::test]
    async fn inline_quote_list_is_readable_and_citable_without_a_browser() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let url = web_url("https://example.org/quotes")?;
        let html = r#"<title>Quotes</title><body><a href="/login">Login</a>
            <script src="/jquery.js"></script><script>
            var data = [{"author":{"name":"A. Writer"},"text":"A ]; in a quote. \u4e2d"}];
            for (var i in data) {
                var d = data[i];
                document.write("<div class='quote'><span class='text'>" + d['text'] + "</span><span>by <small class='author'>" + d['author']['name'] + "</small></span></div>");
            }
            </script></body>"#;
        let mut page = net::Page {
            url: url.clone(),
            status: 200,
            content_type: "text/html".into(),
            text: Some(html.into()),
            truncated: false,
            retrieved_at: "2026-12-05T00:00:00Z".into(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            pdf: None,
            conditional_request: false,
        };
        let result = engine.read(&url, &page).await?;
        assert_eq!(result["status"], "ok");
        assert_eq!(result["method"], "http_inline_data");
        assert_eq!(result["attempts"], json!(["http", "inline_data"]));
        assert_eq!(result["citation_url"], url.as_str());
        let markdown = result["markdown"].as_str().unwrap();
        assert!(markdown.contains("A. Writer") && !markdown.contains("Login"));
        let evidence = engine
            .call(
                "web_evidence",
                json!({"source_id":result["source_id"],"quote":"in a quote. 中"}),
            )
            .await?;
        assert_eq!(evidence["verified"], true);

        page.text = Some(html.replace("<script>\n", "<div hidden><script>\n"));
        assert_eq!(content::read(&page).await?.reason, Some("render_required"));
        page.text = Some(html.replace("\"author\":", "author:"));
        assert_eq!(content::read(&page).await?.reason, Some("render_required"));
        Ok(())
    }

    #[tokio::test]
    async fn saved_chinese_quote_feed_and_script_shell() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let url = web_url("https://docs.example.com/sample")?;
        let mut page = net::Page {
            url: url.clone(),
            status: 200,
            content_type: "text/html".into(),
            text: Some(
                include_str!("../tests/fixtures/visible.html")
                    .replace("<style>", "<!--")
                    .replace("</style>", "-->"),
            ),
            truncated: false,
            retrieved_at: "2026-12-04T00:00:00Z".into(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            pdf: None,
            conditional_request: false,
        };
        let read = engine.read(&url, &page).await?;
        assert_eq!(read["published_at"], "2026-12-04T00:00:00Z");
        let markdown = read["markdown"].as_str().unwrap();
        assert!(!markdown.contains("NOISE MENU"));
        assert!(markdown.contains("https://docs.example.com/about"));
        assert!(markdown.contains("const VALUE: u8 = 42;"));
        assert!(markdown.contains("| Key"));
        let quote = "这段正文包含可逐字核对的证据。";
        let evidence = engine
            .call(
                "web_evidence",
                json!({"source_id":read["source_id"],"quote":quote}),
            )
            .await?;
        assert_eq!(evidence["verified"], true);
        assert_eq!(evidence["metadata"]["published_at"], read["published_at"]);
        let a = evidence["start_offset"].as_u64().unwrap() as usize;
        let b = evidence["end_offset"].as_u64().unwrap() as usize;
        assert_eq!(&markdown[a..b], quote);
        page.text =
            Some("<title>Demo</title><main id='app'></main><script src='/app.js'></script>".into());
        let reading = content::read(&page).await?;
        assert_eq!(reading.reason, Some("render_required"));
        page.content_type = "application/atom+xml".into();
        page.text = Some(
            r#"<feed xmlns="http://www.w3.org/2005/Atom"><entry>
          <title>中文</title><link href="/post"/></entry></feed>"#
                .into(),
        );
        let feed = content::discover(&page, 0).await?;
        assert_eq!(feed["items"][0]["url"], "https://docs.example.com/post");
        assert!(web_url("http://169.254.169.254/").is_err());
        assert!(web_url("https://docs.example.com:8080/").is_err());
        assert!(net::link(&url, "//localhost/").is_none());
        Ok(())
    }
}
