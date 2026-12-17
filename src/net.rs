use crate::health;
use anyhow::{Context, Result, ensure};
use encoding_rs::Encoding;
use reqwest::{Client, Response, StatusCode, header};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    io::Read,
    net::{IpAddr, SocketAddr},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};
use url::{Host, Origin, Url};

pub const MAX_BODY: usize = 2 * 1024 * 1024;
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(14);
pub(crate) const MAX_DOWNLOAD: usize = 8 * 1024 * 1024;
const TEXT_MEDIA: &str =
    "text/html,application/xhtml+xml,application/xml,text/plain,application/json,*/*;q=0.1";
const AGENT: &str = concat!(
    "DRJ/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/agentex-ai/drj)"
);

pub struct Page {
    pub url: Url,
    pub status: u16,
    pub content_type: String,
    pub text: Option<String>,
    pub pdf: Option<Vec<u8>>,
    pub truncated: bool,
    pub retrieved_at: String,
    pub retry_after: Option<u64>,
    pub redirects: Vec<String>,
    pub validators: Validators,
    pub conditional_request: bool,
}

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct Validators {
    etag: Option<String>,
    last_modified: Option<String>,
    #[serde(default)]
    storage_forbidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fresh_seconds: Option<u64>,
}

impl Validators {
    pub(crate) fn from_headers(headers: &header::HeaderMap) -> Self {
        let controls = || {
            headers
                .get_all(header::CACHE_CONTROL)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .flat_map(|value| value.split(','))
                .map(str::trim)
        };
        if headers.contains_key(header::CONTENT_RANGE)
            || controls().any(|value| value.eq_ignore_ascii_case("no-store"))
            || headers
                .get_all(header::VARY)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .flat_map(|value| value.split(','))
                .any(|value| value.trim() == "*")
        {
            return Self {
                storage_forbidden: true,
                ..Self::default()
            };
        }
        let etag = headers
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .filter(|value| {
                let quoted = value.strip_prefix("W/").unwrap_or(value);
                value.len() <= 512
                    && quoted
                        .strip_prefix('"')
                        .and_then(|value| value.strip_suffix('"'))
                        .is_some_and(|inner| {
                            inner.bytes().all(|byte| matches!(byte, 0x21 | 0x23..=0x7e))
                        })
            })
            .map(str::to_owned);
        let last_modified = headers
            .get(header::LAST_MODIFIED)
            .and_then(|value| value.to_str().ok())
            .filter(|value| httpdate::parse_http_date(value).is_ok())
            .map(str::to_owned);
        let max_age = controls()
            .filter_map(|value| {
                let (name, age) = value.split_once('=')?;
                name.trim()
                    .eq_ignore_ascii_case("max-age")
                    .then(|| age.trim().trim_matches('"').parse::<u64>().ok())
                    .flatten()
            })
            .min();
        let date = |key| {
            headers
                .get(key)
                .and_then(|value| httpdate::parse_http_date(value.to_str().ok()?).ok())
        };
        let fresh_seconds = if controls().any(|value| {
            value
                .split('=')
                .next()
                .is_some_and(|name| name.trim().eq_ignore_ascii_case("no-cache"))
        }) {
            Some(0)
        } else {
            let now = SystemTime::now();
            let age_header = headers.get(header::AGE);
            let age = age_header
                .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
                .unwrap_or(0);
            let date = date(header::DATE).unwrap_or(now);
            let lifetime = max_age.or_else(|| {
                headers.get(header::EXPIRES).map(|value| {
                    value
                        .to_str()
                        .ok()
                        .and_then(|value| httpdate::parse_http_date(value).ok())
                        .and_then(|expires| expires.duration_since(date).ok())
                        .map_or(0, |d| d.as_secs())
                })
            });
            lifetime.or_else(|| age_header.map(|_| 60)).map(|lifetime| {
                lifetime
                    .saturating_sub(age.max(now.duration_since(date).map_or(0, |d| d.as_secs())))
            })
        };
        Self {
            etag,
            last_modified,
            storage_forbidden: false,
            fresh_seconds,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.etag.is_none() && self.last_modified.is_none()
    }

    pub(crate) fn catalog_ttl(&self) -> Option<u64> {
        (!self.storage_forbidden).then_some(self.fresh_seconds.unwrap_or(60).min(300))
    }

    pub(crate) fn renewed(&self, previous: &Self) -> Option<Self> {
        if self.storage_forbidden
            || previous.is_empty()
            || self
                .etag
                .as_deref()
                .zip(previous.etag.as_deref())
                .is_some_and(|(new, old)| {
                    new.trim_start_matches("W/") != old.trim_start_matches("W/")
                })
            || previous.etag.is_none()
                && self
                    .last_modified
                    .as_deref()
                    .zip(previous.last_modified.as_deref())
                    .is_some_and(|(new, old)| new != old)
        {
            return None;
        }
        Some(Self {
            etag: self.etag.clone().or_else(|| previous.etag.clone()),
            last_modified: self
                .last_modified
                .clone()
                .or_else(|| previous.last_modified.clone()),
            storage_forbidden: false,
            fresh_seconds: self.fresh_seconds.or(previous.fresh_seconds),
        })
    }
}

impl Page {
    pub(crate) fn browser_placeholder(url: Url) -> Self {
        Self {
            url,
            status: 200,
            content_type: "text/html".into(),
            text: Some(String::new()),
            pdf: None,
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Validators::default(),
            conditional_request: false,
        }
    }

    pub fn output(&self) -> Value {
        let body = self
            .text
            .as_deref()
            .map(|text| crate::slice(text, 0, 16_000));
        json!({"status": if self.reason().is_none() {"ok"} else {"unavailable"},
            "url": self.url.as_str(), "http_status": self.status, "content_type": self.content_type,
            "retrieved_at":self.retrieved_at,"body":body,
            "truncated":self.truncated || body.zip(self.text.as_deref()).is_some_and(|(a,b)| a.len() < b.len()),
            "reason":self.reason(),"retry_after_seconds":self.retry_after,"redirects":self.redirects})
    }

    pub fn reason(&self) -> Option<&'static str> {
        match self.status {
            401 => Some("login_required"),
            402 => Some("paywall"),
            403 => Some("access_denied"),
            429 => Some("rate_limited"),
            451 => Some("unavailable_for_legal_reasons"),
            200..=299 if self.text.is_none() => Some("unsupported_content_type"),
            200..=299 => None,
            _ => Some("http_error"),
        }
    }
}

pub fn web_url(input: &str) -> Result<Url> {
    ensure!(input.len() <= 2048, "invalid_url: URL exceeds 2048 bytes");
    let mut url = Url::parse(input.trim()).context("invalid_url")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "invalid_url: use public HTTP(S) with a default port and no user information"
    );
    match url.host().expect("checked above") {
        Host::Ipv4(ip) => ensure!(public(ip.into()), "blocked_address"),
        Host::Ipv6(ip) => ensure!(public(ip.into()), "blocked_address"),
        Host::Domain(host) => {
            let host = host.trim_end_matches('.');
            ensure!(
                host.contains('.')
                    && ![
                        "localhost",
                        "local",
                        "internal",
                        "onion",
                        "test",
                        "invalid",
                        "example",
                        "alt"
                    ]
                    .iter()
                    .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}"))),
                "blocked_address"
            );
        }
    }
    url.set_fragment(None);
    Ok(url)
}

pub(crate) fn in_domain(url: &Url, domain: Option<&str>) -> bool {
    domain.is_none_or(|domain| {
        url.domain().is_some_and(|host| {
            let host = host.trim_end_matches('.');
            host == domain
                || host
                    .strip_suffix(domain)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
    })
}

pub(crate) fn source_domain(input: &str) -> Result<String> {
    let name = input.trim().trim_end_matches('.').to_ascii_lowercase();
    let valid_label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    ensure!(
        name.len() <= 253
            && name.split('.').all(valid_label)
            && web_url(&format!("https://{name}/")).is_ok_and(|url| url.domain() == Some(&name)),
        "invalid_arguments: use a public DNS name for the source domain"
    );
    Ok(name)
}

fn public(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => match ip.segments() {
            [0x2001, 0..=0x01ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0x0fff, ..] => false,
            [0x2000..=0x3fff, ..] => true,
            _ => false,
        },
    }
}

fn client(no_proxy: bool) -> reqwest::ClientBuilder {
    let mut builder = Client::builder()
        .user_agent(AGENT)
        .connect_timeout(Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never());
    if no_proxy {
        builder = builder.no_proxy();
    }
    builder
}

struct PinnedClient {
    origin: Origin,
    addresses: Vec<SocketAddr>,
    no_proxy: bool,
    client: Client,
}

static CLIENTS: Mutex<VecDeque<PinnedClient>> = Mutex::new(VecDeque::new());
static SHARED_PROXY_CLIENT: OnceLock<Client> = OnceLock::new();
static DNS_CACHE: OnceLock<Mutex<HashMap<(String, u16), (Instant, Vec<SocketAddr>)>>> =
    OnceLock::new();
const DNS_CACHE_TTL: Duration = Duration::from_secs(60);

fn dns_cache() -> &'static Mutex<HashMap<(String, u16), (Instant, Vec<SocketAddr>)>> {
    DNS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn warmup() {
    if SHARED_PROXY_CLIENT.get().is_none()
        && let Ok(built) = client(false)
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(8)
            .build()
    {
        let _ = SHARED_PROXY_CLIENT.set(built);
    }
}

fn pooled_client(url: &Url, addresses: &[SocketAddr], no_proxy: bool) -> Result<Client> {
    if !no_proxy {
        if let Some(existing) = SHARED_PROXY_CLIENT.get() {
            return Ok(existing.clone());
        }
        let built = client(false)
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(8)
            .build()?;
        return Ok(SHARED_PROXY_CLIENT.get_or_init(|| built).clone());
    }
    // ponytail: retain the most recent 64 origin/address pairs for direct pinned requests.
    let origin = url.origin();
    let matches = |entry: &PinnedClient| {
        entry.origin == origin && entry.addresses == addresses && entry.no_proxy == no_proxy
    };
    let mut pool = CLIENTS.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(index) = pool.iter().position(matches) {
        let entry = pool.remove(index).expect("index in the connection pool");
        let client = entry.client.clone();
        pool.push_back(entry);
        return Ok(client);
    }
    drop(pool);

    let mut builder = client(no_proxy)
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(4);
    if no_proxy && !addresses.is_empty() && let Some(host) = url.domain() {
        builder = builder.resolve_to_addrs(host, addresses);
    }
    let client = builder.build()?;
    let mut pool = CLIENTS.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(entry) = pool.iter().find(|entry| matches(entry)) {
        return Ok(entry.client.clone());
    }
    if pool.len() == 64 {
        pool.pop_front();
    }
    pool.push_back(PinnedClient {
        origin,
        addresses: addresses.to_vec(),
        no_proxy,
        client: client.clone(),
    });
    Ok(client)
}

async fn resolve_httpdns_record(
    resolver: &Url,
    auth_token: Option<&str>,
    host: &str,
    port: u16,
    record: &str,
) -> Vec<SocketAddr> {
    let mut response = None;
    for no_proxy in [false, true] {
        let Ok(doh) = pooled_client(resolver, &[], no_proxy) else {
            continue;
        };
        let mut req = doh
            .get(resolver.clone())
            .timeout(Duration::from_secs(2))
            .header(header::ACCEPT, "application/dns-json")
            .query(&[("name", host), ("type", record)]);
        if let Some(token) = auth_token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Ok(resp) = req.send().await {
            response = Some(resp);
            break;
        }
    }
    let Some(response) = response else {
        return Vec::new();
    };
    let Ok(mut response) = response.error_for_status() else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if bytes.len() + chunk.len() > 32 * 1024 {
            return Vec::new();
        }
        bytes.extend_from_slice(&chunk);
    }
    let Ok(records) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    records["Answer"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["data"].as_str()?.parse::<IpAddr>().ok())
        .filter(|ip| public(*ip))
        .map(|ip| SocketAddr::new(ip, port))
        .collect()
}

async fn resolve_httpdns_endpoint(
    endpoint: &str,
    auth_token: Option<&str>,
    host: &str,
    port: u16,
) -> Vec<SocketAddr> {
    let Ok(resolver) = Url::parse(endpoint) else {
        return Vec::new();
    };
    let (v4, v6) = tokio::join!(
        resolve_httpdns_record(&resolver, auth_token, host, port, "A"),
        resolve_httpdns_record(&resolver, auth_token, host, port, "AAAA"),
    );
    if !v4.is_empty() { v4 } else { v6 }
}

const DEFAULT_CF_HTTPDNS_URL: &str = "https://drj-httpdns.orca-zhang.workers.dev/dns-query";

async fn resolve_httpdns(host: &str, port: u16) -> Vec<SocketAddr> {
    let custom_url = std::env::var("DRJ_HTTPDNS_URL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let custom_token = std::env::var("DRJ_HTTPDNS_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let primary = match custom_url {
        Some(url) => (url, custom_token),
        None => (DEFAULT_CF_HTTPDNS_URL.to_owned(), custom_token),
    };
    let endpoints = [
        primary,
        ("https://dns.alidns.com/resolve".to_owned(), None),
        ("https://doh.pub/dns-query".to_owned(), None),
        ("https://1.1.1.1/dns-query".to_owned(), None),
    ];

    let mut tasks = tokio::task::JoinSet::new();
    for (idx, (endpoint, token)) in endpoints.into_iter().enumerate() {
        let host = host.to_owned();
        tasks.spawn(async move {
            if idx > 0 {
                tokio::time::sleep(Duration::from_millis(150 * idx as u64)).await;
            }
            resolve_httpdns_endpoint(&endpoint, token.as_deref(), &host, port).await
        });
    }
    while let Some(joined) = tasks.join_next().await {
        if let Ok(resolved) = joined
            && !resolved.is_empty()
        {
            tasks.abort_all();
            return resolved;
        }
    }
    Vec::new()
}

async fn resolve_public_addrs(url: &Url) -> Result<Vec<SocketAddr>> {
    let mut addresses = Vec::new();
    if let Some(Host::Domain(host)) = url.host() {
        let port = url.port_or_known_default().context("invalid_url")?;
        let cache_key = (host.to_ascii_lowercase(), port);
        if let Some((_resolved_at, cached)) = dns_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key)
            .filter(|(at, addrs)| at.elapsed() < DNS_CACHE_TTL && !addrs.is_empty())
            .cloned()
        {
            addresses = cached;
        } else {
            let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
                .await
                .map(|iter| iter.collect())
                .unwrap_or_default();
            addresses.extend(resolved.iter().copied().filter(|ip| public(ip.ip())));
            if addresses.is_empty()
                && (resolved.is_empty() || resolved.iter().all(|ip| synthetic_dns(ip.ip())))
            {
                // Multi-tier HTTPDNS fallback: custom CF Worker -> AliDNS -> DNSPod -> 1.1.1.1.
                addresses = resolve_httpdns(host, port).await;
            }
            ensure!(
                !addresses.is_empty(),
                "blocked_address: host has no public addresses"
            );
            let mut cache = dns_cache().lock().unwrap_or_else(|e| e.into_inner());
            if cache.len() >= 256 {
                cache.clear();
            }
            cache.insert(cache_key, (Instant::now(), addresses.clone()));
        }
    }
    Ok(addresses)
}

fn build_get_request(
    client: Client,
    url: Url,
    validators: Option<&Validators>,
    accept: &str,
) -> reqwest::RequestBuilder {
    let mut request = client.get(url).header(header::ACCEPT, accept);
    if let Some(validators) = validators {
        if let Some(etag) = &validators.etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        if let Some(last_modified) = &validators.last_modified {
            request = request.header(header::IF_MODIFIED_SINCE, last_modified);
        }
    }
    request
}

async fn send(url: Url, validators: Option<&Validators>, accept: &str) -> Result<Response> {
    health::request();
    let response = match build_get_request(
        pooled_client(&url, &[], false)?,
        url.clone(),
        validators,
        accept,
    )
    .send()
    .await
    {
        Ok(response) => response,
        Err(_) => {
            let addresses = resolve_public_addrs(&url).await?;
            build_get_request(
                pooled_client(&url, &addresses, true)?,
                url,
                validators,
                accept,
            )
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("network_error")?
        }
    };
    if validators.is_some() && response.status() == StatusCode::NOT_MODIFIED {
        health::revalidated();
    }
    Ok(response)
}

pub(crate) async fn inspect_search_link(url: Url) -> Result<(Option<Url>, String)> {
    ensure!(
        url.host_str() == Some("search.brave.com") && url.path().starts_with("/go/v1/"),
        "unexpected_search_link"
    );
    let mut response = send(url.clone(), None, TEXT_MEDIA).await?;
    if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        let location = response
            .headers()
            .get(header::LOCATION)
            .context("invalid_redirect")?
            .to_str()?;
        return Ok((link(&url, location), String::new()));
    }
    ensure!(response.status().is_success(), "search_link_unavailable");
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        health::body_bytes(chunk.len());
        ensure!(
            body.len() + chunk.len() <= 64 * 1024,
            "search_link_too_large"
        );
        body.extend_from_slice(&chunk);
    }
    Ok((None, String::from_utf8_lossy(&body).into_owned()))
}

fn synthetic_dns(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => matches!(ip.octets(), [198, 18 | 19, ..]),
        IpAddr::V6(ip) => matches!(ip.segments(), [0x2001, 2, 0, ..]),
    }
}

pub async fn fetch(url: Url, scope: Option<&Origin>) -> Result<Page> {
    tokio::time::timeout(
        FETCH_TIMEOUT,
        fetch_inner(
            url,
            scope.map(Scope::Origin),
            None,
            None,
            None,
            BodyMode::Text,
        ),
    )
    .await
    .context("timeout")?
}

pub(crate) async fn fetch_browser_like(url: &Url) -> Option<String> {
    let url = web_url(url.as_str()).ok()?;
    let client = pooled_client(&url, &[], false).ok()?;
    let build = |c: Client| {
        c.get(url.clone())
            .timeout(Duration::from_secs(10))
            .header(
                header::USER_AGENT,
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            )
            .header(header::ACCEPT, TEXT_MEDIA)
            .header(header::ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9,en;q=0.8")
    };
    health::request();
    let mut response = match build(client).send().await {
        Ok(resp) => resp,
        Err(_) => {
            let addresses = resolve_public_addrs(&url).await.ok()?;
            let direct = pooled_client(&url, &addresses, true).ok()?;
            build(direct).send().await.ok()?
        }
    };
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if bytes.len() + chunk.len() > MAX_BODY {
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    health::body_bytes(bytes.len());
    let text = String::from_utf8_lossy(&bytes).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

pub(crate) async fn fetch_catalog(url: Url, previous: Option<(&Url, &Validators)>) -> Result<Page> {
    let scope = url.origin();
    tokio::time::timeout(
        FETCH_TIMEOUT,
        fetch_inner(
            url,
            Some(Scope::Origin(&scope)),
            None,
            previous,
            None,
            BodyMode::Text,
        ),
    )
    .await
    .context("timeout")?
}

pub async fn fetch_conditional(url: Url, previous: Option<(&Url, &Validators)>) -> Result<Page> {
    tokio::time::timeout(
        FETCH_TIMEOUT,
        fetch_inner(url, None, None, previous, None, BodyMode::Readable),
    )
    .await
    .context("timeout")?
}

pub(crate) async fn fetch_research(url: Url, domain: Option<&str>) -> Result<Page> {
    tokio::time::timeout(
        FETCH_TIMEOUT,
        fetch_inner(
            url,
            domain.map(Scope::Domain),
            None,
            None,
            None,
            BodyMode::Readable,
        ),
    )
    .await
    .context("timeout")?
}

pub async fn download(url: Url) -> Result<(Page, Vec<u8>)> {
    let mut bytes = Vec::new();
    let page = tokio::time::timeout(
        Duration::from_secs(20),
        fetch_inner(url, None, None, None, None, BodyMode::Download(&mut bytes)),
    )
    .await
    .context("timeout")??;
    Ok((page, bytes))
}

pub async fn fetch_crawl(
    url: Url,
    scope: &Origin,
    robots: &str,
    previous: Option<(&Url, &Validators)>,
    remaining: &mut usize,
    interval: Duration,
) -> Result<Page> {
    tokio::time::timeout(
        Duration::from_secs(20),
        fetch_inner(
            url,
            Some(Scope::Origin(scope)),
            Some((robots, interval)),
            previous,
            Some(remaining),
            BodyMode::Readable,
        ),
    )
    .await
    .context("timeout")?
}

fn validators_for<'a>(
    url: &Url,
    previous: Option<(&Url, &'a Validators)>,
) -> Option<&'a Validators> {
    previous
        .filter(|(target, validators)| *target == url && !validators.is_empty())
        .map(|(_, validators)| validators)
}

enum Scope<'a> {
    Origin(&'a Origin),
    Domain(&'a str),
}

async fn fetch_inner(
    mut url: Url,
    scope: Option<Scope<'_>>,
    robots: Option<(&str, Duration)>,
    previous: Option<(&Url, &Validators)>,
    mut budget: Option<&mut usize>,
    mode: BodyMode<'_>,
) -> Result<Page> {
    let mut redirects: Vec<String> = Vec::new();
    let mut retried = false;
    loop {
        match scope {
            Some(Scope::Origin(origin)) => ensure!(url.origin() == *origin, "outside_crawl_scope"),
            Some(Scope::Domain(domain)) => ensure!(
                in_domain(&url, Some(domain)),
                "research_outside_source_domain"
            ),
            None => {}
        }
        if let Some((rules, interval)) = robots {
            ensure!(
                robotstxt::DefaultMatcher::default().one_agent_allowed_by_robots(
                    rules,
                    "DRJ",
                    url.as_str()
                ),
                "robots_disallowed"
            );
            tokio::time::sleep(interval).await;
        }
        let validators = validators_for(&url, previous);
        let downloading = matches!(mode, BodyMode::Download(_));
        let accept = if downloading { "*/*" } else { TEXT_MEDIA };
        let mut response = send(url.clone(), validators, accept).await?;
        let status = response.status();
        let headers = response.headers();
        ensure!(
            !downloading
                || status != StatusCode::OK
                || !headers.contains_key(header::CONTENT_RANGE),
            "incomplete_representation"
        );
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            let location = headers
                .get(header::LOCATION)
                .context("invalid_redirect")?
                .to_str()?;
            let next = web_url(url.join(location)?.as_str())?;
            ensure!(
                redirects.len() < 5
                    && next != url
                    && !redirects.iter().any(|seen| seen == next.as_str()),
                "redirect_limit"
            );
            redirects.push(url.as_str().to_owned());
            url = next;
            continue;
        }
        let retry_after = headers
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(retry_delay);
        if robots.is_none()
            && !retried
            && matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            )
            && let Some(delay @ 0..=2) = retry_after
        {
            retried = true;
            tokio::time::sleep(Duration::from_secs(delay.max(1))).await;
            continue;
        }
        let mut content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let media_type = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let pdf = matches!(mode, BodyMode::Readable)
            && (media_type == "application/pdf"
                || matches!(media_type.as_str(), "" | "application/octet-stream")
                    && url.path().to_ascii_lowercase().ends_with(".pdf"));
        if pdf {
            ensure!(
                status != StatusCode::PARTIAL_CONTENT
                    && (status != StatusCode::OK || !headers.contains_key(header::CONTENT_RANGE)),
                "incomplete_representation"
            );
            content_type = "application/pdf".into();
        }
        let gzip_xml = url.path().to_ascii_lowercase().ends_with(".xml.gz");
        let textual = media_type.is_empty()
            || media_type.starts_with("text/")
            || media_type.ends_with("+xml")
            || media_type.ends_with("+json")
            || matches!(media_type.as_str(), "application/xml" | "application/json");
        let saved_validators = Validators::from_headers(headers);
        let textual = !pdf && textual && status != StatusCode::NOT_MODIFIED;
        let mut bytes = Vec::new();
        let mut truncated = false;
        let selected = if downloading || pdf {
            status == StatusCode::OK
        } else {
            textual || gzip_xml && status.is_success()
        };
        if selected {
            let maximum = if downloading || pdf {
                MAX_DOWNLOAD
            } else {
                MAX_BODY
            };
            let limit = budget.as_deref().copied().unwrap_or(maximum).min(maximum);
            if (downloading || pdf)
                && response
                    .content_length()
                    .is_some_and(|size| size > limit as u64)
            {
                truncated = true;
            }
            if !truncated {
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(reqwest::Error::without_url)
                    .context("body_error")?
                {
                    health::body_bytes(chunk.len());
                    let remaining = limit - bytes.len();
                    let accepted = remaining.min(chunk.len());
                    bytes.extend_from_slice(&chunk[..accepted]);
                    if let Some(budget) = budget.as_deref_mut() {
                        *budget -= accepted;
                    }
                    if chunk.len() > remaining {
                        truncated = true;
                        break;
                    }
                }
            }
        }
        let mut pdf_body = None;
        let text = if let BodyMode::Download(output) = mode {
            *output = bytes;
            None
        } else if pdf {
            pdf_body = (selected && !truncated).then_some(bytes);
            None
        } else if gzip_xml && status.is_success() {
            content_type = "application/xml".into();
            let (decoded, oversized) = decode_gzip_xml(&bytes, truncated)?;
            truncated |= oversized;
            Some(decoded)
        } else {
            textual.then(|| decode(&bytes, &media_type, response.headers()))
        };
        return Ok(Page {
            url,
            status: status.as_u16(),
            content_type,
            retrieved_at: jiff::Timestamp::now().to_string(),
            text,
            pdf: pdf_body,
            truncated,
            retry_after,
            redirects,
            validators: saved_validators,
            conditional_request: validators.is_some(),
        });
    }
}

enum BodyMode<'a> {
    Text,
    Readable,
    Download(&'a mut Vec<u8>),
}

fn decode_gzip_xml(bytes: &[u8], input_truncated: bool) -> Result<(String, bool)> {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        // HTTP Content-Encoding may already have been decoded by the client.
        let text = decode(bytes, "application/xml", &header::HeaderMap::new());
        ensure!(text.trim_start().starts_with('<'), "invalid_gzip_xml");
        return Ok((text, input_truncated));
    }
    ensure!(!input_truncated, "compressed_document_over_limit");
    let mut output = Vec::new();
    flate2::read::MultiGzDecoder::new(bytes)
        .take((MAX_BODY + 1) as u64)
        .read_to_end(&mut output)
        .context("invalid_gzip_xml")?;
    let truncated = output.len() > MAX_BODY;
    output.truncate(MAX_BODY);
    Ok((
        decode(&output, "application/xml", &header::HeaderMap::new()),
        truncated,
    ))
}

fn retry_delay(header: &str) -> Option<u64> {
    header.trim().parse().ok().or_else(|| {
        let date = httpdate::parse_http_date(header).ok()?;
        let duration = date.duration_since(SystemTime::now()).unwrap_or_default();
        Some(
            duration
                .as_secs()
                .saturating_add(u64::from(duration.subsec_nanos() > 0)),
        )
    })
}

fn charset(content_type: &str) -> Option<&'static Encoding> {
    content_type.split(';').skip(1).find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| Encoding::for_label(value.trim().trim_matches(['"', '\'']).as_bytes()))
            .flatten()
    })
}

fn decode(bytes: &[u8], media_type: &str, headers: &header::HeaderMap) -> String {
    let bom = Encoding::for_bom(bytes).map(|(encoding, _)| encoding);
    let header_encoding = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| charset(value.to_str().ok()?));
    let encoding = bom
        .or(header_encoding)
        .or_else(|| {
            if !media_type.contains("html") && !media_type.is_empty() {
                return None;
            }
            let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]);
            let fragment = scraper::Html::parse_fragment(&head);
            let selector = scraper::Selector::parse("meta[charset],meta[http-equiv]").unwrap();
            fragment.select(&selector).find_map(|meta| {
                meta.attr("charset")
                    .and_then(|label| Encoding::for_label(label.as_bytes()))
                    .or_else(|| meta.attr("content").and_then(charset))
            })
        })
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode(bytes).0.into_owned()
}

pub fn link(base: &Url, href: &str) -> Option<Url> {
    let joined = base.join(href).ok()?;
    web_url(joined.as_str()).ok()
}

pub fn dedup_url(mut url: Url) -> Url {
    let original = url.query_pairs().into_owned().collect::<Vec<_>>();
    if original.iter().any(|(key, _)| tracking(key)) {
        url.set_query(None);
        let kept = original
            .iter()
            .filter(|(key, _)| !tracking(key))
            .collect::<Vec<_>>();
        if !kept.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(kept.into_iter().map(|(key, value)| (key, value)));
        }
    }
    url
}

fn tracking(key: &str) -> bool {
    key.starts_with("utm_") || matches!(key, "fbclid" | "gclid" | "msclkid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sitemap_gzip_checks_the_input_and_decoded_limits() -> Result<()> {
        use std::io::Write;
        let compress = |bytes: &[u8]| -> Result<Vec<u8>> {
            let mut encoder = flate2::write::GzEncoder::new(Vec::new(), Default::default());
            encoder.write_all(bytes)?;
            Ok(encoder.finish()?)
        };
        let xml = b"<?xml version='1.0'?><urlset/>";
        let small = compress(xml)?;
        assert_eq!(
            decode_gzip_xml(&small, false)?,
            (String::from_utf8(xml.to_vec())?, false)
        );
        assert!(decode_gzip_xml(&small, true).is_err());
        assert!(decode_gzip_xml(&small[..small.len() - 8], false).is_err());
        let (text, truncated) = decode_gzip_xml(&compress(&vec![b'x'; MAX_BODY + 1])?, false)?;
        assert_eq!(text.len(), MAX_BODY);
        assert!(truncated);
        Ok(())
    }

    #[tokio::test]
    async fn scoped_research_rejects_a_similar_hostname_before_sending() -> Result<()> {
        let domain = source_domain("Example.ORG.")?;
        assert!(in_domain(
            &web_url("https://docs.example.org/")?,
            Some(&domain)
        ));
        let error = fetch_research(web_url("https://example.org.other.org/")?, Some(&domain))
            .await
            .err()
            .expect("scope must be enforced before HTTP");
        assert_eq!(error.to_string(), "research_outside_source_domain");
        Ok(())
    }

    #[tokio::test]
    async fn pinned_clients_reuse_a_socket_for_the_same_origin_and_addresses() -> Result<()> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        // Inject loopback only at the pool boundary, after the production DNS checks.
        let url = Url::parse(&format!("http://docs.example.com:{}/", address.port()))?;
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await?;
            let mut socket = BufReader::new(socket);
            for path in ["/old", "/new"] {
                let mut line = String::new();
                socket.read_line(&mut line).await?;
                assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
                loop {
                    line.clear();
                    ensure!(socket.read_line(&mut line).await? != 0, "missing headers");
                    if line == "\r\n" {
                        break;
                    }
                }
                socket
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .await?;
            }
            Ok::<_, anyhow::Error>(())
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            for path in ["/old", "/new"] {
                let target = url.join(path)?;
                let response = pooled_client(&target, &[address], true)?
                    .get(target)
                    .send()
                    .await?;
                assert_eq!(response.text().await?, "ok");
            }
            server.await??;
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let different = SocketAddr::from(([127, 0, 0, 2], address.port()));
        pooled_client(&url, &[different], true)?;
        let pool = CLIENTS.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(
            pool.iter()
                .filter(|entry| entry.origin == url.origin())
                .count(),
            2
        );
        Ok(())
    }

    #[test]
    fn cache_validators_only_apply_to_the_exact_validated_resource() -> Result<()> {
        let target = web_url("https://docs.example.com/version?a=1")?;
        let other = web_url("https://docs.example.com/version?a=2")?;
        let external = web_url("https://other.example.com/version?a=1")?;
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::ETAG,
            header::HeaderValue::from_static("W/\"rev-1\""),
        );
        let validators = Validators::from_headers(&headers);
        assert!(validators_for(&target, Some((&target, &validators))).is_some());
        assert!(validators_for(&other, Some((&target, &validators))).is_none());
        assert!(validators_for(&external, Some((&target, &validators))).is_none());
        headers.insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("private, no-store"),
        );
        assert!(Validators::from_headers(&headers).is_empty());
        headers.remove(header::CACHE_CONTROL);
        headers.insert(header::ETAG, header::HeaderValue::from_static("*"));
        assert!(Validators::from_headers(&headers).is_empty());
        Ok(())
    }
}
