use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    fs::OpenOptions,
    future::Future,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicI64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

tokio::task_local! {
    static TRAFFIC: Arc<Traffic>;
}

#[derive(Default)]
struct Traffic {
    state: Option<PathBuf>,
    requests: AtomicI64,
    body_bytes: AtomicI64,
    cache_hits: AtomicI64,
    revalidations: AtomicI64,
    host: Mutex<Vec<HostSample>>,
}

struct HostSample {
    capability: String,
    kind: &'static str,
    status: &'static str,
    elapsed_ms: i64,
    observed_at: i64,
    tokens: Option<i64>,
    cost_usd: Option<f64>,
}

#[derive(Default)]
struct RuntimeRow {
    calls: i64,
    elapsed_ms: i64,
    requests: i64,
    body_bytes: i64,
    cache_hits: i64,
    revalidations: i64,
}

#[derive(Default)]
struct HostHealthRow {
    attempts: i64,
    elapsed_ms: i64,
    with_tokens: i64,
    tokens: i64,
}

#[derive(Default)]
struct ProviderHealth {
    attempts: i64,
    failures: i64,
    streak: i64,
    elapsed_ms: i64,
    last_status: String,
    observed_at: i64,
    cooldown_until: i64,
}

struct HostCallRecord {
    id: i64,
    capability: String,
    kind: String,
    status: String,
    elapsed_ms: i64,
    observed_at: i64,
    tokens: Option<i64>,
    cost_usd: Option<f64>,
}

#[derive(Default)]
struct StateHealth {
    runtime: HashMap<(String, String, String), RuntimeRow>,
    host_health: HashMap<(String, String), HostHealthRow>,
    host_calls: VecDeque<HostCallRecord>,
    next_call_id: i64,
    cost_reported: i64,
    cost_total_usd: f64,
    providers: HashMap<String, ProviderHealth>,
}

static HEALTH_STORE: OnceLock<Mutex<HashMap<PathBuf, StateHealth>>> = OnceLock::new();

fn health_store() -> &'static Mutex<HashMap<PathBuf, StateHealth>> {
    HEALTH_STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn append_trace_jsonl(state: &Path, entry: &Value) {
    if !std::env::var("DRJ_TRACE_JSONL").is_ok_and(|v| matches!(v.trim(), "1" | "true")) {
        return;
    }
    let _ = std::fs::create_dir_all(state);
    if let Ok(lock_file) = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state.join("trace.jsonl.lock"))
        && lock_file.lock().is_ok()
    {
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(state.join("trace.jsonl"))
        {
            let _ = writeln!(file, "{entry}");
        }
        let _ = lock_file.unlock();
    }
}

pub fn request() {
    let _ = TRAFFIC.try_with(|traffic| traffic.requests.fetch_add(1, Relaxed));
}

pub fn body_bytes(bytes: usize) {
    let _ = TRAFFIC.try_with(|traffic| traffic.body_bytes.fetch_add(bytes as i64, Relaxed));
}

pub fn cache_hit() {
    let _ = TRAFFIC.try_with(|traffic| traffic.cache_hits.fetch_add(1, Relaxed));
}

pub fn revalidated() {
    let _ = TRAFFIC.try_with(|traffic| traffic.revalidations.fetch_add(1, Relaxed));
}

pub fn host_attempt(
    capability: &str,
    kind: &'static str,
    status: &'static str,
    elapsed: Duration,
    tokens: Option<i64>,
    cost_usd: Option<f64>,
) {
    let _ = TRAFFIC.try_with(|traffic| {
        if let Ok(mut samples) = traffic.host.lock()
            && samples.len() < 8
        {
            samples.push(HostSample {
                capability: capability.to_owned(),
                kind,
                status,
                elapsed_ms: elapsed.as_millis().min(60_000) as i64,
                observed_at: jiff::Timestamp::now().as_second(),
                tokens,
                cost_usd,
            });
        }
    });
}

pub fn inherit<F: Future>(future: F) -> impl Future<Output = F::Output> {
    TRAFFIC.scope(TRAFFIC.try_with(Arc::clone).unwrap_or_default(), future)
}

pub fn state() -> Option<PathBuf> {
    TRAFFIC
        .try_with(|traffic| traffic.state.clone())
        .ok()
        .flatten()
}

pub async fn measure(
    state: &Path,
    operation: &str,
    future: impl Future<Output = Result<Value>>,
) -> Result<Value> {
    let started = Instant::now();
    let traffic = Arc::new(Traffic {
        state: Some(state.to_owned()),
        ..Default::default()
    });
    let mut result = TRAFFIC.scope(Arc::clone(&traffic), future).await;
    let accounting_started = Instant::now();
    let error;
    let (status, reason) = match &result {
        Ok(data) => (
            data["status"].as_str().unwrap_or("ok"),
            data["reason"].as_str().unwrap_or_default(),
        ),
        Err(problem) => {
            error = problem.to_string();
            ("error", error.as_str())
        }
    };

    let elapsed_ms = started.elapsed().as_millis() as i64;
    let reqs = traffic.requests.load(Relaxed);
    let bytes = traffic.body_bytes.load(Relaxed);
    let hits = traffic.cache_hits.load(Relaxed);
    let revals = traffic.revalidations.load(Relaxed);
    let reason_str = reason_code(reason).to_owned();

    {
        let mut store = health_store().lock().unwrap_or_else(|e| e.into_inner());
        let entry = store.entry(state.to_path_buf()).or_default();
        let row = entry
            .runtime
            .entry((operation.to_owned(), status.to_owned(), reason_str.clone()))
            .or_default();
        row.calls += 1;
        row.elapsed_ms += elapsed_ms;
        row.requests += reqs;
        row.body_bytes += bytes;
        row.cache_hits += hits;
        row.revalidations += revals;

        if let Ok(samples) = traffic.host.lock() {
            for sample in samples.iter() {
                let hh = entry
                    .host_health
                    .entry((sample.kind.to_owned(), sample.status.to_owned()))
                    .or_default();
                hh.attempts += 1;
                hh.elapsed_ms += sample.elapsed_ms;
                if let Some(t) = sample.tokens {
                    hh.with_tokens += 1;
                    hh.tokens += t;
                }
                entry.next_call_id += 1;
                entry.host_calls.push_back(HostCallRecord {
                    id: entry.next_call_id,
                    capability: sample.capability.clone(),
                    kind: sample.kind.to_owned(),
                    status: sample.status.to_owned(),
                    elapsed_ms: sample.elapsed_ms,
                    observed_at: sample.observed_at,
                    tokens: sample.tokens,
                    cost_usd: sample.cost_usd,
                });
                if entry.host_calls.len() > 256 {
                    entry.host_calls.pop_front();
                }
                if let Some(cost) = sample.cost_usd {
                    entry.cost_reported += 1;
                    entry.cost_total_usd += cost;
                }
            }
        }
    }

    append_trace_jsonl(
        state,
        &json!({
            "ts": jiff::Timestamp::now().as_second(),
            "op": operation,
            "status": status,
            "reason": reason_str,
            "elapsed_ms": elapsed_ms,
            "requests": reqs,
            "body_bytes": bytes,
            "cache_hits": hits,
            "revalidations": revals,
        }),
    );

    if operation == "web_search"
        && let Ok(output) = &mut result
        && let Some(timing) = output["timing"].as_object_mut()
    {
        timing.insert(
            "accounting_ms".into(),
            json!(accounting_started.elapsed().as_millis()),
        );
    }
    result
}

fn reason_code(reason: &str) -> &str {
    let code = reason.split(':').next().unwrap_or_default();
    match code {
        ""
        | "access_denied"
        | "blocked_address"
        | "body_budget"
        | "bot_blocked"
        | "body_error"
        | "captcha_required"
        | "challenge"
        | "dns_failed"
        | "download_too_large"
        | "geo_restricted"
        | "host_stopped"
        | "http_error"
        | "incomplete_representation"
        | "invalid_pdf"
        | "invalid_arguments"
        | "invalid_url"
        | "job_not_found"
        | "login_required"
        | "network_error"
        | "no_baseline"
        | "no_eligible_urls"
        | "paywall"
        | "pdf_too_large"
        | "pdf_encrypted"
        | "pdf_no_text"
        | "pdf_extractor_unavailable"
        | "rate_limited"
        | "render_required"
        | "requested"
        | "research_deadline"
        | "research_discovery_deadline"
        | "research_evidence_ready"
        | "research_official_evidence_ready"
        | "retry_after"
        | "robots_access_denied"
        | "robots_unavailable"
        | "site_busy"
        | "source_not_found"
        | "time_budget"
        | "timeout"
        | "unexpected_not_modified"
        | "unsupported_content_type"
        | "waf_blocked"
        | "worker_stopping" => code,
        _ => "other",
    }
}

pub fn cooldown(state: &Path, provider: &str, now: i64) -> Result<Option<(i64, String)>> {
    let store = health_store().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = store.get(state) else {
        return Ok(None);
    };
    let Some(p) = entry.providers.get(provider) else {
        return Ok(None);
    };
    Ok((p.cooldown_until > now).then(|| (p.cooldown_until, p.last_status.clone())))
}

pub fn rank_providers<'a>(state: &Path, providers: &[&'a str]) -> Vec<&'a str> {
    let now = jiff::Timestamp::now().as_second();
    let store = health_store().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = store.get(state) else {
        return providers.to_vec();
    };
    let mut ranked: Vec<(usize, &str, u8, u64, i64)> = providers
        .iter()
        .enumerate()
        .map(|(idx, &name)| {
            if let Some(p) = entry.providers.get(name)
                && p.attempts > 0
            {
                let cooling = u8::from(p.cooldown_until > now);
                let fail_pct = ((p.failures * 100) / p.attempts.max(1)).clamp(0, 100) as u64;
                let mean_ms = p.elapsed_ms / p.attempts.max(1);
                (idx, name, cooling, fail_pct / 20, mean_ms)
            } else {
                // Unknown providers keep neutral priority after fast healthy ones, or before slow ones.
                (idx, name, 0, 1, 500)
            }
        })
        .collect();
    ranked.sort_by(|a, b| {
        a.2.cmp(&b.2)
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| a.4.cmp(&b.4))
            .then_with(|| a.0.cmp(&b.0))
    });
    ranked.into_iter().map(|(_, name, _, _, _)| name).collect()
}

pub fn observe(state: &Path, provider: &str, now: i64, trace: &Value) -> Result<()> {
    let status = trace["status"].as_str().unwrap_or("unknown");
    let failed = !matches!(status, "ok" | "empty");
    let retry_after = trace["retry_after_seconds"]
        .as_u64()
        .map(|seconds| i64::try_from(seconds).unwrap_or(i64::MAX));
    let wait = match (status, trace["http_status"].as_u64()) {
        ("rate_limited", _) => retry_after.or(Some(60)),
        (_, Some(503)) => retry_after,
        (
            "captcha_required" | "bot_blocked" | "waf_blocked" | "geo_restricted" | "challenge"
            | "access_denied" | "host_timeout",
            _,
        ) => Some(30),
        _ => None,
    };
    let cooldown_val = wait.map_or(0, |delay| now.saturating_add(delay));
    let elapsed_ms = trace["elapsed_ms"].as_u64().unwrap_or(0).min(60_000) as i64;

    let mut store = health_store().lock().unwrap_or_else(|e| e.into_inner());
    let entry = store.entry(state.to_path_buf()).or_default();
    let p = entry.providers.entry(provider.to_owned()).or_default();
    p.attempts += 1;
    if failed {
        p.failures += 1;
        p.streak += 1;
    } else {
        p.streak = 0;
    }
    p.elapsed_ms += elapsed_ms;
    p.last_status = status.to_owned();
    p.observed_at = now;
    let streak_cd = if failed && p.streak >= 3 && cooldown_val == 0 {
        now.saturating_add(30)
    } else {
        0
    };
    p.cooldown_until = p.cooldown_until.max(cooldown_val).max(streak_cd);
    Ok(())
}

pub fn status(state: &Path) -> Result<Value> {
    let now = jiff::Timestamp::now().as_second();
    let store = health_store().lock().unwrap_or_else(|e| e.into_inner());
    let empty = StateHealth::default();
    let entry = store.get(state).unwrap_or(&empty);

    let mut provider_items: Vec<_> = entry.providers.iter().collect();
    provider_items.sort_by(|a, b| b.1.observed_at.cmp(&a.1.observed_at).then_with(|| a.0.cmp(b.0)));
    let providers_all: Vec<Value> = provider_items
        .into_iter()
        .take(64)
        .map(|(name, p)| {
            json!({
                "provider": name,
                "attempts": p.attempts,
                "failures": p.failures,
                "consecutive_failures": p.streak,
                "mean_elapsed_ms": p.elapsed_ms / p.attempts.max(1),
                "last_status": p.last_status,
                "observed_at_unix": p.observed_at,
                "cooldown_remaining_seconds": p.cooldown_until.saturating_sub(now).max(0),
            })
        })
        .collect();
    let (host_providers, providers): (Vec<_>, Vec<_>) = providers_all
        .into_iter()
        .partition(|provider| provider["provider"].as_str().is_some_and(|n| n.starts_with("host:")));

    let mut runtime_items: Vec<_> = entry.runtime.iter().collect();
    runtime_items.sort_by(|a, b| b.1.calls.cmp(&a.1.calls).then_with(|| a.0.cmp(b.0)));
    let mut tot_calls = 0i64;
    let mut tot_reqs = 0i64;
    let mut tot_bytes = 0i64;
    let mut tot_search_hits = 0i64;
    let mut tot_read_hits = 0i64;
    let mut tot_revals = 0i64;
    for ((op, _, _), r) in &runtime_items {
        tot_calls += r.calls;
        tot_reqs += r.requests;
        tot_bytes += r.body_bytes;
        if op == "web_read" {
            tot_read_hits += r.cache_hits;
        } else {
            tot_search_hits += r.cache_hits;
        }
        tot_revals += r.revalidations;
    }
    let runtime: Vec<Value> = runtime_items
        .into_iter()
        .take(64)
        .map(|((op, st, rsn), r)| {
            let read = op == "web_read";
            json!({
                "operation": op,
                "status": st,
                "reason": rsn,
                "calls": r.calls,
                "mean_elapsed_ms": r.elapsed_ms / r.calls.max(1),
                "http_requests": r.requests,
                "http_body_bytes_read": r.body_bytes,
                "search_cache_hits": if read { 0 } else { r.cache_hits },
                "read_cache_hits": if read { r.cache_hits } else { 0 },
                "http_not_modified": r.revalidations,
            })
        })
        .collect();
    let totals = json!({
        "calls": tot_calls,
        "http_requests": tot_reqs,
        "http_body_bytes_read": tot_bytes,
        "search_cache_hits": tot_search_hits,
        "read_cache_hits": tot_read_hits,
        "http_not_modified": tot_revals,
    });

    let mut hh_items: Vec<_> = entry.host_health.iter().collect();
    hh_items.sort_by(|a, b| a.0.cmp(b.0));
    let attempts: Vec<Value> = hh_items
        .into_iter()
        .map(|((kind, st), h)| {
            json!({
                "kind": kind,
                "status": st,
                "attempts": h.attempts,
                "mean_elapsed_ms": h.elapsed_ms / h.attempts.max(1),
                "with_reported_tokens": h.with_tokens,
                "reported_tokens": (h.with_tokens > 0).then_some(h.tokens),
            })
        })
        .collect();
    let total_attempts: i64 = attempts.iter().filter_map(|a| a["attempts"].as_i64()).sum();
    let reported = entry.cost_reported;
    let amount = entry.cost_total_usd;
    Ok(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "search_providers": providers,
        "runtime": runtime,
        "runtime_totals": totals,
        "host_capabilities": attempts,
        "host_providers": host_providers,
        "reported_provider_cost": {
            "attempts": total_attempts,
            "reported_attempts": reported,
            "usd": (reported > 0).then_some(amount),
        },
        "metered_provider_cost_usd": (reported == total_attempts).then_some(amount),
        "built_in_provider_cost_usd": 0,
    }))
}

pub fn traces(state: &Path, before: Option<i64>) -> Result<Value> {
    let store = health_store().lock().unwrap_or_else(|e| e.into_inner());
    let empty = StateHealth::default();
    let entry = store.get(state).unwrap_or(&empty);
    let cutoff = before.unwrap_or(i64::MAX);
    let mut rows: Vec<Value> = entry
        .host_calls
        .iter()
        .rev()
        .filter(|c| c.id < cutoff)
        .take(9)
        .map(|c| {
            json!({
                "id": c.id,
                "capability": c.capability,
                "kind": c.kind,
                "status": c.status,
                "elapsed_ms": c.elapsed_ms,
                "observed_at_unix": c.observed_at,
                "reported_tokens": c.tokens,
                "reported_cost_usd": c.cost_usd,
            })
        })
        .collect();
    let next = (rows.len() > 8).then(|| rows[7]["id"].clone());
    rows.truncate(8);
    Ok(json!({"status":"ok","attempts":rows,"next_before":next}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn counts_spawned_reads_without_retaining_input() -> Result<()> {
        let dir = tempfile::tempdir()?;
        measure(dir.path(), "web_research", async {
            request();
            tokio::spawn(inherit(async {
                body_bytes(120);
                cache_hit();
                host_attempt(
                    "fixture/model",
                    "model",
                    "ok",
                    Duration::from_millis(35),
                    Some(53),
                    Some(0.0025),
                );
                host_attempt(
                    "fixture/search",
                    "search",
                    "host_timeout",
                    Duration::from_millis(50),
                    None,
                    None,
                );
            }))
            .await?;
            Ok(json!({"status":"partial","reason":"diagnostic with https://example.com/private"}))
        })
        .await?;
        let metrics = status(dir.path())?;
        assert_eq!(metrics["runtime_totals"]["http_body_bytes_read"], 120);
        assert_eq!(metrics["runtime_totals"]["http_requests"], 1);
        assert_eq!(metrics["runtime_totals"]["search_cache_hits"], 1);
        assert_eq!(metrics["host_capabilities"][0]["reported_tokens"], 53);
        assert_eq!(metrics["metered_provider_cost_usd"], Value::Null);
        assert_eq!(metrics["reported_provider_cost"]["usd"], 0.0025);
        assert_eq!(metrics["reported_provider_cost"]["reported_attempts"], 1);
        let recorded = traces(dir.path(), None)?;
        assert_eq!(recorded["attempts"][0]["reported_cost_usd"], Value::Null);
        assert_eq!(recorded["attempts"][1]["reported_cost_usd"], 0.0025);
        assert_eq!(
            traces(dir.path(), recorded["attempts"][0]["id"].as_i64())?["attempts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(metrics["runtime"][0]["reason"], "other");
        assert!(!metrics.to_string().contains("example.com"));
        Ok(())
    }

    #[test]
    fn cooldown_survives_new_connections_and_in_flight_success() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = dir.path();
        observe(
            state,
            "brave_web",
            100,
            &json!({"status":"rate_limited","http_status":429,"retry_after_seconds":90}),
        )?;
        observe(state, "brave_web", 105, &json!({"status":"ok"}))?;
        assert_eq!(cooldown(state, "brave_web", 189)?.unwrap().0, 190);
        assert!(cooldown(state, "brave_web", 190)?.is_none());
        assert!(cooldown(state, "bing", 110)?.is_none());
        for now in 110..113 {
            observe(state, "bing", now, &json!({"status":"timeout"}))?;
        }
        assert_eq!(cooldown(state, "bing", 113)?.unwrap().0, 142);
        Ok(())
    }
}
