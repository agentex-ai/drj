use crate::{health, net, search};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::{OnceCell, mpsc, oneshot};

pub const EXTENSION: &str = "io.github.agentex-ai/host-capabilities";

tokio::task_local! {
    static HOST: Option<Host>;
}

#[derive(Clone)]
pub struct Host {
    requests: mpsc::Sender<Request>,
    catalog: Arc<OnceCell<Result<Vec<Capability>, &'static str>>>,
    limits: Arc<Mutex<CallLimits>>,
}

pub struct Request {
    pub method: &'static str,
    pub params: Value,
    pub reply: oneshot::Sender<Result<Value, &'static str>>,
}

#[derive(Deserialize)]
struct Capability {
    id: String,
    kind: String,
    bounds: Option<Budget>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Budget {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_cost_microusd: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
}

#[derive(Default)]
struct CallLimits {
    reader_used: bool,
    remaining: Option<Budget>,
    bounds_exceeded: bool,
}

impl CallLimits {
    fn reserve(
        &mut self,
        kind: &str,
        bounds: Option<Budget>,
    ) -> Result<Option<Budget>, &'static str> {
        if kind == "reader" && self.reader_used {
            return Err("reader_limit");
        }
        if self.bounds_exceeded {
            return Err("bounds_exceeded");
        }
        let mut reserved = Budget::default();
        if let Some(remaining) = &mut self.remaining {
            let bounds = bounds.unwrap_or_default();
            let cost = remaining
                .max_cost_microusd
                .map(|_| bounds.max_cost_microusd.ok_or("bounds_unknown"))
                .transpose()?;
            let tokens = remaining
                .max_tokens
                .map(|_| bounds.max_tokens.ok_or("bounds_unknown"))
                .transpose()?;
            let subtract = |balance: Option<u64>, amount: Option<u64>| {
                balance
                    .zip(amount)
                    .map(|(balance, amount)| {
                        balance.checked_sub(amount).ok_or("insufficient_budget")
                    })
                    .transpose()
            };
            *remaining = Budget {
                max_cost_microusd: subtract(remaining.max_cost_microusd, cost)?,
                max_tokens: subtract(remaining.max_tokens, tokens)?,
            };
            reserved = Budget {
                max_cost_microusd: cost,
                max_tokens: tokens,
            };
        }
        self.reader_used |= kind == "reader";
        Ok(
            (reserved.max_cost_microusd.is_some() || reserved.max_tokens.is_some())
                .then_some(reserved),
        )
    }
}

pub struct Response {
    pub result: Option<Value>,
    pub trace: Value,
}

impl Host {
    pub fn channel() -> (Self, mpsc::Receiver<Request>) {
        let (requests, receiver) = mpsc::channel(8);
        (
            Self {
                requests,
                catalog: Default::default(),
                limits: Default::default(),
            },
            receiver,
        )
    }

    pub async fn scope<T>(self, future: impl Future<Output = T>) -> T {
        HOST.scope(Some(self), future).await
    }

    async fn request(&self, method: &'static str, params: Value) -> Result<Value, &'static str> {
        let (reply, response) = oneshot::channel();
        self.requests
            .send(Request {
                method,
                params,
                reply,
            })
            .await
            .map_err(|_| "host_unavailable")?;
        response.await.map_err(|_| "host_unavailable")?
    }

    async fn catalog(&self) -> Result<&[Capability], &'static str> {
        self.catalog
            .get_or_init(|| async {
                let value = self.request("agentex/capabilities/list", json!({})).await?;
                let entries: Vec<Capability> =
                    serde_json::from_value(value["capabilities"].clone())
                        .map_err(|_| "host_invalid_response")?;
                if entries.len() > 8 || entries.iter().any(|entry| !valid_capability(&entry.id)) {
                    return Err("host_invalid_response");
                }
                Ok(entries)
            })
            .await
            .as_ref()
            .map(Vec::as_slice)
            .map_err(|err| *err)
    }
}

pub(crate) fn inherit<F: Future>(future: F) -> impl Future<Output = F::Output> {
    HOST.scope(HOST.try_with(Clone::clone).ok().flatten(), future)
}

pub(crate) async fn limited<T>(budget: Budget, future: impl Future<Output = T>) -> T {
    let host = HOST.try_with(Clone::clone).ok().flatten().map(|mut host| {
        host.limits = Arc::new(Mutex::new(CallLimits {
            remaining: Some(budget),
            ..Default::default()
        }));
        host
    });
    HOST.scope(host, future).await
}

pub(crate) fn active() -> bool {
    HOST.try_with(Option::is_some).unwrap_or(false)
}

pub(crate) fn valid_capability(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/_-".contains(&byte))
}

pub(crate) async fn capabilities(kind: &str) -> Result<Vec<String>, &'static str> {
    let Some(host) = HOST.try_with(Clone::clone).ok().flatten() else {
        return Ok(Vec::new());
    };
    Ok(host
        .catalog()
        .await?
        .iter()
        .filter(|entry| entry.kind == kind)
        .map(|entry| entry.id.clone())
        .collect())
}

pub(crate) async fn call(kind: &'static str, args: Value) -> Option<Response> {
    call_selected(kind, None, args).await
}

pub(crate) async fn call_selected(
    kind: &'static str,
    selected: Option<&str>,
    args: Value,
) -> Option<Response> {
    let host = HOST.try_with(Clone::clone).ok().flatten()?;
    let start = Instant::now();
    let entries = match host.catalog().await {
        Ok(entries) => entries,
        Err(error) => {
            return Some(Response {
                result: None,
                trace: json!({"provider":"host","kind":kind,"capability":null,
                "status":error,"elapsed_ms":start.elapsed().as_millis()}),
            });
        }
    };
    let mut attempts = Vec::new();
    let mut output = None;
    let state = health::state();
    let mut calls = 0;
    // ponytail: honor grant order among healthy peers. The host owns price-aware
    // routing within each peer and keeps billing records.
    for entry in entries
        .iter()
        .filter(|entry| entry.kind == kind && selected.is_none_or(|id| entry.id == id))
    {
        let provider = format!("host:{kind}:{}", entry.id);
        let now = jiff::Timestamp::now().as_second();
        let cooling = state
            .as_deref()
            .and_then(|state| health::cooldown(state, &provider, now).ok().flatten());
        if let Some((until, status)) = cooling {
            let trace = json!({"provider":"host","capability":entry.id,"kind":kind,
                "status":"host_cooldown","previous_status":status,"retry_until_unix":until});
            attempts.push(trace.clone());
            if output.is_none() {
                output = Some(Response {
                    result: None,
                    trace,
                });
            }
            continue;
        }
        // ponytail: reserve the full bound once before dispatch, including requests that time out.
        let reservation = host
            .limits
            .lock()
            .expect("host limits poisoned")
            .reserve(kind, entry.bounds);
        let reserved = match reservation {
            Ok(reserved) => reserved,
            Err(reason) => {
                let trace = json!({"provider":"host","kind":kind,"status":"host_budget",
                    "capability":entry.id,"budget_reason":reason,"declared_bounds":entry.bounds});
                attempts.push(trace.clone());
                if output.is_none() {
                    output = Some(Response {
                        result: None,
                        trace,
                    });
                }
                if matches!(reason, "reader_limit" | "bounds_exceeded") {
                    break;
                }
                continue;
            }
        };
        let attempt = Instant::now();
        let response = host
            .request(
                "agentex/capabilities/call",
                json!({"id":entry.id,"arguments":args}),
            )
            .await;
        let status = match &response {
            Ok(data) => reply_status(kind, &args, data),
            Err(error) => *error,
        };
        let tokens = response
            .as_ref()
            .ok()
            .and_then(|value| value["usage"]["total_tokens"].as_i64())
            .filter(|&tokens| tokens >= 0);
        let cost = response
            .as_ref()
            .ok()
            .and_then(|value| value["usage"]["cost_usd"].as_f64())
            .filter(|cost| (0.0..=1_000_000.0).contains(cost));
        let mut trace = json!({"provider":"host","capability":entry.id,"kind":kind,
            "status":status,"elapsed_ms":attempt.elapsed().as_millis()});
        let session_retryable = kind == "browser-session"
            && browser_session_retry_allowed(&args)
            && response
                .as_ref()
                .ok()
                .is_some_and(|data| data["retryable"].as_bool() == Some(true));
        if session_retryable {
            trace["retryable"] = json!(true);
        }
        if status == "challenge"
            && let Some(data) = response.as_ref().ok()
        {
            for key in ["challenge_state", "warning_code", "reason"] {
                if let Some(value) = data.get(key) {
                    trace[key] = value.clone();
                }
            }
        }
        if let Some(cost) = cost {
            trace["reported_cost_usd"] = json!(cost);
        }
        if let Some(tokens) = tokens {
            trace["reported_tokens"] = json!(tokens);
        }
        if let Some(reserved) = reserved {
            trace["reserved"] = json!(reserved);
        }
        let exceeded = entry.bounds.is_some_and(|bounds| {
            tokens
                .zip(bounds.max_tokens)
                .is_some_and(|(n, max)| n as u64 > max)
                || cost
                    .zip(bounds.max_cost_microusd)
                    .is_some_and(|(usd, max)| usd > max as f64 / 1_000_000.0)
        });
        if let Some(bounds) = entry.bounds {
            trace["declared_bounds"] = json!(bounds);
        }
        if exceeded {
            trace["bounds_exceeded"] = json!(true);
            let mut limits = host.limits.lock().expect("host limits poisoned");
            limits.bounds_exceeded = limits.remaining.is_some();
        }
        health::host_attempt(
            &entry.id,
            kind,
            if exceeded {
                "host_bound_exceeded"
            } else {
                status
            },
            attempt.elapsed(),
            tokens,
            cost,
        );
        if let Some(state) = &state
            && matches!(
                status,
                "ok" | "empty"
                    | "challenge"
                    | "host_timeout"
                    | "host_unavailable"
                    | "host_invalid_response"
            )
        {
            let _ = health::observe(state, &provider, jiff::Timestamp::now().as_second(), &trace);
        }
        attempts.push(trace.clone());
        output = Some(Response {
            result: (status == "ok").then(|| response.ok()).flatten(),
            trace,
        });
        calls += 1;
        if calls == 2
            || selected.is_some()
            || kind == "reader"
            || status == "ok"
            || status == "host_transport_timeout"
            || kind == "model" && status != "host_permission_denied"
            || kind == "browser" && start.elapsed().as_secs() >= 10
            || kind == "browser-session"
                && args["timeout_ms"].is_null()
                && start.elapsed().as_secs() >= 10
            || kind == "browser-session"
                && !(session_retryable
                    && matches!(
                        status,
                        "host_unavailable" | "host_timeout" | "host_invalid_response"
                    ))
        {
            break;
        }
    }
    let mut output = output?;
    if attempts.len() > 1 {
        output.trace["attempts"] = json!(attempts);
    }
    Some(output)
}

fn reply_status(kind: &str, args: &Value, data: &Value) -> &'static str {
    if !data.is_object() {
        return "host_invalid_response";
    }
    if browser_challenge_payload(data) {
        return "challenge";
    }
    match data["status"].as_str() {
        Some("no_results" | "empty") if kind != "browser-session" => return "empty",
        Some("challenge" | "login_wall" | "browser_required" | "captcha_required") => {
            return "challenge";
        }
        Some("warning") if browser_challenge_payload(data) => return "challenge",
        Some("active" | "idle")
            if kind == "browser-session"
                && matches!(args["action"].as_str(), Some("create" | "get")) => {}
        Some("navigated") if kind == "browser-session" && args["action"] == "navigate" => {}
        Some("accepted" | "transferred")
            if kind == "browser-session" && args["action"] == "handoff" => {}
        Some("ok" | "partial") | None => {}
        _ => return "host_unavailable",
    }
    match kind {
        "search" => match data["results"].as_array() {
            Some(items)
                if items.iter().take(10).any(|item| {
                    item["url"]
                        .as_str()
                        .is_some_and(|url| net::web_url(url).is_ok())
                        && item["title"]
                            .as_str()
                            .is_some_and(|title| !title.trim().is_empty())
                }) =>
            {
                "ok"
            }
            _ if search::grounded_answer(data).is_some() => "ok",
            Some(items) if items.is_empty() => "empty",
            _ => "host_invalid_response",
        },
        "browser" | "reader" => {
            if data
                .get("challenge_state")
                .and_then(Value::as_object)
                .is_some_and(|state| {
                    state.get("required").and_then(Value::as_bool) == Some(true)
                        || state.get("requires_browser").and_then(Value::as_bool) == Some(true)
                        || state.get("requires_human").and_then(Value::as_bool) == Some(true)
                        || matches!(
                            state
                                .get("status")
                                .and_then(Value::as_str)
                                .or_else(|| state.get("kind").and_then(Value::as_str))
                                .or_else(|| state.get("code").and_then(Value::as_str)),
                            Some(
                                "required"
                                    | "blocked"
                                    | "login_wall"
                                    | "captcha"
                                    | "soft"
                                    | "hard"
                                    | "browser_required"
                            )
                        )
                })
                || matches!(
                    data["warning_code"].as_str().or(data["reason"].as_str()),
                    Some("challenge" | "login_wall" | "browser_required" | "captcha_required")
                )
            {
                return "challenge";
            }
            let requested = args["url"].as_str().and_then(|url| net::web_url(url).ok());
            let final_url = data["url"].as_str().and_then(|url| net::web_url(url).ok());
            let minimum_text = if args["browser_target_id"].as_str().is_some() {
                1
            } else {
                80
            };
            if requested
                .zip(final_url)
                .is_some_and(|(first, last)| first.origin() == last.origin())
                && data["truncated"].is_boolean()
                && data["text"]
                    .as_str()
                    .is_some_and(|text| (minimum_text..=48 * 1024).contains(&text.trim().len()))
            {
                "ok"
            } else {
                "host_invalid_response"
            }
        }
        "browser-session" => browser_session_status(args, data),
        "model" if data["claims"].is_array() => "ok",
        "crawl"
            if matches!(
                data["state"].as_str(),
                Some("running" | "completed" | "failed" | "cancelled")
            ) && data
                .get("pages")
                .is_none_or(|pages| pages.as_array().is_some_and(|pages| pages.len() <= 10))
                && data.get("provider_job_id").is_none_or(|id| {
                    id.as_str().is_some_and(|id| {
                        !id.is_empty()
                            && id.len() <= 128
                            && id
                                .bytes()
                                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
                    })
                }) =>
        {
            "ok"
        }
        _ => "host_invalid_response",
    }
}

fn browser_session_retry_allowed(args: &Value) -> bool {
    match args["action"].as_str() {
        Some("create") => true,
        // A target-less navigation may still create a session. Existing targets
        // are stateful and must never be replayed on another provider.
        Some("navigate") => {
            args["session_id"].as_str().is_none() && args["browser_target_id"].as_str().is_none()
        }
        _ => false,
    }
}

fn browser_challenge_payload(data: &Value) -> bool {
    fn marker(value: &Value) -> bool {
        match value {
            Value::Bool(value) => *value,
            Value::String(value) => matches!(
                value.as_str(),
                "challenge"
                    | "login"
                    | "login_wall"
                    | "captcha"
                    | "captcha_required"
                    | "browser_required"
                    | "required"
                    | "blocked"
                    | "soft"
                    | "hard"
            ),
            Value::Object(object) => {
                object.get("required").and_then(Value::as_bool) == Some(true)
                    || object.get("requires_browser").and_then(Value::as_bool) == Some(true)
                    || object.get("requires_human").and_then(Value::as_bool) == Some(true)
                    || object.get("kind").is_some_and(marker)
                    || object.get("status").is_some_and(marker)
                    || object.get("code").is_some_and(marker)
            }
            _ => false,
        }
    }

    data.get("challenge_state").is_some_and(marker)
        || data.get("challenge").is_some_and(marker)
        || data.get("login_wall").is_some_and(marker)
        || data.get("browser_required").is_some_and(marker)
        || data.get("captcha_required").is_some_and(marker)
        || data.get("warning_code").is_some_and(marker)
        || data.get("reason").is_some_and(marker)
        || data
            .get("warning_codes")
            .and_then(Value::as_array)
            .is_some_and(|codes| codes.iter().any(marker))
}

fn browser_session_status(args: &Value, data: &Value) -> &'static str {
    let action = args["action"].as_str().unwrap_or_default();
    if !(matches!(
        data["status"].as_str(),
        None | Some("ok" | "partial" | "empty")
    ) || matches!(action, "create" | "get")
        && matches!(data["status"].as_str(), Some("active" | "idle"))
        || action == "navigate" && data["status"] == "navigated")
    {
        return "host_unavailable";
    }
    let reference = |value: &Value| {
        value
            .as_str()
            .is_some_and(|id| !id.trim().is_empty() && id.len() <= 128)
    };
    match action {
        "list" => match data.get("sessions") {
            Some(Value::Array(sessions))
                if sessions.len() <= 32
                    && sessions.iter().all(|session| {
                        session.is_object()
                            && (reference(&session["id"]) || reference(&session["session_id"]))
                    }) =>
            {
                "ok"
            }
            None => "host_invalid_response",
            _ => "host_invalid_response",
        },
        "create" => {
            if reference(&data["session_id"]) || reference(&data["id"]) {
                "ok"
            } else {
                "host_invalid_response"
            }
        }
        "get" => {
            if (reference(&data["session_id"]) || reference(&data["id"]))
                && data["status"].as_str().is_some()
            {
                "ok"
            } else {
                "host_invalid_response"
            }
        }
        "navigate" => {
            let id_ok = reference(&data["session_id"])
                || reference(&data["id"])
                || reference(&data["target_id"]);
            let url_ok = data["url"]
                .as_str()
                .and_then(|url| net::web_url(url).ok())
                .is_some();
            if data["status"] == "navigated" || id_ok && url_ok {
                "ok"
            } else {
                "host_invalid_response"
            }
        }
        "snapshot" | "screenshot" | "monitor" => {
            if data["text"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty())
                || data["content"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty())
                || data["tree"]
                    .as_str()
                    .is_some_and(|tree| !tree.trim().is_empty())
                || data["accessibility_tree"]
                    .as_str()
                    .is_some_and(|tree| !tree.trim().is_empty())
                || data["interactive_tree"]
                    .as_str()
                    .is_some_and(|tree| !tree.trim().is_empty())
                || data["screenshot"]
                    .as_str()
                    .is_some_and(|image| !image.trim().is_empty())
                || data.get("monitor").is_some_and(Value::is_object)
                || data.get("image").is_some_and(Value::is_object)
                || data.get("text").is_some_and(Value::is_object)
                || data.get("text_monitor").is_some_and(Value::is_object)
            {
                "ok"
            } else {
                "host_invalid_response"
            }
        }
        "close" => "ok",
        "execute" | "handoff" => {
            if data.get("status").is_some()
                || reference(&data["session_id"])
                || reference(&data["id"])
                || data["page_url"]
                    .as_str()
                    .and_then(|url| net::web_url(url).ok())
                    .is_some()
                || data["page_title"].as_str().is_some()
                || data.get("extracted_data").is_some()
            {
                "ok"
            } else {
                "host_invalid_response"
            }
        }
        _ => "host_invalid_response",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_host_calls_share_both_reservations_and_skip_unknown_bounds() {
        let (host, mut requests) = Host::channel();
        let budget = Budget {
            max_cost_microusd: Some(500),
            max_tokens: Some(50),
        };
        let client = host.scope(limited(budget, async {
            let args = json!({"query":"Cargo"});
            let (first, second) = tokio::join!(call("search", args.clone()), call("search", args));
            let a = first.unwrap();
            let b = second.unwrap();
            let (sent, skipped) = if a.result.is_some() { (a, b) } else { (b, a) };
            assert_eq!(
                sent.trace["reserved"],
                json!({"max_cost_microusd":250,"max_tokens":50})
            );
            assert_eq!(sent.trace["attempts"][0]["budget_reason"], "bounds_unknown");
            assert_eq!(sent.trace["reported_tokens"], 51);
            assert_eq!(sent.trace["bounds_exceeded"], true);
            assert!(skipped.result.is_none());
            assert_eq!(
                skipped.trace["attempts"][1]["budget_reason"],
                "insufficient_budget"
            );
            let again = call("search", json!({"query":"Rust"})).await.unwrap();
            assert_eq!(again.trace["budget_reason"], "bounds_exceeded");
        }));
        let broker = async {
            requests.recv().await.unwrap().reply.send(Ok(json!({"capabilities":[
                {"id":"unknown/search","kind":"search","bounds":{"max_cost_microusd":0}},
                {"id":"paid/search","kind":"search","bounds":{"max_cost_microusd":250,"max_tokens":50}}
            ]}))).unwrap();
            let request = requests.recv().await.unwrap();
            assert_eq!(request.params["id"], "paid/search");
            // Let both joined calls attempt admission before releasing the response.
            tokio::task::yield_now().await;
            request
                .reply
                .send(Ok(
                    json!({"results":[{"url":"https://example.org/","title":"Result"}],
                "usage":{"cost_usd":0.0002,"total_tokens":51}}),
                ))
                .unwrap();
        };
        tokio::join!(client, broker);
        assert!(requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn only_discovered_capabilities_can_receive_arguments() {
        assert!(call("search", json!({})).await.is_none());
        let (host, mut requests) = Host::channel();
        let tool = host.scope(async {
            assert!(
                call("browser", json!({"url":"https://example.org"}))
                    .await
                    .is_none()
            );
            let attempt = call("search", json!({"query":"Cargo lockfile"}))
                .await
                .unwrap();
            assert_eq!(attempt.trace["capability"], "peer/search_tool");
            assert_eq!(attempt.trace["status"], "host_permission_denied");
            assert!(attempt.result.is_none());
        });
        let broker = async {
            let request = requests.recv().await.unwrap();
            assert_eq!(request.method, "agentex/capabilities/list");
            request
                .reply
                .send(Ok(
                    json!({"capabilities":[{"id":"peer/search_tool","kind":"search"}]}),
                ))
                .unwrap();
            let request = requests.recv().await.unwrap();
            assert_eq!(request.method, "agentex/capabilities/call");
            assert_eq!(
                request.params,
                json!({"id":"peer/search_tool","arguments":{"query":"Cargo lockfile"}})
            );
            request.reply.send(Err("host_permission_denied")).unwrap();
        };
        tokio::join!(tool, broker);
    }

    #[tokio::test]
    async fn reader_uses_one_request_and_rejects_cross_origin_text() {
        let (host, mut requests) = Host::channel();
        let args = json!({"url":"https://example.org/item"});
        let tool = host.scope(async {
            let rejected = call("reader", args.clone()).await.unwrap();
            assert!(rejected.result.is_none());
            assert_eq!(rejected.trace["status"], "host_invalid_response");
            let again = call("reader", args.clone()).await.unwrap();
            assert!(again.result.is_none());
            assert_eq!(again.trace["status"], "host_budget");
        });
        let broker =
            async {
                requests.recv().await.unwrap().reply.send(Ok(json!({"capabilities":[
                {"id":"primary/reader","kind":"reader"}, {"id":"backup/reader","kind":"reader"}
            ]}))).unwrap();
                let request = requests.recv().await.unwrap();
                assert_eq!(request.params["id"], "primary/reader");
                request
                    .reply
                    .send(Ok(json!({"url":"https://example.net/item",
                "text":"Article text. ".repeat(8),"truncated":false})))
                    .unwrap();
            };
        tokio::join!(tool, broker);
        assert!(requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn search_continues_to_a_second_authorized_peer_after_a_timeout() {
        let (host, mut requests) = Host::channel();
        let tool = host.scope(async {
            let result = call("search", json!({"query":"Cargo workspace"}))
                .await
                .unwrap();
            assert_eq!(result.trace["capability"], "secondary/search_tool");
            assert_eq!(result.trace["attempts"][0]["status"], "host_timeout");
            assert_eq!(result.trace["attempts"][1]["status"], "ok");
            assert!(result.result.is_some());
            let again = call("search", json!({"query":"Cargo resolver"}))
                .await
                .unwrap();
            assert_eq!(again.trace["attempts"][0]["status"], "host_cooldown");
            assert_eq!(again.trace["capability"], "secondary/search_tool");
        });
        let broker = async {
            requests
                .recv()
                .await
                .unwrap()
                .reply
                .send(Ok(json!({"capabilities":[
                    {"id":"primary/search_tool","kind":"search"},
                    {"id":"secondary/search_tool","kind":"search"}
                ]})))
                .unwrap();
            let first = requests.recv().await.unwrap();
            assert_eq!(first.params["id"], "primary/search_tool");
            first.reply.send(Err("host_timeout")).unwrap();
            let second = requests.recv().await.unwrap();
            assert_eq!(second.params["id"], "secondary/search_tool");
            second
                .reply
                .send(Ok(
                    json!({"results":[{"url":"https://doc.rust-lang.org/cargo/","title":"Cargo"}]}),
                ))
                .unwrap();
            let again = requests.recv().await.unwrap();
            assert_eq!(again.params["id"], "secondary/search_tool");
            again.reply.send(Ok(json!({"results":[]}))).unwrap();
        };
        let state = tempfile::tempdir().unwrap();
        let measured = health::measure(state.path(), "web_search", async {
            tool.await;
            Ok(json!({}))
        });
        tokio::join!(measured, broker).0.unwrap();
    }

    #[test]
    fn browser_session_status_accepts_empty_lists_and_rejects_unscoped_snapshots() {
        assert_eq!(
            browser_session_status(
                &json!({"action":"list"}),
                &json!({"status":"empty","sessions":[]})
            ),
            "ok"
        );
        assert_eq!(
            browser_session_status(
                &json!({"action":"list"}),
                &json!({"sessions":[{"id":"tab-1"}]})
            ),
            "ok"
        );
        assert_eq!(
            browser_session_status(&json!({"action":"snapshot"}), &json!({"status":"ok"})),
            "host_invalid_response"
        );
        assert_eq!(
            browser_session_status(
                &json!({"action":"monitor"}),
                &json!({"kind":"text","text":{"title":"Page"}})
            ),
            "ok"
        );
        assert_eq!(
            browser_session_status(
                &json!({"action":"get"}),
                &json!({"id":"tab-1","status":"active","engine":"chromium_relay"})
            ),
            "ok"
        );
        assert_eq!(
            browser_session_status(
                &json!({"action":"create"}),
                &json!({"id":"tab-2","status":"active","engine":"chromium_managed"})
            ),
            "ok"
        );
        assert_eq!(
            browser_session_status(
                &json!({"action":"snapshot"}),
                &json!({"status":"ok","content":"rendered page"})
            ),
            "ok"
        );
        assert_eq!(
            browser_session_status(
                &json!({"action":"execute"}),
                &json!({"page_url":"https://example.org","page_title":"Example"})
            ),
            "ok"
        );
        assert_eq!(
            browser_session_status(&json!({"action":"close"}), &json!({})),
            "ok"
        );
        assert_eq!(
            reply_status(
                "browser-session",
                &json!({"action":"navigate"}),
                &json!({"status":"navigated"})
            ),
            "ok"
        );
        assert_eq!(
            reply_status(
                "browser",
                &json!({"url":"https://example.org"}),
                &json!({"status":"ok","challenge_state":{"required":true}})
            ),
            "challenge"
        );
        assert_eq!(
            reply_status(
                "browser",
                &json!({"url":"https://example.org"}),
                &json!({"status":"warning","warning_code":"login_wall"})
            ),
            "challenge"
        );
        assert_eq!(
            reply_status(
                "browser",
                &json!({"url":"https://example.org"}),
                &json!({"status":"ok","browser_required":true})
            ),
            "challenge"
        );
        assert_eq!(
            reply_status(
                "browser",
                &json!({"url":"https://example.org"}),
                &json!({"status":"ok","challenge_state":{"kind":"login"}})
            ),
            "challenge"
        );
        assert_eq!(
            reply_status(
                "browser",
                &json!({"url":"https://example.org"}),
                &json!({"status":"ok","challenge_state":{"kind":"hard","requires_human":true}})
            ),
            "challenge"
        );
    }

    #[tokio::test]
    async fn browser_session_stateful_actions_are_sent_once() {
        let (host, mut requests) = Host::channel();
        let tool = host.scope(async {
            let response = call(
                "browser-session",
                json!({"action":"create","profile_id":"private"}),
            )
            .await
            .unwrap();
            assert!(response.result.is_some());
            assert_eq!(response.trace["status"], "ok");
        });
        let broker = async {
            requests
                .recv()
                .await
                .unwrap()
                .reply
                .send(Ok(json!({
                    "capabilities":[
                        {"id":"managed/browser","kind":"browser-session"},
                        {"id":"relay/browser","kind":"browser-session"}
                    ]
                })))
                .unwrap();
            let request = requests.recv().await.unwrap();
            assert_eq!(request.params["id"], "managed/browser");
            assert_eq!(
                request.params["arguments"],
                json!({"action":"create","profile_id":"private"})
            );
            request
                .reply
                .send(Ok(json!({"status":"ok","id":"tab-1"})))
                .unwrap();
            assert!(requests.try_recv().is_err());
        };
        tokio::join!(tool, broker);
    }

    #[tokio::test]
    async fn browser_session_retries_only_an_uncommitted_engine_failure() {
        let (host, mut requests) = Host::channel();
        let tool = host.scope(async {
            let response = call("browser-session", json!({"action":"create"}))
                .await
                .unwrap();
            assert!(response.result.is_some());
            assert_eq!(response.trace["capability"], "relay/browser");
            assert_eq!(response.trace["attempts"][0]["retryable"], true);
        });
        let broker = async {
            requests
                .recv()
                .await
                .unwrap()
                .reply
                .send(Ok(json!({
                    "capabilities":[
                        {"id":"managed/browser","kind":"browser-session"},
                        {"id":"relay/browser","kind":"browser-session"}
                    ]
                })))
                .unwrap();
            let first = requests.recv().await.unwrap();
            assert_eq!(first.params["id"], "managed/browser");
            first
                .reply
                .send(Ok(json!({"status":"unavailable","retryable":true})))
                .unwrap();
            let second = requests.recv().await.unwrap();
            assert_eq!(second.params["id"], "relay/browser");
            second
                .reply
                .send(Ok(json!({"status":"ok","id":"tab-2"})))
                .unwrap();
        };
        tokio::join!(tool, broker);
    }

    #[tokio::test]
    async fn browser_session_does_not_replay_an_existing_target() {
        let (host, mut requests) = Host::channel();
        let tool = host.scope(async {
            let response = call(
                "browser-session",
                json!({"action":"navigate","session_id":"tab-1","url":"https://example.org"}),
            )
            .await
            .unwrap();
            assert!(response.result.is_none());
            assert_eq!(response.trace["status"], "host_unavailable");
        });
        let broker = async {
            requests
                .recv()
                .await
                .unwrap()
                .reply
                .send(Ok(json!({
                    "capabilities":[
                        {"id":"managed/browser","kind":"browser-session"},
                        {"id":"relay/browser","kind":"browser-session"}
                    ]
                })))
                .unwrap();
            let request = requests.recv().await.unwrap();
            assert_eq!(request.params["id"], "managed/browser");
            request
                .reply
                .send(Ok(json!({"status":"unavailable","retryable":true})))
                .unwrap();
            assert!(requests.try_recv().is_err());
        };
        tokio::join!(tool, broker);
    }
}
