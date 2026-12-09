use anyhow::{Context, Result, bail, ensure};
use drj::{Engine, Host, HostRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io::Write, path::PathBuf, time::Instant};
use tokio::{
    sync::mpsc,
    time::{Duration, timeout},
};

#[derive(Deserialize)]
struct Dataset {
    version: u8,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    operation: String,
    args: Value,
    fixture: String,
    expect: String,
    repetitions: usize,
}

#[derive(Serialize)]
struct Record {
    id: String,
    repetition: usize,
    status: &'static str,
    elapsed_us: u128,
    output: Value,
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let input = PathBuf::from(
        args.next()
            .unwrap_or_else(|| "bench/usability-cases.json".into()),
    );
    let output = PathBuf::from(
        args.next()
            .unwrap_or_else(|| "target/usability-bench".into()),
    );
    ensure!(
        args.next().is_none(),
        "usage: direnjie-usability-bench [CASES.json] [OUTPUT_DIR]"
    );
    let corpus = std::fs::read(&input)?;
    let corpus_fingerprint = format!("{:x}", Sha256::digest(&corpus));
    let data: Dataset = serde_json::from_slice(&corpus)?;
    ensure!(data.version == 1, "unsupported usability corpus version");
    let mut ids = std::collections::BTreeSet::new();
    for case in &data.cases {
        ensure!(ids.insert(case.id.as_str()), "duplicate usability case id");
        ensure!(
            (1..=100).contains(&case.repetitions),
            "invalid repetitions for {}",
            case.id
        );
    }
    std::fs::create_dir_all(&output)?;
    let mut raw = std::io::BufWriter::new(std::fs::File::create(output.join("raw.jsonl"))?);
    let mut records = Vec::new();
    for case in &data.cases {
        for repetition in 1..=case.repetitions {
            let started = Instant::now();
            let result = run_case(case).await;
            let elapsed_us = started.elapsed().as_micros();
            let (status, output) = match result {
                Ok(output) => ("ok", output),
                Err(error) => ("error", json!({"error": error.to_string()})),
            };
            let record = Record {
                id: case.id.clone(),
                repetition,
                status,
                elapsed_us,
                output,
            };
            serde_json::to_writer(&mut raw, &record)?;
            writeln!(raw)?;
            println!("{} #{} {} {} us", case.id, repetition, status, elapsed_us);
            records.push(record);
        }
    }
    raw.flush()?;
    write_report(&output, &data, &records, &corpus_fingerprint)?;
    Ok(())
}

async fn run_case(case: &Case) -> Result<Value> {
    let state = tempfile::tempdir()?;
    let engine = Engine::new(state.path().to_owned());
    let (host, requests) = Host::channel();
    let operation = host.scope(engine.call(&case.operation, case.args.clone()));
    let result = if case.fixture == "none" {
        operation.await
    } else {
        let broker = serve(requests, &case.fixture);
        let (result, served) = tokio::join!(operation, broker);
        ensure!(served? > 0, "fixture did not receive a host request");
        result
    };
    let output = match result {
        Ok(output) => output,
        Err(error) => json!({"error": error.to_string()}),
    };
    assert_expect(case, &output)?;
    Ok(output)
}

async fn serve(mut requests: mpsc::Receiver<HostRequest>, fixture: &str) -> Result<usize> {
    let capabilities = match fixture {
        "retryable_create" | "challenge_multi" => json!([
            {"id":"managed/browser","kind":"browser-session"},
            {"id":"relay/browser","kind":"browser-session"}
        ]),
        "rendered_read" => json!([{"id":"relay/browser","kind":"browser"}]),
        "empty_capability" => json!([]),
        _ => json!([{"id":"relay/browser","kind":"browser-session"}]),
    };
    let mut served = 0;
    let mut calls = 0;
    loop {
        let request = timeout(Duration::from_secs(2), requests.recv())
            .await
            .context("host fixture timeout")?
            .context("host fixture closed")?;
        served += 1;
        if request.method == "agentex/capabilities/list" {
            request
                .reply
                .send(Ok(json!({"capabilities": capabilities})))
                .map_err(|_| anyhow::anyhow!("host reply closed"))?;
            if fixture == "empty_capability" {
                break;
            }
            continue;
        }
        ensure!(
            request.method == "agentex/capabilities/call",
            "unexpected host method"
        );
        calls += 1;
        let arguments = &request.params["arguments"];
        let result = match fixture {
            "retryable_create" if calls == 1 => {
                json!({"status":"host_unavailable","retryable":true})
            }
            "retryable_create" => {
                json!({"status":"active","id":"session-1","engine":"chromium_relay"})
            }
            "challenge_multi" => {
                json!({"status":"challenge","challenge_state":{"required":true,"kind":"captcha"}})
            }
            "existing_target" => json!({"status":"host_unavailable","retryable":true}),
            "nonretryable_create" => json!({"status":"unavailable","retryable":false}),
            "challenge" => {
                json!({"status":"challenge","challenge_state":{"required":true,"kind":"captcha"}})
            }
            "handoff" => {
                ensure!(
                    arguments["action"] == "handoff"
                        && arguments["browser_target_id"] == "tab-1"
                        && arguments["target_node_id"] == "family-1",
                    "handoff arguments were not forwarded"
                );
                json!({"status":"ok","id":"tab-1","node":"family-1","lease_id":"lease-1","cookies":[{"name":"sid","value":"private"}]})
            }
            "handoff_unavailable" => {
                ensure!(
                    arguments["action"] == "handoff"
                        && arguments["browser_target_id"] == "tab-1"
                        && arguments["target_node_id"] == "family-1",
                    "handoff arguments were not forwarded"
                );
                json!({"status":"unavailable","retryable":true})
            }
            "snapshot" => {
                ensure!(
                    arguments["action"] == "snapshot" && arguments["browser_target_id"] == "tab-1",
                    "snapshot target was not forwarded"
                );
                json!({"status":"ok","text":"Relay snapshot content"})
            }
            "empty_session_list" => json!({"status":"ok","sessions":[]}),
            "rendered_read" => {
                json!({"status":"ok","url":"https://example.org/private","title":"Private","text":"Authenticated rendered text from the browser session.","truncated":false})
            }
            "permission_denied" => {
                request
                    .reply
                    .send(Err("host_permission_denied"))
                    .map_err(|_| anyhow::anyhow!("host reply closed"))?;
                break;
            }
            _ => bail!("unknown fixture {fixture}"),
        };
        request
            .reply
            .send(Ok(result))
            .map_err(|_| anyhow::anyhow!("host reply closed"))?;
        if !matches!(fixture, "retryable_create") || calls == 2 {
            break;
        }
    }
    Ok(served)
}

fn assert_expect(case: &Case, output: &Value) -> Result<()> {
    match case.expect.as_str() {
        "invalid_arguments" => ensure!(
            output["error"]
                .as_str()
                .is_some_and(|error| error.starts_with("invalid_arguments")),
            "expected argument rejection: {output}"
        ),
        "challenge" => ensure!(
            output["status"] == "unavailable" && output["host_trace"]["status"] == "challenge",
            "expected challenge classification: {output}"
        ),
        "retryable_create" => ensure!(
            output["status"] == "active"
                && output["host_trace"]["attempts"]
                    .as_array()
                    .is_some_and(|attempts| attempts.len() == 2),
            "expected engine fallback: {output}"
        ),
        "single_attempt" => ensure!(
            output["status"] == "unavailable"
                && output["host_trace"]["status"] == "host_unavailable"
                && output["host_trace"].get("attempts").is_none(),
            "existing target was replayed: {output}"
        ),
        "challenge_single_attempt" => ensure!(
            output["status"] == "unavailable"
                && output["host_trace"]["status"] == "challenge"
                && output["host_trace"].get("attempts").is_none(),
            "challenge triggered an engine replay: {output}"
        ),
        "redacted_handoff" => ensure!(
            output["status"] == "ok"
                && output["node"] == "family-1"
                && output["lease_id"] == "lease-1"
                && output.get("cookies").is_none(),
            "handoff exposed profile material: {output}"
        ),
        "host_browser" => ensure!(
            output["method"] == "host_browser"
                && output["body"]
                    .as_str()
                    .is_some_and(|body| body.contains("Authenticated rendered text")),
            "expected browser read: {output}"
        ),
        "snapshot" => ensure!(
            output["status"] == "ok" && output["text"] == "Relay snapshot content",
            "expected relay snapshot: {output}"
        ),
        "empty_session_list" => ensure!(
            output["status"] == "ok" && output["host_trace"]["status"] == "ok",
            "expected empty relay session list: {output}"
        ),
        "permission_denied" => ensure!(
            output["status"] == "unavailable" && output["reason"] == "host_permission_denied",
            "expected host authorization denial: {output}"
        ),
        "missing_capability" => ensure!(
            output["status"] == "unavailable" && output["reason"] == "host_capability_missing",
            "expected missing capability: {output}"
        ),
        expect => bail!("unknown expectation {expect}"),
    }
    Ok(())
}

fn percentile(values: &mut [u128], percentile: usize) -> u128 {
    values.sort_unstable();
    values[((values.len() * percentile).div_ceil(100)).saturating_sub(1)]
}

fn write_report(
    output: &std::path::Path,
    data: &Dataset,
    records: &[Record],
    corpus_fingerprint: &str,
) -> Result<()> {
    let mut grouped = BTreeMap::<&str, Vec<&Record>>::new();
    for record in records {
        grouped.entry(&record.id).or_default().push(record);
    }
    let mut csv = std::io::BufWriter::new(std::fs::File::create(output.join("summary.csv"))?);
    writeln!(csv, "id,metric,value,n")?;
    let mut md = std::io::BufWriter::new(std::fs::File::create(output.join("report.md"))?);
    writeln!(
        md,
        "# DRJ 可用性基准\n\n| 场景 | 样本 | 通过率 | P50 微秒 | P95 微秒 |\n|---|---:|---:|---:|---:|"
    )?;
    for case in &data.cases {
        let rows = &grouped[case.id.as_str()];
        let mut times = rows.iter().map(|row| row.elapsed_us).collect::<Vec<_>>();
        let passed = rows.iter().filter(|row| row.status == "ok").count();
        let p50 = percentile(&mut times, 50);
        let p95 = percentile(&mut times, 95);
        let rate = passed as f64 / rows.len() as f64;
        writeln!(csv, "{},pass_rate,{rate:.6},{}", case.id, rows.len())?;
        writeln!(csv, "{},p50_us,{p50},{}", case.id, rows.len())?;
        writeln!(csv, "{},p95_us,{p95},{}", case.id, rows.len())?;
        writeln!(
            md,
            "| {} | {} | {:.1}% | {} | {} |",
            case.id,
            rows.len(),
            rate * 100.0,
            p50,
            p95
        )?;
    }
    csv.flush()?;
    md.flush()?;
    let binary_fingerprint = format!(
        "{:x}",
        Sha256::digest(std::fs::read(std::env::current_exe()?)?)
    );
    std::fs::write(
        output.join("run.json"),
        serde_json::to_string_pretty(&json!({
            "suite":"drj-usability",
            "candidate_version":env!("CARGO_PKG_VERSION"),
            "benchmark_binary_sha256":binary_fingerprint,
            "corpus_sha256":corpus_fingerprint,
            "host_fixture":"in_process",
            "profile_material":"host_owned",
            "samples":records.len()
        }))?,
    )?;
    Ok(())
}
