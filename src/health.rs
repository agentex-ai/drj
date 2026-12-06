use crate::store;
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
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
        if let Ok(mut samples) = traffic.host.lock() {
            if samples.len() < 8 {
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
    // ponytail: count completed operations in one local upsert. If worker termination
    // needs exact traffic accounting, flush counters alongside job checkpoints.
    let _ = store::open(state).and_then(|mut db| {
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO runtime_health VALUES (?1,?2,?3,1,?4,?5,?6,?7,?8)
             ON CONFLICT(operation,status,reason) DO UPDATE SET
               calls=calls+1, elapsed_ms=elapsed_ms+excluded.elapsed_ms,
               requests=requests+excluded.requests, body_bytes=body_bytes+excluded.body_bytes,
               cache_hits=cache_hits+excluded.cache_hits,revalidations=revalidations+excluded.revalidations",
            params![operation, status, reason_code(reason), started.elapsed().as_millis() as i64,
                traffic.requests.load(Relaxed), traffic.body_bytes.load(Relaxed),
                traffic.cache_hits.load(Relaxed), traffic.revalidations.load(Relaxed)],
        )?;
        if let Ok(samples) = traffic.host.lock() {
            let mut write = tx.prepare(
                "INSERT INTO host_health VALUES (?1,?2,1,?3,?4,?5)
                ON CONFLICT(kind,status) DO UPDATE SET attempts=attempts+1,
                elapsed_ms=elapsed_ms+excluded.elapsed_ms, with_tokens=with_tokens+excluded.with_tokens,
                tokens=tokens+excluded.tokens",
            )?;
            for sample in samples.iter() {
                write.execute(params![sample.kind, sample.status, sample.elapsed_ms,
                    sample.tokens.is_some(), sample.tokens.unwrap_or(0)])?;
                tx.execute("INSERT INTO host_calls(capability,kind,status,elapsed_ms,observed_at,tokens,cost_usd)
                    VALUES (?1,?2,?3,?4,?5,?6,?7)", params![sample.capability,sample.kind,sample.status,
                    sample.elapsed_ms,sample.observed_at,sample.tokens,sample.cost_usd])?;
                if let Some(cost) = sample.cost_usd {
                    tx.execute("INSERT INTO host_cost VALUES (1,1,?1) ON CONFLICT(id)
                        DO UPDATE SET reported=reported+1,total_usd=total_usd+excluded.total_usd", [cost])?;
                }
            }
            if !samples.is_empty() {
                tx.execute("DELETE FROM host_calls WHERE id <= (SELECT id FROM host_calls ORDER BY id DESC LIMIT 1 OFFSET 256)", [])?;
            }
        }
        tx.commit()?;
        Ok(())
    });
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
    // Keep URL, query, file path and raw error text out of the metrics table.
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
    Ok(store::open(state)?.query_row(
        "SELECT cooldown_until, last_status FROM search_health WHERE provider=?1 AND cooldown_until>?2",
        params![provider, now], |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?)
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
    let cooldown = wait.map_or(0, |delay| now.saturating_add(delay));
    let elapsed_ms = trace["elapsed_ms"].as_u64().unwrap_or(0).min(60_000) as i64;
    store::open(state)?.execute(
        "INSERT INTO search_health
         VALUES (?1,1,?2,?2,?3,?4,?5,?6)
         ON CONFLICT(provider) DO UPDATE SET
           attempts=search_health.attempts+1,
           failures=search_health.failures+excluded.failures,
           streak=CASE WHEN excluded.failures=1 THEN search_health.streak+1 ELSE 0 END,
           elapsed_ms=search_health.elapsed_ms+excluded.elapsed_ms,
           last_status=excluded.last_status, observed_at=excluded.observed_at,
           cooldown_until=MAX(search_health.cooldown_until,excluded.cooldown_until,
               CASE WHEN excluded.failures=1 AND search_health.streak>=2 AND excluded.cooldown_until=0
                    THEN ?7 ELSE 0 END)",
        params![provider, failed, elapsed_ms, status, now, cooldown, now.saturating_add(30)],
    )?;
    Ok(())
}

pub fn status(state: &Path) -> Result<Value> {
    let db = store::open(state)?;
    let mut stmt = db.prepare(
        "SELECT provider, attempts, failures, streak, elapsed_ms, last_status, observed_at, cooldown_until
         FROM search_health ORDER BY observed_at DESC, provider LIMIT 64",
    )?;
    let now = jiff::Timestamp::now().as_second();
    let providers = stmt.query_map([], |row| {
        let attempts: i64 = row.get(1)?;
        let elapsed_ms: i64 = row.get(4)?;
        let until: i64 = row.get(7)?;
        Ok(json!({"provider":row.get::<_, String>(0)?,"attempts":attempts,"failures":row.get::<_, i64>(2)?,
            "consecutive_failures":row.get::<_, i64>(3)?,"mean_elapsed_ms":elapsed_ms / attempts.max(1),
            "last_status":row.get::<_, String>(5)?,"observed_at_unix":row.get::<_, i64>(6)?,
            "cooldown_remaining_seconds":until.saturating_sub(now).max(0)}))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    let (host_providers, providers): (Vec<_>, Vec<_>) =
        providers.into_iter().partition(|provider| {
            provider["provider"]
                .as_str()
                .is_some_and(|name| name.starts_with("host:"))
        });
    let runtime = db.prepare(
        "SELECT operation,status,reason,calls,elapsed_ms,requests,body_bytes,cache_hits,revalidations
         FROM runtime_health ORDER BY calls DESC,operation,status,reason LIMIT 64",
    )?.query_map([], |row| {
        let operation: String = row.get(0)?;
        let calls: i64 = row.get(3)?;
        let elapsed: i64 = row.get(4)?;
        let hits: i64 = row.get(7)?;
        let read = operation == "web_read";
        Ok(json!({"operation":operation,"status":row.get::<_, String>(1)?,
            "reason":row.get::<_, String>(2)?,"calls":calls,"mean_elapsed_ms":elapsed/calls.max(1),
            "http_requests":row.get::<_, i64>(5)?,"http_body_bytes_read":row.get::<_, i64>(6)?,
            "search_cache_hits":if read {0} else {hits},"read_cache_hits":if read {hits} else {0},
            "http_not_modified":row.get::<_, i64>(8)?}))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    let totals = db.query_row(
        "SELECT coalesce(sum(calls),0),coalesce(sum(requests),0),coalesce(sum(body_bytes),0),
                coalesce(sum(CASE WHEN operation <> 'web_read' THEN cache_hits END),0),
                coalesce(sum(CASE WHEN operation = 'web_read' THEN cache_hits END),0),
                coalesce(sum(revalidations),0)
         FROM runtime_health",
        [],
        |row| {
            Ok(
                json!({"calls":row.get::<_, i64>(0)?,"http_requests":row.get::<_, i64>(1)?,
            "http_body_bytes_read":row.get::<_, i64>(2)?,"search_cache_hits":row.get::<_, i64>(3)?,
                "read_cache_hits":row.get::<_, i64>(4)?,"http_not_modified":row.get::<_, i64>(5)?}),
            )
        },
    )?;
    let attempts = db.prepare(
        "SELECT kind,status,attempts,elapsed_ms,with_tokens,tokens FROM host_health ORDER BY kind,status",
    )?.query_map([], |row| {
        let attempts: i64 = row.get(2)?;
        let elapsed: i64 = row.get(3)?;
        let with_tokens: i64 = row.get(4)?;
        let tokens: i64 = row.get(5)?;
        Ok(json!({"kind":row.get::<_, String>(0)?,"status":row.get::<_, String>(1)?,
            "attempts":attempts,"mean_elapsed_ms":elapsed/attempts.max(1),
            "with_reported_tokens":with_tokens,"reported_tokens":(with_tokens > 0).then_some(tokens)}))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    let total_attempts: i64 = attempts
        .iter()
        .filter_map(|attempt| attempt["attempts"].as_i64())
        .sum();
    let (reported, amount): (i64, f64) = db
        .query_row(
            "SELECT reported,total_usd FROM host_cost WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .unwrap_or_default();
    Ok(
        json!({"status":"ok","version":env!("CARGO_PKG_VERSION"),"search_providers":providers,
        "runtime":runtime,"runtime_totals":totals,"host_capabilities":attempts,"host_providers":host_providers,
        "reported_provider_cost":{"attempts":total_attempts,"reported_attempts":reported,
            "usd":(reported>0).then_some(amount)},
        "metered_provider_cost_usd":(reported == total_attempts).then_some(amount),"built_in_provider_cost_usd":0}),
    )
}

pub fn traces(state: &Path, before: Option<i64>) -> Result<Value> {
    let db = store::open(state)?;
    let mut rows = db.prepare("SELECT id,capability,kind,status,elapsed_ms,observed_at,tokens,cost_usd
        FROM host_calls WHERE id<?1 ORDER BY id DESC LIMIT 9")?
        .query_map([before.unwrap_or(i64::MAX)], |row| Ok(json!({"id":row.get::<_,i64>(0)?,
            "capability":row.get::<_,String>(1)?,"kind":row.get::<_,String>(2)?,"status":row.get::<_,String>(3)?,
            "elapsed_ms":row.get::<_,i64>(4)?,"observed_at_unix":row.get::<_,i64>(5)?,
            "reported_tokens":row.get::<_,Option<i64>>(6)?,"reported_cost_usd":row.get::<_,Option<f64>>(7)?})))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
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
