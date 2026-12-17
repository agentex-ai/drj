use anyhow::{Context, Result, ensure};
use drj::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    process::Command,
    task::JoinSet,
    time::{sleep, timeout},
};

const TOP: usize = 10;

#[derive(Deserialize)]
struct Dataset {
    version: u8,
    search: Vec<Search>,
    read: Vec<Read>,
    crawl: Vec<Crawl>,
    research: Vec<Research>,
}

#[derive(Deserialize)]
struct Search {
    id: String,
    query: String,
    locale: String,
    gold: Vec<Judgment>,
}

#[derive(Deserialize)]
struct Judgment {
    url: String,
    grade: u8,
}

#[derive(Deserialize)]
struct Read {
    id: String,
    url: String,
    include: Vec<String>,
    exclude: Vec<String>,
}

#[derive(Deserialize)]
struct Crawl {
    id: String,
    url: String,
    gold: Vec<String>,
    limit: usize,
}

#[derive(Deserialize)]
struct Research {
    id: String,
    query: String,
    locale: String,
    include: Vec<String>,
    sources: Vec<String>,
    #[serde(default)]
    equivalent_sources: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Record {
    lane: String,
    id: String,
    tool: String,
    status: String,
    elapsed_ms: u64,
    output: Value,
}

struct Options {
    dataset: Arc<Dataset>,
    ddgs: PathBuf,
    ddgs_backend: String,
    crawl4ai: PathBuf,
    scratch: PathBuf,
    brave: Option<String>,
    firecrawl: Option<String>,
}

#[derive(Clone, Copy)]
enum Case {
    Search(usize),
    Read(usize),
    Crawl(usize),
    Research(usize),
    SeededResearch(usize),
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_default();
    match mode.as_str() {
        "--render-worker" => return drj::render_worker(),
        "--pdf-worker" => return drj::pdf_worker(),
        "extract-html" => {
            ensure!(
                args.next().is_none(),
                "extract-html reads UTF-8 HTML from stdin"
            );
            let result = drj::benchmark_read_html(std::io::stdin()).await?;
            println!("{}", serde_json::to_string(&result)?);
            return Ok(());
        }
        "extract-pdf" => {
            ensure!(
                args.next().is_none(),
                "extract-pdf reads raw PDF bytes from stdin"
            );
            let result = drj::benchmark_read_pdf(std::io::stdin()).await?;
            println!("{}", serde_json::to_string(&result)?);
            return Ok(());
        }
        "offline-bench" => {
            let iters = args
                .next()
                .map(|v| v.parse::<usize>())
                .transpose()?
                .unwrap_or(200);
            ensure!(args.next().is_none(), "usage: direnjie-bench offline-bench [ITERS]");
            let result = drj::benchmark_offline_features(iters).await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            return Ok(());
        }
        _ => {}
    }
    if mode == "--help" || mode.is_empty() {
        println!(
            "direnjie-bench run CASES.json OUTPUT_DIR [--ddgs EXE] [--ddgs-backend BACKEND] [--crawl4ai EXE] [--commercial] [--seeded-research] [--jobs N]\ndirenjie-bench score CASES.json RAW.jsonl OUTPUT_DIR [ANNOTATIONS.tsv]\ndirenjie-bench extract-html < SOURCE.html"
        );
        return Ok(());
    }
    ensure!(
        matches!(mode.as_str(), "run" | "score"),
        "unknown mode; use --help"
    );
    let path = args.next().context("missing CASES.json")?;
    let data = std::fs::read(path)?;
    let dataset: Dataset = serde_json::from_slice(&data)?;
    ensure!(dataset.version == 1, "unsupported corpus version");
    let mut case_ids = BTreeSet::new();
    let ids = dataset
        .search
        .iter()
        .map(|case| &case.id)
        .chain(dataset.read.iter().map(|case| &case.id))
        .chain(dataset.crawl.iter().map(|case| &case.id))
        .chain(dataset.research.iter().map(|case| &case.id));
    for id in ids {
        ensure!(
            !id.is_empty()
                && id.len() <= 48
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                && case_ids.insert(id),
            "case IDs must be unique and contain only ASCII letters, digits, - or _"
        );
    }
    let fingerprint = format!("{:x}", Sha256::digest(&data));
    if mode == "score" {
        let raw = args.next().context("missing RAW.jsonl")?;
        let output = PathBuf::from(args.next().context("missing OUTPUT_DIR")?);
        let annotations = args.next().map(std::fs::read_to_string).transpose()?;
        ensure!(args.next().is_none(), "unexpected extra arguments");
        let records = read_records(Path::new(&raw))?;
        return report(
            &output,
            &dataset,
            &records,
            &fingerprint,
            annotations.as_deref(),
        );
    }
    let started = jiff::Timestamp::now();
    let binary_fingerprint = format!(
        "{:x}",
        Sha256::digest(std::fs::read(std::env::current_exe()?)?)
    );
    let output = PathBuf::from(args.next().context("missing OUTPUT_DIR")?);
    std::fs::create_dir_all(&output)?;
    ensure!(
        !output.join("raw.jsonl").exists(),
        "choose a new output folder to preserve prior results"
    );
    let workspace = tempfile::tempdir()?;
    let mut options = Options {
        dataset: Arc::new(dataset),
        scratch: workspace.path().to_owned(),
        ddgs: "ddgs".into(),
        ddgs_backend: "auto".into(),
        crawl4ai: "crwl".into(),
        brave: None,
        firecrawl: None,
    };
    let mut commercial = false;
    let mut seeded_research = false;
    let mut jobs = 3;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--ddgs" => {
                options.ddgs =
                    std::fs::canonicalize(args.next().context("missing DDGS executable")?)?
            }
            "--ddgs-backend" => {
                options.ddgs_backend = args.next().context("missing DDGS backend")?
            }
            "--crawl4ai" => {
                options.crawl4ai =
                    std::fs::canonicalize(args.next().context("missing Crawl4AI executable")?)?
            }
            "--jobs" => jobs = args.next().context("missing number of jobs")?.parse()?,
            "--commercial" => commercial = true,
            "--seeded-research" => seeded_research = true,
            _ => anyhow::bail!("unknown option {flag}"),
        }
    }
    ensure!((1..=8).contains(&jobs), "jobs must be 1–8");
    if commercial {
        options.brave = std::env::var("BRAVE_SEARCH_API_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty());
        options.firecrawl = std::env::var("FIRECRAWL_API_KEY")
            .ok()
            .filter(|key| !key.trim().is_empty());
    }
    let options = Arc::new(options);
    let data = &options.dataset;
    let mut cases = (0..data.crawl.len())
        .map(Case::Crawl)
        .chain((0..data.research.len()).map(Case::Research))
        .chain(
            (0..if seeded_research {
                data.research.len()
            } else {
                0
            })
                .map(Case::SeededResearch),
        )
        .chain((0..data.read.len()).map(Case::Read))
        .chain((0..data.search.len()).map(Case::Search));
    let mut output_file = BufWriter::new(std::fs::File::create_new(output.join("raw.jsonl"))?);
    let mut active = JoinSet::new();
    let mut records = Vec::new();
    for _ in 0..jobs {
        if let Some(case) = cases.next() {
            active.spawn(run_case(options.clone(), case, commercial));
        }
    }
    while let Some(batch) = active.join_next().await {
        for record in batch? {
            serde_json::to_writer(&mut output_file, &record)?;
            writeln!(output_file)?;
            eprintln!(
                "{} {} {} {} ms",
                record.id, record.tool, record.status, record.elapsed_ms
            );
            records.push(record);
        }
        output_file.flush()?;
        if let Some(case) = cases.next() {
            active.spawn(run_case(options.clone(), case, commercial));
        }
    }
    std::fs::write(
        output.join("run.json"),
        serde_json::to_string_pretty(&json!({
            "started_at_utc":started.to_string(),"finished_at_utc":jiff::Timestamp::now().to_string(),
            "os":std::env::consts::OS,"arch":std::env::consts::ARCH,"candidate_version":env!("CARGO_PKG_VERSION"),
            "benchmark_binary_sha256":binary_fingerprint,
            "shared_search_provider_health":true,
            "shared_reference_catalog_cache":true,
            "host_capabilities":"disabled","commercial":commercial,
            "seeded_research":seeded_research,
            "corpus_sha256":fingerprint,"parallel_cases":jobs,"cold_cache":true,"search_limit":TOP,
            "search_timeout_seconds":24,"read_timeout_seconds":24,"crawl_timeout_seconds":85,
            "research_timeout_seconds":40,"crawl_depth":3,"ddgs_settings":{"backend":options.ddgs_backend},
            "crawl4ai_settings":{"cache":"bypass","browser":"chromium","strategy":"bfs","robots":true}
        }))?,
    )?;
    report(&output, data, &records, &fingerprint, None)
}

async fn run_case(options: Arc<Options>, case: Case, commercial: bool) -> Vec<Record> {
    let data = &options.dataset;
    let scratch = &options.scratch;
    match case {
        Case::Search(index) => {
            let case = &data.search[index];
            let engine = Engine::new(scratch.join("search-session"));
            let region = competitor_region(&case.locale);
            let ddgs_output = scratch.join(format!("{}.json", case.id));
            let args = [
                "text",
                "-q",
                case.query.as_str(),
                "-r",
                &region,
                "-m",
                "10",
                "-b",
                options.ddgs_backend.as_str(),
                "-nc",
            ];
            let first = capture("search", &case.id, "drj", 24, async {
                engine
                    .call(
                        "web_search",
                        json!({"query":case.query,"locale":case.locale,"limit":TOP}),
                    )
                    .await
            });
            let second = capture("search", &case.id, "ddgs", 24, async {
                external(&options.ddgs, &args, "-o", &ddgs_output).await?;
                if !ddgs_output.exists() {
                    return Ok(json!({"status":"no_results"}));
                }
                let hits = json_file(&ddgs_output)?;
                let results = hits
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(TOP)
                    .map(|row| {
                        json!({
                            "url":row["href"],"title":row["title"],"snippet":row["body"]
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(
                    json!({"status":if results.is_empty() {"no_results"} else {"ok"},"results":results}),
                )
            });
            let optional = async {
                if !commercial {
                    return None;
                }
                Some(
                    capture("search", &case.id, "brave", 24, async {
                        let Some(key) = options.brave.as_deref() else {
                            return Ok(json!({"status":"skipped","reason":"missing_credential"}));
                        };
                        brave(case, key).await
                    })
                    .await,
                )
            };
            let (a, b, c) = tokio::join!(first, second, optional);
            [Some(a), Some(b), c].into_iter().flatten().collect()
        }
        Case::Read(index) => {
            let case = &data.read[index];
            let engine = Engine::new(scratch.join(&case.id));
            let first = capture(
                "read",
                &case.id,
                "drj",
                24,
                engine.call("web_read", json!({"url":case.url})),
            );
            let second = capture("read", &case.id, "crawl4ai", 24, async {
                crawl4ai(&options, &case.id, &case.url, None).await
            });
            let optional = async {
                if !commercial {
                    return None;
                }
                Some(
                    capture("read", &case.id, "firecrawl", 24, async {
                        let Some(key) = options.firecrawl.as_deref() else {
                            return Ok(json!({"status":"skipped","reason":"missing_credential"}));
                        };
                        firecrawl(&case.url, key).await
                    })
                    .await,
                )
            };
            let (a, b, c) = tokio::join!(first, second, optional);
            [Some(a), Some(b), c].into_iter().flatten().collect()
        }
        Case::Crawl(index) => {
            let case = &data.crawl[index];
            let engine = Engine::new(scratch.join(&case.id));
            let first = capture("crawl", &case.id, "drj", 85, run_crawl(&engine, case));
            let second = capture("crawl", &case.id, "crawl4ai", 85, async {
                crawl4ai(&options, &case.id, &case.url, Some(case.limit)).await
            });
            let (a, b) = tokio::join!(first, second);
            vec![a, b]
        }
        Case::Research(index) | Case::SeededResearch(index) => {
            let seeded = matches!(case, Case::SeededResearch(_));
            let case = &data.research[index];
            let engine = Engine::new(scratch.join("search-session"));
            let lane = if seeded {
                "research_seeded"
            } else {
                "research"
            };
            vec![capture(lane, &case.id, "drj", 40, async {
                let mut args = json!({"query":case.query,"locale":case.locale,"trace":true});
                if seeded { args["urls"] = json!(case.sources); }
                let mut result = engine.call("web_research", args).await?;
                if let Some(excerpts) = result["evidence"].as_array_mut() {
                    for excerpt in excerpts {
                        let verification = engine.call("web_evidence", json!({
                            "source_id":excerpt["source_id"], "quote":excerpt["text_span"], "offset":excerpt["start_offset"]
                        })).await?;
                        let exact = verification["verified"] == true && verification["start_offset"] == excerpt["start_offset"]
                            && verification["end_offset"] == excerpt["end_offset"] && verification["sha256"] == excerpt["sha256"]
                            && verification["metadata"]["citation_url"] == excerpt["citation_url"];
                        excerpt["quote_verified"] = json!(exact);
                        excerpt["pdf_location_verified"] = json!(exact
                            && excerpt["pdf_location"].is_object()
                            && verification["pdf_location"] == excerpt["pdf_location"]);
                    }
                }
                Ok(result)
            }).await]
        }
    }
}

async fn capture(
    lane: &str,
    id: &str,
    tool: &str,
    budget: u64,
    operation: impl Future<Output = Result<Value>>,
) -> Record {
    let start = Instant::now();
    let output = match timeout(Duration::from_secs(budget), operation).await {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({"status":"error","reason":error.to_string()}),
        Err(_) => json!({"status":"timeout","reason":"benchmark_deadline"}),
    };
    Record {
        lane: lane.into(),
        id: id.into(),
        tool: tool.into(),
        status: output["status"].as_str().unwrap_or("error").into(),
        elapsed_ms: start.elapsed().as_millis() as u64,
        output,
    }
}

fn competitor_region(locale: &str) -> String {
    let (language, country) = locale.split_once('-').unwrap_or(("en", "US"));
    format!("{country}-{language}").to_ascii_lowercase()
}

async fn external(path: &Path, args: &[&str], flag: &str, output: &Path) -> Result<()> {
    let mut command = Command::new(path);
    command
        .args(args)
        .arg(flag)
        .arg(output)
        .env("PYTHONUTF8", "1")
        .env("NO_COLOR", "1")
        .env("LITELLM_LOCAL_MODEL_COST_MAP", "True")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let reply = command.output().await.with_context(|| {
        format!(
            "could_not_start_{}",
            path.file_stem().unwrap_or_default().to_string_lossy()
        )
    })?;
    let stdout = String::from_utf8_lossy(&reply.stdout);
    let stderr = String::from_utf8_lossy(&reply.stderr);
    let messages = format!("{stderr}\n{stdout}");
    ensure!(
        !messages.contains("TimeoutException:") || output.exists(),
        "competitor_timeout"
    );
    ensure!(
        !messages.contains("RatelimitException:") || output.exists(),
        "competitor_rate_limited"
    );
    ensure!(
        reply.status.success(),
        "competitor_exit_{}: {}",
        reply.status.code().unwrap_or(-1),
        drj::slice(messages.trim(), 0, 600)
    );
    Ok(())
}

fn json_file(path: &Path) -> Result<Value> {
    ensure!(
        path.metadata()?.len() <= 64 * 1024 * 1024,
        "competitor_output_too_large"
    );
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

async fn crawl4ai(options: &Options, id: &str, url: &str, limit: Option<usize>) -> Result<Value> {
    let output = options.scratch.join(format!("{id}-crawl4ai.json"));
    let mut args = vec![url, "-o", "all", "-bc", "-c", "check_robots_txt=true"];
    let count = limit.unwrap_or(0).to_string();
    if limit.is_some() {
        args.extend(["--deep-crawl", "bfs", "--max-pages", &count]);
    }
    external(&options.crawl4ai, &args, "-O", &output).await?;
    let raw = json_file(&output)?;
    if let Some(limit) = limit {
        let raw = raw
            .as_array()
            .or_else(|| raw["results"].as_array())
            .context("competitor_crawl_result_shape")?;
        let results = raw
            .iter()
            .map(|item| {
                json!({"url":item["url"],"final_url":item["redirected_url"],
            "status":if item["success"] == true {"ok"} else {"unavailable"},
            "reason":item["error_message"]})
            })
            .collect::<Vec<_>>();
        return Ok(
            json!({"status":status_for(&results[..limit.min(results.len())]),"results":results}),
        );
    }
    let markdown = raw["markdown"]
        .as_str()
        .or_else(|| raw["markdown"]["raw_markdown"].as_str())
        .unwrap_or_default();
    Ok(
        json!({"status":if raw["success"] == true && !markdown.trim().is_empty() {"ok"} else {"unavailable"},
        "citation_url":raw["redirected_url"].as_str().or_else(|| raw["url"].as_str()),"http_status":raw["status_code"],
        "markdown":drj::slice(markdown, 0, 20_000),"reason":raw["error_message"]}),
    )
}

async fn run_crawl(engine: &Engine, case: &Crawl) -> Result<Value> {
    let started = engine
        .call(
            "web_crawl",
            json!({"action":"start","url":case.url,"max_depth":3,"max_pages":case.limit}),
        )
        .await?;
    let id = &started["job_id"];
    let mut state = started.clone();
    loop {
        if state["status"] != "running" {
            break;
        }
        sleep(Duration::from_millis(300)).await;
        state = engine
            .call("web_crawl", json!({"action":"status","job_id":id}))
            .await?;
    }
    let mut results = state["results"].as_array().cloned().unwrap_or_default();
    let mut next = state["next_offset"].as_u64();
    while let Some(offset) = next {
        let page = engine
            .call(
                "web_crawl",
                json!({"action":"status","job_id":id,"offset":offset}),
            )
            .await?;
        results.extend(page["results"].as_array().into_iter().flatten().cloned());
        next = page["next_offset"].as_u64();
    }
    Ok(
        json!({"status":if state["status"]=="completed" {status_for(&results)} else if results.is_empty() {"unavailable"} else {"partial"},
        "job_status":state["status"],"reason":state["reason"],"results":results,
        "max_body_bytes":state["max_body_bytes"],"remaining_body_bytes":state["remaining_body_bytes"]}),
    )
}

fn status_for(results: &[Value]) -> &'static str {
    let successes = results
        .iter()
        .filter(|result| result["status"] == "ok")
        .count();
    match successes {
        0 => "unavailable",
        amount if amount == results.len() => "ok",
        _ => "partial",
    }
}

fn commercial_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

async fn brave(case: &Search, key: &str) -> Result<Value> {
    let (language, country) = case.locale.split_once('-').unwrap_or(("en", "US"));
    let response = commercial_client()?
        .get("https://api.search.brave.com/res/v1/web/search")
        .header("X-Subscription-Token", key)
        .query(&[
            ("q", case.query.as_str()),
            ("count", "10"),
            ("country", country),
            ("search_lang", language),
        ])
        .send()
        .await
        .map_err(|error| error.without_url())?
        .error_for_status()
        .map_err(|error| error.without_url())?;
    let reply: Value = response.json().await?;
    let results: Vec<_> = reply["web"]["results"].as_array().into_iter().flatten().take(TOP)
        .map(|result| json!({"url":result["url"],"title":result["title"],"snippet":result["description"]})).collect();
    Ok(json!({"status":if results.is_empty() {"no_results"} else {"ok"},"results":results}))
}

async fn firecrawl(url: &str, key: &str) -> Result<Value> {
    let response = commercial_client()?
        .post("https://api.firecrawl.dev/v2/scrape")
        .bearer_auth(key)
        .json(&json!({"url":url,"formats":["markdown"],"onlyMainContent":true,"timeout":20000}))
        .send()
        .await
        .map_err(|error| error.without_url())?
        .error_for_status()
        .map_err(|error| error.without_url())?;
    let reply: Value = response.json().await?;
    let markdown = reply["data"]["markdown"].as_str().unwrap_or_default();
    Ok(
        json!({"status":if reply["success"] == true && !markdown.trim().is_empty() {"ok"} else {"unavailable"},
        "citation_url":reply["data"]["metadata"]["sourceURL"],"markdown":drj::slice(markdown,0,20_000)}),
    )
}

fn read_records(file: &Path) -> Result<Vec<Record>> {
    BufReader::new(std::fs::File::open(file)?)
        .lines()
        .map(|line| Ok(serde_json::from_str(&line?)?))
        .collect()
}

fn url_key(input: &str) -> String {
    let Ok(url) = url::Url::parse(input) else {
        return input.to_owned();
    };
    let host = url
        .host_str()
        .unwrap_or_default()
        .trim_start_matches("www.");
    let path = url.path().trim_end_matches('/');
    let path = match host {
        "rfc-editor.org" => path.trim_end_matches(".html"),
        "doc.rust-lang.org" => path.strip_prefix("/stable").unwrap_or(path),
        "vuejs.org" | "cn.vuejs.org" if path.starts_with("/guide/") => {
            path.trim_end_matches(".html")
        }
        _ => path,
    };
    let query = url
        .query()
        .map(|query| format!("?{query}"))
        .unwrap_or_default();
    format!("{host}{path}{query}")
}

type Metrics = BTreeMap<&'static str, f64>;
type Labels = BTreeMap<String, BTreeMap<String, u8>>;

fn annotations(data: &Dataset, manual: Option<&str>) -> Result<Labels> {
    let mut labels: Labels = data
        .search
        .iter()
        .map(|case| {
            (
                case.id.clone(),
                case.gold
                    .iter()
                    .map(|judgment| (url_key(&judgment.url), judgment.grade))
                    .collect(),
            )
        })
        .collect();
    for line in manual.unwrap_or_default().lines().skip(1) {
        let mut fields = line.split('\t');
        let (case, url, grade) = (
            fields.next().unwrap_or_default(),
            fields.next().unwrap_or_default(),
            fields.next().unwrap_or_default(),
        );
        if grade.trim().is_empty() {
            continue;
        }
        let grade = grade.parse::<u8>()?;
        ensure!(
            grade <= 2 && !url.is_empty(),
            "annotation needs URL and a grade from 0 to 2"
        );
        labels
            .get_mut(case)
            .context("unknown search case in annotations")?
            .insert(url_key(url), grade);
    }
    Ok(labels)
}

fn score(data: &Dataset, row: &Record, labels: &Labels) -> Result<Metrics> {
    let mut metrics = Metrics::new();
    match row.lane.as_str() {
        "search" => {
            let labels = labels.get(&row.id).context("unknown search case")?;
            let mut seen = BTreeSet::new();
            let mut judged = 0;
            let mut found = 0;
            let mut dcg = 0.0;
            for (index, url) in row.output["results"]
                .as_array()
                .into_iter()
                .flatten()
                .take(TOP)
                .filter_map(|hit| hit["url"].as_str())
                .enumerate()
            {
                let key = url_key(url);
                if !seen.insert(key.clone()) {
                    continue;
                }
                if let Some(&grade) = labels.get(&key) {
                    judged += 1;
                    found += usize::from(grade > 0);
                    dcg += gain(grade, index);
                }
            }
            let mut ideal: Vec<_> = labels
                .values()
                .copied()
                .filter(|&grade| grade > 0)
                .collect();
            ideal.sort_unstable_by(|a, b| b.cmp(a));
            let idcg: f64 = ideal
                .iter()
                .take(TOP)
                .enumerate()
                .map(|(i, &grade)| gain(grade, i))
                .sum();
            metrics.insert("ndcg@10", divide(dcg, idcg));
            metrics.insert("recall@10", divide(found as f64, ideal.len() as f64));
            metrics.insert("judged@10", divide(judged as f64, seen.len() as f64));
        }
        "read" => {
            let case = data
                .read
                .iter()
                .find(|case| case.id == row.id)
                .context("unknown read case")?;
            let body = normalize(row.output["markdown"].as_str().unwrap_or_default());
            metrics.insert("passage_recall", contains_fraction(&body, &case.include));
            if !body.is_empty() && !case.exclude.is_empty() {
                metrics.insert("noise_rate", contains_fraction(&body, &case.exclude));
            }
        }
        "crawl" => {
            let case = data
                .crawl
                .iter()
                .find(|case| case.id == row.id)
                .context("unknown crawl case")?;
            let mut visits = Vec::new();
            let mut successful = BTreeSet::new();
            let attempts = row.output["results"].as_array().map_or(0, Vec::len);
            metrics.insert(
                "pages_over_budget",
                attempts.saturating_sub(case.limit) as f64,
            );
            for result in row.output["results"]
                .as_array()
                .into_iter()
                .flatten()
                .take(case.limit)
            {
                if let Some(url) = result["final_url"]
                    .as_str()
                    .or_else(|| result["url"].as_str())
                {
                    let key = url_key(url);
                    if result["status"] == "ok" {
                        successful.insert(key.clone());
                    }
                    visits.push(key);
                }
            }
            let targets = case
                .gold
                .iter()
                .filter(|target| successful.contains(&url_key(target)))
                .count();
            let unique = visits.iter().collect::<BTreeSet<_>>().len();
            metrics.insert("coverage", divide(targets as f64, case.gold.len() as f64));
            if !visits.is_empty() {
                metrics.insert(
                    "duplicate_rate",
                    divide((visits.len() - unique) as f64, visits.len() as f64),
                );
            }
        }
        "research" | "research_seeded" => {
            let case = data
                .research
                .iter()
                .find(|case| case.id == row.id)
                .context("unknown research case")?;
            let quotes: Vec<_> = row.output["evidence"]
                .as_array()
                .into_iter()
                .flatten()
                .collect();
            let fragments: Vec<_> = case
                .include
                .iter()
                .map(|snippet| normalize(snippet))
                .collect();
            let reference_urls: BTreeSet<_> = case
                .sources
                .iter()
                .chain(&case.equivalent_sources)
                .map(|url| url_key(url))
                .collect();
            let pdf_urls: BTreeSet<_> = case
                .sources
                .iter()
                .filter(|url| url::Url::parse(url).is_ok_and(|url| url.path().ends_with(".pdf")))
                .map(|url| url_key(url))
                .collect();
            let mut found = BTreeSet::new();
            let mut verified = BTreeSet::new();
            let mut pdf_located = BTreeSet::new();
            let mut matched_citations = 0;
            for item in &quotes {
                let text = normalize(item["text_span"].as_str().unwrap_or_default());
                let matches: Vec<_> = fragments
                    .iter()
                    .enumerate()
                    .filter(|(_, part)| !part.is_empty() && text.contains(part.as_str()))
                    .map(|(index, _)| index)
                    .collect();
                found.extend(matches.iter().copied());
                if let Some(url) = item["citation_url"].as_str().map(url_key)
                    && !matches.is_empty()
                    && item["quote_verified"] == true
                    && reference_urls.contains(&url)
                {
                    if pdf_urls.contains(&url) && item["pdf_location_verified"] == true {
                        pdf_located.extend(matches.iter().copied());
                    }
                    verified.extend(matches);
                    matched_citations += 1;
                }
            }
            let accuracy = divide(found.len() as f64, fragments.len() as f64);
            let precision = divide(matched_citations as f64, quotes.len() as f64);
            let recall = divide(verified.len() as f64, fragments.len() as f64);
            let f1 = divide(2.0 * precision * recall, precision + recall);
            metrics.insert("fragment_accuracy", accuracy);
            metrics.insert("evidence_recall", recall);
            metrics.insert("evidence_precision", precision);
            metrics.insert("evidence_f1", f1);
            metrics.insert("research_quality", 0.70 * accuracy + 0.30 * f1);
            if !pdf_urls.is_empty()
                && quotes
                    .iter()
                    .all(|item| item["pdf_location_verified"].is_boolean())
            {
                metrics.insert(
                    "pdf_location_recall",
                    divide(pdf_located.len() as f64, fragments.len() as f64),
                );
            }
            metrics.insert(
                "grounded_success",
                f64::from(accuracy == 1.0 && precision == 1.0 && recall == 1.0),
            );
            if !quotes.is_empty() {
                metrics.insert(
                    "exact_quote_rate",
                    divide(
                        quotes
                            .iter()
                            .filter(|item| item["quote_verified"] == true)
                            .count() as f64,
                        quotes.len() as f64,
                    ),
                );
            }
        }
        _ => anyhow::bail!("unknown benchmark lane"),
    }
    Ok(metrics)
}

fn gain(grade: u8, index: usize) -> f64 {
    (2_f64.powi(i32::from(grade)) - 1.0) / ((index + 2) as f64).log2()
}

fn divide(numerator: f64, denominator: f64) -> f64 {
    if denominator == 0.0 {
        0.0
    } else {
        numerator / denominator
    }
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn contains_fraction(body: &str, snippets: &[String]) -> f64 {
    divide(
        snippets
            .iter()
            .filter(|snippet| body.contains(&normalize(snippet)))
            .count() as f64,
        snippets.len() as f64,
    )
}

fn percentile(values: &[u64], p: usize) -> u64 {
    if values.is_empty() {
        0
    } else {
        values[(values.len() * p).div_ceil(100) - 1]
    }
}

fn report(
    output: &Path,
    data: &Dataset,
    records: &[Record],
    fingerprint: &str,
    manual: Option<&str>,
) -> Result<()> {
    std::fs::create_dir_all(output)?;
    let labels = annotations(data, manual)?;
    let mut pool = BTreeMap::new();
    let mut grouped = BTreeMap::<(&str, &str), Vec<(&Record, Metrics)>>::new();
    let mut scored = BufWriter::new(std::fs::File::create(output.join("scored.jsonl"))?);
    for row in records {
        let metrics = if row.status == "skipped" {
            Metrics::new()
        } else {
            score(data, row, &labels)?
        };
        serde_json::to_writer(
            &mut scored,
            &json!({"id":row.id,"lane":row.lane,"tool":row.tool,"metrics":metrics}),
        )?;
        writeln!(scored)?;
        grouped
            .entry((&row.lane, &row.tool))
            .or_default()
            .push((row, metrics));
        if row.lane == "search" {
            for (url, title) in row.output["results"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|hit| {
                    Some((
                        hit["url"].as_str()?,
                        hit["title"].as_str().unwrap_or_default(),
                    ))
                })
            {
                pool.entry((&row.id, url_key(url))).or_insert((url, title));
            }
        }
    }
    scored.flush()?;
    let mut tsv = BufWriter::new(std::fs::File::create(output.join("search-pool.tsv"))?);
    writeln!(tsv, "case_id\turl\tgrade\ttitle")?;
    for ((id, key), (url, title)) in pool {
        let grade = labels
            .get(id.as_str())
            .and_then(|case| case.get(&key))
            .map(u8::to_string)
            .unwrap_or_default();
        writeln!(
            tsv,
            "{id}\t{url}\t{grade}\t{}",
            title.replace(['\t', '\n', '\r'], " ")
        )?;
    }
    tsv.flush()?;
    let mut csv = BufWriter::new(std::fs::File::create(output.join("summary.csv"))?);
    writeln!(csv, "lane,tool,metric,value,n")?;
    let mut md = BufWriter::new(std::fs::File::create(output.join("report.md"))?);
    writeln!(
        md,
        "# DRJ 网页能力横评\n\n语料 SHA-256 为 `{fingerprint}`。"
    )?;
    if let Some(manual) = manual {
        let hash = format!("{:x}", Sha256::digest(manual.as_bytes()));
        writeln!(md, "\n合并候选的补充判定 SHA-256 为 `{hash}`。")?;
    }
    writeln!(
        md,
        "\n搜索按已判正例计算 nDCG 和召回，未判项的增益为零。判定覆盖率以已返回的去重 URL 为分母。正文对照取前 20,000 个 UTF-8 字节。延迟含整个工具调用和失败，跳过的样本单独计数。\n"
    )?;
    writeln!(
        md,
        "| 项目 | 工具 | 样本 | 可用率 | P50 ms | P95 ms | 准确性指标 | 状态分布 |\n|---|---|---:|---:|---:|---:|---|---|"
    )?;
    for ((lane, tool), rows) in grouped {
        let mut times = Vec::new();
        let mut status = BTreeMap::new();
        let mut metric_values = BTreeMap::<_, Vec<f64>>::new();
        let mut successful = 0;
        for (row, metrics) in &rows {
            *status.entry(row.status.as_str()).or_insert(0) += 1;
            if row.status != "skipped" {
                times.push(row.elapsed_ms);
            }
            successful += usize::from(matches!(row.status.as_str(), "ok" | "partial"));
            for (&key, &value) in metrics {
                metric_values.entry(key).or_default().push(value);
            }
        }
        times.sort_unstable();
        let p50 = percentile(&times, 50);
        let p95 = percentile(&times, 95);
        let rate = divide(successful as f64, times.len() as f64);
        if !times.is_empty() {
            writeln!(csv, "{lane},{tool},success_rate,{rate:.6},{}", times.len())?;
            writeln!(csv, "{lane},{tool},p50_ms,{p50},{}", times.len())?;
            writeln!(csv, "{lane},{tool},p95_ms,{p95},{}", times.len())?;
        }
        for (&name, &count) in &status {
            writeln!(csv, "{lane},{tool},status_{name},{count},{}", rows.len())?;
        }
        let mut displays = Vec::new();
        let conditional_metric = match lane {
            "read" => Some("noise_rate"),
            "crawl" => Some("duplicate_rate"),
            "research" | "research_seeded" => Some("exact_quote_rate"),
            _ => None,
        };
        if let Some(name) = conditional_metric
            && !metric_values.contains_key(name)
        {
            writeln!(csv, "{lane},{tool},{name},,0")?;
            displays.push(format!("{name} — (n=0)"));
        }
        for (name, values) in metric_values {
            let mean = divide(values.iter().sum(), values.len() as f64);
            writeln!(csv, "{lane},{tool},{name},{mean:.6},{}", values.len())?;
            displays.push(if name == "pages_over_budget" {
                format!("{name} {mean:.2} (n={})", values.len())
            } else {
                format!("{name} {:.1}% (n={})", mean * 100.0, values.len())
            });
        }
        let status = status
            .iter()
            .map(|(key, value)| format!("{key} {value}"))
            .collect::<Vec<_>>()
            .join(", ");
        let (rate, p50, p95) = if times.is_empty() {
            ("—".into(), "—".into(), "—".into())
        } else {
            (
                format!("{:.1}%", rate * 100.0),
                p50.to_string(),
                p95.to_string(),
            )
        };
        writeln!(
            md,
            "| {lane} | {tool} | {} | {rate} | {p50} | {p95} | {} | {status} |",
            rows.len(),
            displays.join(", ")
        )?;
    }
    csv.flush()?;
    md.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn research_recall_requires_one_verified_quote_from_a_reference_page() -> Result<()> {
        let data: Dataset = serde_json::from_value(
            json!({"version":1,"search":[],"read":[],"crawl":[],"research":[{
                "id":"a","query":"Vue computed","locale":"en-US","sources":["https://cn.vuejs.org/guide/essentials/computed.html"],
                "include":["computed property","reactive dependencies","synthesized statement"]
            }]}),
        )?;
        let quote = |text: &str, verified: bool| {
            json!({"citation_url":"https://cn.vuejs.org/guide/essentials/computed",
            "text_span":text,"quote_verified":verified})
        };
        let row = Record {
            lane: "research".into(),
            id: "a".into(),
            tool: "drj".into(),
            status: "ok".into(),
            elapsed_ms: 0,
            output: json!({"evidence":[quote("computed property and reactive",true),quote("dependencies",true),quote("synthesized statement",false)]}),
        };
        let scored = score(&data, &row, &Labels::new())?;
        assert_eq!(scored["evidence_recall"], 1.0 / 3.0);
        assert_eq!(scored["evidence_precision"], 1.0 / 3.0);
        assert_eq!(scored["fragment_accuracy"], 2.0 / 3.0);
        assert!((scored["research_quality"] - 17.0 / 30.0).abs() < 1e-10);
        Ok(())
    }

    #[test]
    fn ranking_percentiles_and_chinese_passages() {
        assert_eq!(super::gain(2, 0), 3.0);
        assert!(super::gain(2, 1) > super::gain(1, 0));
        assert_eq!(super::percentile(&[10, 20, 30], 95), 30);
        assert_eq!(
            super::contains_fraction(&super::normalize("可读，中文\n片段"), &["中文 片段".into()]),
            1.0
        );
    }

    #[test]
    fn equivalent_html_counts_as_evidence_but_only_verified_pdf_pages_count_as_locations()
    -> Result<()> {
        let data: Dataset = serde_json::from_value(json!({
            "version":1,"search":[],"read":[],"crawl":[],"research":[{
                "id":"pdf","locale":"en-US","query":"Retry-After",
                "include":["HTTP-date","delay-seconds"],
                "sources":["https://example.org/rfc.pdf"],
                "equivalent_sources":["https://example.org/rfc.html"]
            }]
        }))?;
        let mut row = Record {
            lane: "research".into(),
            id: "pdf".into(),
            tool: "drj".into(),
            status: "ok".into(),
            elapsed_ms: 0,
            output: json!({"evidence":[
                {"citation_url":"https://example.org/rfc.html","text_span":"HTTP-date",
                 "quote_verified":true,"pdf_location_verified":false},
                {"citation_url":"https://example.org/rfc.pdf","text_span":"delay-seconds",
                 "quote_verified":true,"pdf_location_verified":true}
            ]}),
        };
        let metrics = score(&data, &row, &Labels::new())?;
        assert_eq!(metrics["evidence_recall"], 1.0);
        assert_eq!(metrics["pdf_location_recall"], 0.5);
        row.output["evidence"][0]
            .as_object_mut()
            .unwrap()
            .remove("pdf_location_verified");
        let legacy = score(&data, &row, &Labels::new())?;
        assert!(!legacy.contains_key("pdf_location_recall"));
        Ok(())
    }
}
