use crate::{
    host,
    net::{self, Page, link},
    pdf, slice, store,
};
use anyhow::{Context, Result, ensure};
use scraper::{ElementRef, Html, Selector};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    process::Stdio,
    time::Duration,
};
#[cfg(feature = "blitz")]
use std::{
    io::{Read, Write},
    sync::Arc,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

#[cfg(feature = "blitz")]
const RENDER_TRAILER: &str = "\nDRJ rendered bytes: ";
const MAX_RENDERED_HTML: usize = 1024 * 1024;

pub struct Reading {
    pub title: String,
    pub body: Option<String>,
    pub canonical_url: Option<Url>,
    pub published_at: Option<String>,
    pub method: &'static str,
    pub reason: Option<&'static str>,
    pub attempts: Vec<&'static str>,
    pub truncated: bool,
    pub host_trace: Option<Value>,
    pub pdf: Option<Value>,
}

pub async fn read(page: &Page) -> Result<Reading> {
    let mut result = Reading {
        title: String::new(),
        body: None,
        canonical_url: None,
        published_at: None,
        method: "http",
        reason: page.reason(),
        attempts: vec!["http"],
        truncated: page.truncated,
        host_trace: None,
        pdf: None,
    };
    if page.content_type == "application/pdf" && page.status == 200 {
        result.method = "http_pdf";
        result.attempts.push("pdf");
        if page.truncated {
            result.reason = Some("pdf_too_large");
        } else if let Some(bytes) = &page.pdf {
            match pdf::read(bytes).await {
                Ok(parsed) => {
                    result.title = parsed.title;
                    result.body = Some(parsed.body);
                    result.truncated = parsed.truncated;
                    result.reason = None;
                    result.pdf = Some(
                        json!({"file_sha256":store::hash(bytes),"page_count":parsed.page_count,
                        "pages":parsed.pages,"missing_pages":parsed.missing_pages}),
                    );
                }
                Err(failure) => result.reason = Some(failure.reason()),
            }
        }
        return Ok(result);
    }
    let raw = page.text.as_deref().unwrap_or_default();
    if result.reason.is_some() && page.status != 403 && page.status != 503 {
        return Ok(result);
    }
    if page.truncated {
        result.attempts.push("input_truncated");
    }
    if !is_html(page) {
        if result.reason.is_none() && !raw.trim().is_empty() {
            result.body = Some(raw.trim().to_owned());
        } else if result.reason.is_none() {
            result.reason = Some("empty");
        }
        return Ok(result);
    }
    let extracted = article(raw, &page.url)?;
    let mut body = extracted.body;
    result.title = extracted.title;
    result.canonical_url = extracted.canonical_url;
    result.published_at = extracted.published_at;
    if extracted.issue.is_some() || result.reason.is_some() {
        result.reason = extracted.issue.or(result.reason);
        return Ok(result);
    }
    result.method = "http_markdown";
    let short_body = body.chars().count() < 180;
    if raw.len() <= 512 * 1024
        && short_body
        && !page.truncated
        && !extracted.visibility_rules
        && let Some(html) = inline_quote_list(raw)
    {
        body = htmd::convert(&html)
            .context("markdown_conversion_failed")?
            .trim()
            .to_owned();
        result.method = "http_inline_data";
        result.attempts.push("inline_data");
    } else if raw.len() <= 512 * 1024 && (short_body || extracted.visibility_rules) {
        result.attempts.push("blitz");
        match render(raw).await {
            Ok(rendered) => {
                let revised = article(&rendered, &page.url)?.body;
                if !revised.is_empty() && revised != body {
                    body = revised;
                    result.method = "blitz_static";
                }
            }
            Err(_) => result.attempts.push("blitz_unavailable"),
        }
    }
    let shell_only = body.len() < 350
        && body.lines().map(str::trim).all(|line| {
            line.is_empty() || line.starts_with('#') || line.starts_with('[') && line.ends_with(')')
        });
    result.reason = if result.method != "http_inline_data"
        && (body.chars().count() < 64 || shell_only)
        && script_shell(raw)
    {
        Some("render_required")
    } else if body.is_empty() {
        Some("empty")
    } else {
        None
    };
    if result.reason.is_none() {
        if body.len() > 512 * 1024 {
            body.truncate(body.floor_char_boundary(512 * 1024));
            result.truncated = true;
        }
        result.body = Some(body);
    }
    Ok(result)
}

pub(crate) async fn read_with_host_target(
    page: &mut Page,
    browser_target_id: Option<&str>,
) -> Result<Reading> {
    let mut reading = read(page).await?;
    let has_session = browser_target_id.is_some_and(|id| !id.trim().is_empty());
    let routes: &[(&str, &str)] = if has_session && page.status == 200 && !page.truncated {
        // An explicit session target means the caller opted into authenticated browser state.
        &[("browser", "host_browser")]
    } else {
        let needs_escalation = matches!(
            reading.reason,
            Some(
                "render_required"
                    | "empty"
                    | "bot_blocked"
                    | "waf_blocked"
                    | "challenge"
                    | "access_denied"
            )
        ) || matches!(page.status, 403 | 503);
        if needs_escalation && !page.truncated && local_browsers_enabled() {
            if let Some(local_reading) = try_local_engine_ladder(page, &reading).await {
                return Ok(local_reading);
            }
        }
        match (reading.reason, page.truncated || page.status != 200) {
            (Some("render_required"), false) => {
                &[("browser", "host_browser"), ("reader", "host_reader")]
            }
            (Some("empty" | "pdf_no_text" | "pdf_extractor_unavailable"), false) => {
                &[("reader", "host_reader")]
            }
            (Some("bot_blocked" | "waf_blocked" | "challenge" | "access_denied"), _) => {
                &[("browser", "host_browser"), ("reader", "host_reader")]
            }
            _ => return Ok(reading),
        }
    };
    for &(kind, method) in routes {
        let mut args = json!({"url":page.url});
        if kind == "browser"
            && let Some(target_id) = browser_target_id.filter(|id| !id.trim().is_empty())
        {
            args["browser_target_id"] = json!(target_id);
        }
        let Some(mut response) = host::call(kind, args).await else {
            if has_session && kind == "browser" {
                reading.reason = Some("host_capability_missing");
                reading.body = None;
                return Ok(reading);
            }
            continue;
        };
        if let Some(previous) = reading.host_trace.take() {
            response.trace["previous"] = previous;
        }
        reading.host_trace = Some(response.trace);
        let Some(data) = response.result else {
            if reading
                .host_trace
                .as_ref()
                .is_some_and(|trace| trace["status"] == "challenge")
            {
                reading.reason = Some("challenge");
                reading.body = None;
            } else if has_session && kind == "browser" {
                let status = reading
                    .host_trace
                    .as_ref()
                    .and_then(|trace| trace["status"].as_str())
                    .unwrap_or("host_unavailable");
                reading.reason = Some(match status {
                    "host_permission_denied" => "access_denied",
                    "host_timeout" | "host_transport_timeout" => "timeout",
                    "host_invalid_response" => "host_invalid_response",
                    _ => "host_unavailable",
                });
                reading.body = None;
            }
            continue;
        };
        let target = net::web_url(data["url"].as_str().context("host_invalid_response")?)?;
        let body = data["text"].as_str().context("host_invalid_response")?;
        let truncated = data["truncated"]
            .as_bool()
            .context("host_invalid_response")?
            || data["status"] == "partial";
        if target != page.url {
            page.redirects.push(page.url.to_string());
        }
        page.url = target;
        page.content_type = "text/markdown".into();
        page.retrieved_at = jiff::Timestamp::now().to_string();
        page.truncated = truncated;
        reading.title = slice(data["title"].as_str().unwrap_or_default(), 0, 360).into();
        reading.canonical_url = None;
        reading.published_at = data["published_at"]
            .as_str()
            .and_then(normalize_publication);
        reading.method = method;
        reading.body = Some(body.to_owned());
        reading.reason = None;
        reading.truncated = truncated;
        reading.attempts.push(method);
        return Ok(reading);
    }
    Ok(reading)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalFetchEngine {
    SiteAdapter,
    WebR,
    Chromium,
    HttpBrowser,
}

impl LocalFetchEngine {
    const LADDER: [Self; 4] = [
        Self::SiteAdapter,
        Self::WebR,
        Self::Chromium,
        Self::HttpBrowser,
    ];

    fn method_name(self) -> &'static str {
        match self {
            Self::SiteAdapter => "local_site_adapter",
            Self::WebR => "local_webr",
            Self::Chromium => "local_chromium",
            Self::HttpBrowser => "local_http_browser",
        }
    }

    fn attempt_name(self) -> &'static str {
        match self {
            Self::SiteAdapter => "site_adapter",
            Self::WebR => "webr",
            Self::Chromium => "chromium",
            Self::HttpBrowser => "http_browser",
        }
    }

    fn env_var(self) -> Option<&'static str> {
        match self {
            Self::SiteAdapter | Self::HttpBrowser => None,
            Self::WebR => Some("DRJ_WEBR_BIN"),
            Self::Chromium => Some("DRJ_CHROMIUM_BIN"),
        }
    }
}

fn site_adapter_supported(url: &Url) -> bool {
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    const SITES: &[&str] = &[
        "zhihu.com",
        "xiaohongshu.com",
        "bilibili.com",
        "v2ex.com",
        "reddit.com",
        "news.ycombinator.com",
        "youtube.com",
        "youtu.be",
    ];
    SITES
        .iter()
        .any(|site| host == *site || host.ends_with(&format!(".{site}")))
}

fn extract_embedded_ssr_text(raw_html: &str) -> Option<(String, String)> {
    let doc = Html::parse_document(raw_html);
    for sel_str in [
        "script#js-initialData",
        "script#__NEXT_DATA__",
        "script#__NUXT_DATA__",
    ] {
        if let Ok(sel) = Selector::parse(sel_str)
            && let Some(node) = doc.select(&sel).next()
        {
            let json_str: String = node.text().collect();
            if let Ok(val) = serde_json::from_str::<Value>(json_str.trim())
                && let Some(extracted) = collect_json_prose(&val)
            {
                return Some(extracted);
            }
        }
    }
    for marker in ["window.__INITIAL_STATE__=", "window.__INITIAL_STATE__ ="] {
        if let Some(rest) = raw_html.split_once(marker).map(|(_, r)| r.trim_start())
            && let Some(end) = rest.find("</script>")
        {
            let candidate = rest[..end].trim().trim_end_matches(';');
            let sanitized = candidate.replace(":undefined", ":null");
            if let Ok(val) = serde_json::from_str::<Value>(&sanitized)
                && let Some(extracted) = collect_json_prose(&val)
            {
                return Some(extracted);
            }
        }
    }
    None
}

fn collect_json_prose(val: &Value) -> Option<(String, String)> {
    let mut title = String::new();
    let mut lines = Vec::new();
    let mut seen = HashSet::new();
    fn walk(v: &Value, title: &mut String, lines: &mut Vec<String>, seen: &mut HashSet<String>, depth: usize) {
        if depth > 14 || lines.len() >= 40 {
            return;
        }
        match v {
            Value::Object(map) => {
                if title.is_empty()
                    && let Some(t) = map.get("title").and_then(Value::as_str)
                {
                    let cleaned = t.trim();
                    if cleaned.chars().count() >= 4 && cleaned.chars().count() <= 200 {
                        *title = cleaned.to_owned();
                    }
                }
                for key in ["content", "excerpt", "desc", "description", "selftext", "text", "body"] {
                    if let Some(s) = map.get(key).and_then(Value::as_str) {
                        let text = if s.contains('<') {
                            let frag = Html::parse_fragment(s);
                            frag.root_element().text().collect::<Vec<_>>().join(" ")
                        } else {
                            s.to_owned()
                        };
                        let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
                        if compact.chars().count() >= 24 && seen.insert(compact.clone()) {
                            lines.push(compact);
                        }
                    }
                }
                for child in map.values() {
                    walk(child, title, lines, seen, depth + 1);
                }
            }
            Value::Array(arr) => {
                for child in arr.iter().take(40) {
                    walk(child, title, lines, seen, depth + 1);
                }
            }
            _ => {}
        }
    }
    walk(val, &mut title, &mut lines, &mut seen, 0);
    let body = lines.join("\n\n");
    (body.chars().count() >= 64).then_some((title, body))
}

fn parse_v2ex_topic_json(raw: &str) -> Option<String> {
    let json: Value = serde_json::from_str(raw).ok()?;
    let topic = json.as_array()?.first()?;
    let title = topic["title"].as_str().unwrap_or_default().trim();
    let content = topic["content"].as_str().unwrap_or_default().trim();
    if content.is_empty() {
        return None;
    }
    Some(format!("# {title}\n\n{content}"))
}

fn parse_bilibili_view_json(raw: &str) -> Option<(String, Option<u64>, Option<u64>)> {
    let json: Value = serde_json::from_str(raw).ok()?;
    let data = &json["data"];
    let title = data["title"].as_str().unwrap_or_default().trim();
    let desc = data["desc"].as_str().unwrap_or_default().trim();
    let owner = data["owner"]["name"].as_str().unwrap_or_default().trim();
    if title.is_empty() {
        return None;
    }
    let aid = data["aid"].as_u64();
    let cid = data["cid"].as_u64().or_else(|| {
        data["pages"]
            .as_array()
            .and_then(|p| p.first())
            .and_then(|p| p["cid"].as_u64())
    });
    Some((format!("# {title}\n\nUP: {owner}\n\n{desc}"), aid, cid))
}

fn parse_bilibili_player_subtitle_url(raw: &str) -> Option<String> {
    let json: Value = serde_json::from_str(raw).ok()?;
    let sub_url = json["data"]["subtitle"]["subtitles"]
        .as_array()?
        .first()?["subtitle_url"]
        .as_str()?
        .trim();
    if sub_url.is_empty() {
        return None;
    }
    Some(if sub_url.starts_with("//") {
        format!("https:{sub_url}")
    } else {
        sub_url.to_owned()
    })
}

fn parse_bilibili_bcc_subtitles(raw: &str) -> Option<String> {
    let json: Value = serde_json::from_str(raw).ok()?;
    let lines: Vec<String> = json["body"]
        .as_array()?
        .iter()
        .filter_map(|item| {
            let from = item["from"].as_f64().unwrap_or(0.0);
            let content = item["content"].as_str()?.trim();
            (!content.is_empty())
                .then(|| format!("[{}] {content}", crate::media::format_timestamp(from)))
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn extract_youtube_caption_url(raw_html: &str) -> Option<(String, String)> {
    let marker = "ytInitialPlayerResponse = ";
    let rest = raw_html.split_once(marker)?.1;
    let end = rest.find(";</script>").or_else(|| rest.find(";\n"))?;
    let json: Value = serde_json::from_str(rest[..end].trim()).ok()?;
    let title = json["videoDetails"]["title"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let track_url = json["captions"]["playerCaptionsTracklistRenderer"]["captionTracks"]
        .as_array()?
        .first()?["baseUrl"]
        .as_str()?
        .trim()
        .to_owned();
    (!track_url.is_empty()).then_some((title, track_url))
}

fn parse_youtube_timedtext_xml(raw_xml: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(raw_xml).ok()?;
    let lines: Vec<String> = doc
        .descendants()
        .filter(|n| n.has_tag_name("text"))
        .filter_map(|n| {
            let start = n
                .attribute("start")
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let raw_text = n.text().unwrap_or_default();
            let decoded = Html::parse_fragment(raw_text)
                .root_element()
                .text()
                .collect::<Vec<_>>()
                .join(" ");
            let compact = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
            (!compact.is_empty())
                .then(|| format!("[{}] {compact}", crate::media::format_timestamp(start)))
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn parse_bilibili_comments_json(raw: &str) -> Vec<String> {
    let Ok(json) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    json["data"]["replies"]
        .as_array()
        .into_iter()
        .flatten()
        .take(8)
        .filter_map(|reply| {
            let user = reply["member"]["uname"].as_str().unwrap_or("匿名");
            let msg = reply["content"]["message"].as_str()?.trim();
            (!msg.is_empty()).then(|| format!("- **{user}**: {msg}"))
        })
        .collect()
}

fn parse_zhihu_article_json(raw: &str) -> Option<String> {
    let json: Value = serde_json::from_str(raw).ok()?;
    let title = json["title"].as_str().unwrap_or_default().trim();
    let content_html = json["content"].as_str()?.trim();
    if content_html.is_empty() {
        return None;
    }
    let md = htmd::convert(content_html).ok()?;
    let md = md.trim();
    if md.chars().count() < 24 {
        return None;
    }
    Some(if title.is_empty() {
        md.to_owned()
    } else {
        format!("# {title}\n\n{md}")
    })
}

fn parse_hn_item_json(raw: &str) -> Option<String> {
    let json: Value = serde_json::from_str(raw).ok()?;
    let title = json["title"].as_str().unwrap_or_default().trim();
    let text = json["text"].as_str().unwrap_or_default().trim();
    let url = json["url"].as_str().unwrap_or_default().trim();
    let mut parts = Vec::new();
    if !title.is_empty() {
        parts.push(format!("# {title}"));
    }
    if !url.is_empty() {
        parts.push(format!("URL: {url}"));
    }
    if !text.is_empty()
        && let Ok(md) = htmd::convert(text)
    {
        let md = md.trim();
        if !md.is_empty() {
            parts.push(md.to_owned());
        }
    }
    if let Some(children) = json["children"].as_array() {
        let mut comments = Vec::new();
        for child in children.iter().take(8) {
            let author = child["author"].as_str().unwrap_or("anon");
            if let Some(raw_comment) = child["text"].as_str()
                && let Ok(md) = htmd::convert(raw_comment)
            {
                let md = md.split_whitespace().collect::<Vec<_>>().join(" ");
                if !md.is_empty() {
                    comments.push(format!("- **{author}**: {md}"));
                }
            }
        }
        if !comments.is_empty() {
            parts.push(format!("## Comments\n\n{}", comments.join("\n")));
        }
    }
    let out = parts.join("\n\n");
    (out.chars().count() >= 32).then_some(out)
}

fn parse_reddit_post_json(raw: &str) -> Option<String> {
    let json: Value = serde_json::from_str(raw).ok()?;
    let (title, body) = collect_json_prose(&json)?;
    Some(if title.is_empty() {
        body
    } else {
        format!("# {title}\n\n{body}")
    })
}

async fn run_site_adapter(page: &Page) -> Option<String> {
    if let Some(raw_html) = page.text.as_deref()
        && let Some((title, body)) = extract_embedded_ssr_text(raw_html)
    {
        return Some(if title.is_empty() {
            body
        } else {
            format!("# {title}\n\n{body}")
        });
    }
    let host = page.url.host_str()?.to_ascii_lowercase();
    if host == "v2ex.com" || host.ends_with(".v2ex.com") {
        let id = page.url.path().trim_start_matches("/t/").split('/').next()?;
        if id.bytes().all(|b| b.is_ascii_digit()) && !id.is_empty() {
            let api =
                Url::parse(&format!("https://www.v2ex.com/api/topics/show.json?id={id}")).ok()?;
            let raw = net::fetch_browser_like(&api).await?;
            return parse_v2ex_topic_json(&raw);
        }
    } else if host == "bilibili.com" || host.ends_with(".bilibili.com") {
        let bvid = page
            .url
            .path()
            .split('/')
            .find(|seg| seg.starts_with("BV") && seg.len() >= 10)?;
        let api = Url::parse(&format!(
            "https://api.bilibili.com/x/web-interface/view?bvid={bvid}"
        ))
        .ok()?;
        let raw = net::fetch_browser_like(&api).await?;
        let (mut md, aid, cid) = parse_bilibili_view_json(&raw)?;
        if let Some(cid) = cid
            && let Ok(player_url) = Url::parse(&format!(
                "https://api.bilibili.com/x/player/v2?bvid={bvid}&cid={cid}"
            ))
            && let Some(player_raw) = net::fetch_browser_like(&player_url).await
            && let Some(sub_url_str) = parse_bilibili_player_subtitle_url(&player_raw)
            && let Ok(sub_url) = Url::parse(&sub_url_str)
            && let Some(sub_raw) = net::fetch_browser_like(&sub_url).await
            && let Some(subtitles) = parse_bilibili_bcc_subtitles(&sub_raw)
        {
            md.push_str("\n\n## 视频字幕\n\n");
            md.push_str(&subtitles);
        }
        if let Some(oid) = aid
            && let Ok(reply_url) = Url::parse(&format!(
                "https://api.bilibili.com/x/v2/reply/main?type=1&oid={oid}&mode=3"
            ))
            && let Some(reply_raw) = net::fetch_browser_like(&reply_url).await
        {
            let comments = parse_bilibili_comments_json(&reply_raw);
            if !comments.is_empty() {
                md.push_str("\n\n## 热门评论\n\n");
                md.push_str(&comments.join("\n"));
            }
        }
        return Some(md);
    } else if host == "youtube.com" || host.ends_with(".youtube.com") || host == "youtu.be" {
        let html = match page.text.as_deref() {
            Some(text) => text.to_owned(),
            None => net::fetch_browser_like(&page.url).await?,
        };
        let (title, caption_url) = extract_youtube_caption_url(&html)?;
        let cap_url = Url::parse(&caption_url).ok()?;
        let xml = net::fetch_browser_like(&cap_url).await?;
        let subtitles = parse_youtube_timedtext_xml(&xml)?;
        return Some(if title.is_empty() {
            subtitles
        } else {
            format!("# {title}\n\n## Subtitles\n\n{subtitles}")
        });
    } else if host == "zhuanlan.zhihu.com"
        && let Some(id) = page.url.path().strip_prefix("/p/").and_then(|p| p.split('/').next())
        && id.bytes().all(|b| b.is_ascii_digit())
        && !id.is_empty()
    {
        let api = Url::parse(&format!("https://zhuanlan.zhihu.com/api/articles/{id}")).ok()?;
        let raw = net::fetch_browser_like(&api).await?;
        return parse_zhihu_article_json(&raw);
    } else if host == "news.ycombinator.com"
        && let Some((_, id)) = page.url.query_pairs().find(|(k, _)| k == "id")
        && id.bytes().all(|b| b.is_ascii_digit())
        && !id.is_empty()
    {
        let api = Url::parse(&format!("https://hn.algolia.com/api/v1/items/{id}")).ok()?;
        let raw = net::fetch_browser_like(&api).await?;
        return parse_hn_item_json(&raw);
    } else if host == "reddit.com" || host.ends_with(".reddit.com") {
        let mut api = page.url.clone();
        if !api.path().ends_with(".json") {
            let trimmed = api.path().trim_end_matches('/');
            api.set_path(&format!("{trimmed}.json"));
        }
        let raw = net::fetch_browser_like(&api).await?;
        return parse_reddit_post_json(&raw);
    }
    None
}

fn local_browsers_enabled() -> bool {
    if cfg!(test) {
        return std::env::var("DRJ_LOCAL_BROWSERS").is_ok_and(|v| v == "1");
    }
    !std::env::var("DRJ_LOCAL_BROWSERS").is_ok_and(|v| v == "0")
}

fn find_in_path(names: &[&str]) -> Option<std::path::PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_engine_bin(engine: LocalFetchEngine) -> Option<std::path::PathBuf> {
    if let Some(env_var) = engine.env_var()
        && let Ok(custom) = std::env::var(env_var)
    {
        let path = std::path::PathBuf::from(custom.trim());
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(home) = dirs::home_dir() {
        let bin_dir = home.join(".drj").join("bin");
        let candidates: &[&str] = match engine {
            LocalFetchEngine::WebR => &[
                "webrd.exe",
                "webrd",
                "webr/webrd.exe",
                "webr/webrd",
                "webr/bin/webrd.exe",
                "webr/bin/webrd",
            ],
            LocalFetchEngine::Chromium => &[
                "chromium.exe",
                "chrome.exe",
                "chromium",
                "chrome",
                "chromium/chrome.exe",
                "chromium/chrome",
                "chrome-win64/chrome.exe",
                "chrome-linux64/chrome",
                "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
                "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
            ],
            LocalFetchEngine::SiteAdapter | LocalFetchEngine::HttpBrowser => &[],
        };
        for rel in candidates {
            let candidate = bin_dir.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    match engine {
        LocalFetchEngine::WebR => find_in_path(&["webrd.exe", "webrd"]),
        LocalFetchEngine::SiteAdapter | LocalFetchEngine::HttpBrowser => None,
        LocalFetchEngine::Chromium => {
            if let Some(found) = find_in_path(&[
                "chrome.exe",
                "chromium.exe",
                "msedge.exe",
                "google-chrome",
                "chromium",
                "chromium-browser",
                "microsoft-edge",
            ]) {
                return Some(found);
            }
            let candidates: &[&str] = if cfg!(windows) {
                &[
                    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
                    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
                    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                ]
            } else if cfg!(target_os = "macos") {
                &[
                    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                    "/Applications/Chromium.app/Contents/MacOS/Chromium",
                    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                ]
            } else {
                &[
                    "/usr/bin/google-chrome",
                    "/usr/bin/chromium",
                    "/usr/bin/chromium-browser",
                ]
            };
            candidates
                .iter()
                .map(std::path::PathBuf::from)
                .find(|p| p.is_file())
        }
    }
}

struct WebRDaemon {
    child: tokio::process::Child,
    base_url: String,
    token: String,
    client: reqwest::Client,
}

static WEBR_DAEMON: std::sync::OnceLock<tokio::sync::Mutex<Option<WebRDaemon>>> =
    std::sync::OnceLock::new();

async fn start_webr_daemon(bin: &std::path::Path) -> Option<WebRDaemon> {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .ok()?
        .local_addr()
        .ok()?
        .port();
    let token = format!(
        "drj-{}-{}",
        std::process::id(),
        jiff::Timestamp::now().as_nanosecond()
    );
    let listen = format!("127.0.0.1:{port}");
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(["--listen", &listen, "--token", &token])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let child = cmd.spawn().ok()?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .ok()?;
    let base_url = format!("http://{listen}");
    for _ in 0..100 {
        if let Ok(resp) = client
            .get(format!("{base_url}/v1/health"))
            .timeout(Duration::from_millis(250))
            .send()
            .await
            && resp.status().is_success()
        {
            return Some(WebRDaemon {
                child,
                base_url,
                token,
                client,
            });
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    None
}

fn webr_nodes_to_markdown(snap: &Value) -> Option<String> {
    let nodes = snap["nodes"].as_array()?;
    let mut lines = Vec::new();
    for node in nodes {
        let role = node["role"].as_str().unwrap_or("");
        match role {
            "heading" => {
                let name = node["name"].as_str().unwrap_or("").trim();
                if !name.is_empty() {
                    let level = node["level"].as_u64().unwrap_or(1).clamp(1, 6) as usize;
                    lines.push(format!("{} {name}", "#".repeat(level)));
                }
            }
            "text" => {
                let text = node["text"].as_str().unwrap_or("").trim();
                if !text.is_empty() {
                    lines.push(text.to_owned());
                }
            }
            "link" => {
                if node["children"].as_array().is_none_or(Vec::is_empty) {
                    let name = node["name"].as_str().unwrap_or("").trim();
                    if !name.is_empty() {
                        lines.push(name.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    let joined = lines.join("\n\n");
    let trimmed = joined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

async fn run_webr_engine(bin: &std::path::Path, url: &Url) -> Option<String> {
    let mutex = WEBR_DAEMON.get_or_init(|| tokio::sync::Mutex::new(None));
    let (base_url, token, client) = {
        let mut guard = mutex.lock().await;
        let alive = match guard.as_mut() {
            Some(d) => matches!(d.child.try_wait(), Ok(None)),
            None => false,
        };
        if !alive {
            *guard = start_webr_daemon(bin).await;
        }
        let d = guard.as_ref()?;
        (d.base_url.clone(), d.token.clone(), d.client.clone())
    };
    let auth = format!("Bearer {token}");
    let sess: Value = client
        .post(format!("{base_url}/v1/sessions"))
        .header(reqwest::header::AUTHORIZATION, &auth)
        .json(&serde_json::json!({}))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let sid = sess["session_id"].as_str()?.to_owned();
    let res = async {
        let page: Value = client
            .post(format!("{base_url}/v1/sessions/{sid}/pages"))
            .header(reqwest::header::AUTHORIZATION, &auth)
            .json(&serde_json::json!({}))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        let pid = page["page_id"].as_str()?;
        let nav = client
            .post(format!("{base_url}/v1/pages/{pid}/navigate"))
            .header(reqwest::header::AUTHORIZATION, &auth)
            .json(&serde_json::json!({
                "url": url.as_str(),
                "timeout_ms": 5000,
                "return_snapshot": false
            }))
            .send()
            .await
            .ok()?;
        if !nav.status().is_success() {
            return None;
        }
        let snap: Value = client
            .post(format!("{base_url}/v1/pages/{pid}/snapshot"))
            .header(reqwest::header::AUTHORIZATION, &auth)
            .json(&serde_json::json!({"mode": "reader", "since_epoch": 0}))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        let reader = &snap["reader"];
        let body = reader["body_markdown"].as_str().unwrap_or("").trim();
        let title = reader["title"].as_str().unwrap_or("").trim();
        if body.is_empty() {
            let full: Value = client
                .post(format!("{base_url}/v1/pages/{pid}/snapshot"))
                .header(reqwest::header::AUTHORIZATION, &auth)
                .json(&serde_json::json!({"mode": "full", "since_epoch": 0}))
                .send()
                .await
                .ok()?
                .json()
                .await
                .ok()?;
            return webr_nodes_to_markdown(&full);
        }
        if title.is_empty() || body.starts_with('#') {
            Some(body.to_owned())
        } else {
            Some(format!("# {title}\n\n{body}"))
        }
    }
    .await;
    let _ = client
        .delete(format!("{base_url}/v1/sessions/{sid}"))
        .header(reqwest::header::AUTHORIZATION, &auth)
        .send()
        .await;
    res
}

async fn run_local_engine(
    engine: LocalFetchEngine,
    bin: &std::path::Path,
    url: &Url,
) -> Option<String> {
    if engine == LocalFetchEngine::WebR {
        return run_webr_engine(bin, url).await;
    }
    let mut cmd = tokio::process::Command::new(bin);
    match engine {
        LocalFetchEngine::Chromium => {
            cmd.args([
                "--headless=new",
                "--disable-gpu",
                "--no-sandbox",
                "--disable-dev-shm-usage",
                "--dump-dom",
                url.as_str(),
            ]);
        }
        LocalFetchEngine::SiteAdapter | LocalFetchEngine::WebR | LocalFetchEngine::HttpBrowser => {
            return None;
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let timeout = match engine {
        LocalFetchEngine::Chromium => Duration::from_secs(12),
        _ => Duration::from_secs(10),
    };
    let read_all = tokio::time::timeout(timeout, async {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = stdout.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            let remaining = MAX_RENDERED_HTML.saturating_sub(buf.len());
            if remaining == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n.min(remaining)]);
        }
        let status = child.wait().await.ok()?;
        status.success().then_some(buf)
    })
    .await
    .ok()??;
    let text = String::from_utf8_lossy(&read_all).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

async fn try_local_engine_ladder(page: &mut Page, base: &Reading) -> Option<Reading> {
    let has_webr = find_engine_bin(LocalFetchEngine::WebR).is_some();
    let has_chromium = find_engine_bin(LocalFetchEngine::Chromium).is_some();
    crate::browser_install::ensure_in_background(has_webr, has_chromium);

    let mut attempts = base.attempts.clone();
    for engine in LocalFetchEngine::LADDER {
        if engine == LocalFetchEngine::SiteAdapter && !site_adapter_supported(&page.url) {
            continue;
        }
        let raw = if engine == LocalFetchEngine::SiteAdapter {
            attempts.push(engine.attempt_name());
            let Some(raw) = run_site_adapter(page).await else {
                continue;
            };
            raw
        } else if engine == LocalFetchEngine::HttpBrowser {
            attempts.push(engine.attempt_name());
            let Some(raw) = net::fetch_browser_like(&page.url).await else {
                continue;
            };
            raw
        } else {
            let Some(bin) = find_engine_bin(engine) else {
                continue;
            };
            attempts.push(engine.attempt_name());
            let Some(raw) = run_local_engine(engine, &bin, &page.url).await else {
                continue;
            };
            raw
        };
        if let Some(reading) = extract_local_engine_output(engine, page, &raw, &attempts) {
            return Some(reading);
        }
    }
    None
}

fn extract_local_engine_output(
    engine: LocalFetchEngine,
    page: &mut Page,
    raw: &str,
    attempts: &[&'static str],
) -> Option<Reading> {
    if matches!(engine, LocalFetchEngine::SiteAdapter | LocalFetchEngine::WebR)
        && !raw.trim_start().starts_with('<')
    {
        let trimmed = raw.trim();
        if trimmed.chars().count() < 64 {
            return None;
        }
        let mut body = trimmed.to_owned();
        let mut truncated = false;
        if body.len() > 512 * 1024 {
            body.truncate(body.floor_char_boundary(512 * 1024));
            truncated = true;
        }
        page.content_type = "text/markdown".into();
        page.retrieved_at = jiff::Timestamp::now().to_string();
        page.truncated = truncated;
        return Some(Reading {
            title: String::new(),
            body: Some(body),
            canonical_url: None,
            published_at: None,
            method: engine.method_name(),
            reason: None,
            attempts: attempts.to_vec(),
            truncated,
            host_trace: None,
            pdf: None,
        });
    }
    let extracted = article(raw, &page.url).ok()?;
    if extracted.issue.is_some() || extracted.body.chars().count() < 64 {
        return None;
    }
    let mut body = extracted.body;
    let mut truncated = false;
    if body.len() > 512 * 1024 {
        body.truncate(body.floor_char_boundary(512 * 1024));
        truncated = true;
    }
    page.content_type = "text/markdown".into();
    page.retrieved_at = jiff::Timestamp::now().to_string();
    page.truncated = truncated;
    Some(Reading {
        title: if extracted.title.is_empty() {
            String::new()
        } else {
            extracted.title
        },
        body: Some(body),
        canonical_url: extracted.canonical_url,
        published_at: extracted.published_at,
        method: engine.method_name(),
        reason: None,
        attempts: attempts.to_vec(),
        truncated,
        host_trace: None,
        pdf: None,
    })
}

fn hides_content(css: &str) -> bool {
    let lower = css.to_ascii_lowercase();
    lower.contains("display:none")
        || lower.contains("display: none")
        || lower.contains("visibility:hidden")
        || lower.contains("visibility: hidden")
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out.replace("<![CDATA[", "").replace("]]>", "")
}

fn css_decl_hides(decls: &str) -> Option<bool> {
    let mut result = None;
    for decl in decls.split(';') {
        let Some((prop, val)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop.trim();
        let val = val.trim();
        if prop.eq_ignore_ascii_case("display") {
            let v = val.split("!important").next().unwrap_or(val).trim();
            if v.eq_ignore_ascii_case("none") {
                result = Some(true);
            } else if !v.is_empty() {
                result = Some(false);
            }
        } else if prop.eq_ignore_ascii_case("visibility") {
            let v = val.split("!important").next().unwrap_or(val).trim();
            if v.eq_ignore_ascii_case("hidden") || v.eq_ignore_ascii_case("collapse") {
                result = Some(true);
            } else if v.eq_ignore_ascii_case("visible") {
                result = Some(false);
            }
        }
    }
    result
}

fn is_safe_hidden_selector(sel: &str) -> bool {
    let s = sel.trim();
    if s.is_empty() || s.len() > 160 {
        return false;
    }
    if !(s.contains('.') || s.contains('#') || s.contains('[')) {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    !lower.contains(":hover")
        && !lower.contains(":focus")
        && !lower.contains(":active")
        && !lower.contains(":checked")
        && !lower.contains(":target")
        && !lower.contains("::")
}

fn embedded_hidden_selectors(css_blocks: &[String]) -> Vec<Selector> {
    let mut state: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    for raw in css_blocks {
        let cleaned = strip_css_comments(raw);
        let bytes = cleaned.as_bytes();
        let mut i = 0usize;
        let mut depth = 0usize;
        let mut at_rule_depth: Option<usize> = None;
        let mut seg_start = 0usize;
        let mut current_sel = String::new();
        while i < bytes.len() {
            match bytes[i] {
                b'{' => {
                    let header = cleaned[seg_start..i].trim();
                    if depth == 0 {
                        if header.starts_with('@') {
                            at_rule_depth = Some(1);
                        } else {
                            current_sel = header.to_string();
                        }
                    }
                    depth += 1;
                    seg_start = i + 1;
                }
                b'}' => {
                    if depth > 0 {
                        if at_rule_depth == Some(depth) {
                            at_rule_depth = None;
                        } else if depth == 1 && at_rule_depth.is_none() {
                            let decls = &cleaned[seg_start..i];
                            if let Some(hides) = css_decl_hides(decls) {
                                for sel in current_sel.split(',') {
                                    let s = sel.trim();
                                    if is_safe_hidden_selector(s) {
                                        state.insert(s.to_string(), hides);
                                    }
                                }
                            }
                            current_sel.clear();
                        }
                        depth -= 1;
                    }
                    seg_start = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
    }
    state
        .into_iter()
        .filter_map(|(sel, hides)| if hides { Selector::parse(&sel).ok() } else { None })
        .collect()
}

fn inline_display_none(css: &str) -> bool {
    let css = css.trim_ascii();
    css.strip_suffix(';')
        .unwrap_or(css)
        .split_once(':')
        .is_some_and(|(name, value)| {
            name.trim_ascii().eq_ignore_ascii_case("display")
                && value.trim_ascii().eq_ignore_ascii_case("none")
        })
}

fn script_shell(raw: &str) -> bool {
    let doc = Html::parse_document(raw);
    let shell = Selector::parse("script[src], script[type=module], #app, #root, #__next").unwrap();
    doc.select(&shell).next().is_some()
}

fn inline_quote_list(raw: &str) -> Option<String> {
    // ponytail: recognize a literal quote list with a matching output template.
    // Other script layouts still use the host browser when rendering is required.
    const WRITE_QUOTE: &str = concat!(
        "document.write(\"<div class='quote'><span class='text'>\" + d['text']",
        " + \"</span><span>by <small class='author'>\" + d['author']['name']"
    );
    if !raw.contains(WRITE_QUOTE) {
        return None;
    }
    let doc = Html::parse_document(raw);
    let scripts = Selector::parse("body script:not([src])").unwrap();
    doc.select(&scripts)
        .filter(|script| {
            matches!(script.attr("type"), None | Some("" | "text/javascript"))
                && !script
                    .ancestors()
                    .filter_map(ElementRef::wrap)
                    .any(|parent| {
                        matches!(parent.value().name(), "template" | "noscript")
                            || parent.attr("hidden").is_some()
                            || parent.attr("aria-hidden") == Some("true")
                            || parent.attr("style").is_some_and(hides_content)
                    })
        })
        .find_map(|script| {
            let (binding, source) = script.text().next()?.split_once('=')?;
            if binding.split_ascii_whitespace().ne(["var", "data"]) {
                return None;
            }
            let mut json = serde_json::Deserializer::from_str(source).into_iter::<Vec<Value>>();
            let entries = json.next()?.ok()?;
            let template = source[json.byte_offset()..]
                .trim_start()
                .strip_prefix(';')?;
            if !template.trim_start().starts_with("for (var i in data) {")
                || !template.contains("var d = data[i];")
                || !template.contains(WRITE_QUOTE)
            {
                return None;
            }
            let mut html = String::new();
            for entry in entries {
                let quote = entry["text"].as_str()?.trim();
                let author = entry["author"]["name"].as_str()?.trim();
                if quote.is_empty()
                    || author.is_empty()
                    || quote.contains('<')
                    || author.contains('<')
                {
                    return None;
                }
                html.push_str(&format!(
                    "<blockquote><p>{quote}</p><p>by {author}</p></blockquote>"
                ));
            }
            (!html.is_empty()).then_some(html)
        })
}

pub(super) fn is_html(page: &Page) -> bool {
    let raw = page.text.as_deref().unwrap_or_default().trim_start();
    page.content_type.to_ascii_lowercase().contains("html")
        || (page.content_type.is_empty() && raw.starts_with('<'))
}

pub(super) fn page_identity(doc: &Html, url: &Url) -> (String, Option<Url>) {
    let title_selector = Selector::parse("title, main h1, article h1, h1").unwrap();
    let title = doc
        .select(&title_selector)
        .next()
        .map(|tag| tag.text().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let title = slice(&title, 0, 512).trim().to_owned();
    let canonical_selector = Selector::parse("link[rel=canonical][href]").unwrap();
    let canonical = doc
        .select(&canonical_selector)
        .next()
        .and_then(|tag| link(url, tag.attr("href")?))
        .filter(|candidate| candidate.origin() == url.origin());
    (title, canonical)
}

pub(super) fn published_at(doc: &Html) -> Option<String> {
    let selector = Selector::parse(
        "meta[property='article:published_time'][content],meta[itemprop=datePublished][content],time[itemprop=datePublished][datetime]",
    ).unwrap();
    doc.select(&selector)
        .filter_map(|node| node.attr("content").or_else(|| node.attr("datetime")))
        .find_map(normalize_publication)
}

fn normalize_publication(text: &str) -> Option<String> {
    let text = text.trim();
    if text.len() > 48 {
        return None;
    }
    if text.len() == 10 && text.as_bytes()[4] == b'-' && text.as_bytes()[7] == b'-' {
        text.parse::<jiff::civil::Date>()
            .ok()
            .map(|value| value.to_string())
    } else {
        text.parse::<jiff::Timestamp>()
            .ok()
            .map(|value| value.to_string())
    }
}

struct Article {
    title: String,
    canonical_url: Option<Url>,
    published_at: Option<String>,
    body: String,
    issue: Option<&'static str>,
    visibility_rules: bool,
}

fn article(raw: &str, url: &Url) -> Result<Article> {
    let mut doc = Html::parse_document(raw);
    let (title, canonical_url) = page_identity(&doc, url);
    let issue = access_issue(&doc, &title);
    let mut article = Article {
        title,
        canonical_url,
        published_at: published_at(&doc),
        body: String::new(),
        issue,
        visibility_rules: false,
    };
    if issue.is_some() && issue != Some("paywall") {
        return Ok(article);
    }
    let mut inline_hidden = Vec::new();
    let mut css_blocks = Vec::new();
    if raw.len() <= 512 * 1024 {
        let styles = Selector::parse("style, [style]").unwrap();
        let mut embedded_css = false;
        for node in doc.select(&styles).filter(|node| {
            !node
                .ancestors()
                .filter_map(ElementRef::wrap)
                .any(|parent| matches!(parent.value().name(), "template" | "noscript"))
        }) {
            let tag = node.value().name();
            if tag == "style" {
                embedded_css = true;
                let media = node.attr("media").unwrap_or("").to_ascii_lowercase();
                let skip_media = !media.is_empty() && !media.contains("all") && !media.contains("screen");
                let css_text: String = node.text().collect();
                article.visibility_rules |= hides_content(&css_text);
                if !skip_media {
                    css_blocks.push(css_text);
                }
            }
            if let Some(style) = node.attr("style") {
                if !matches!(
                    tag,
                    "html" | "head" | "title" | "meta" | "link" | "style" | "body"
                ) && inline_display_none(style)
                {
                    inline_hidden.push(node.id());
                } else {
                    article.visibility_rules |= hides_content(style);
                }
            }
        }
        // ponytail: a single inline display declaration needs no layout. Embedded
        // stylesheets can override it, so leave those pages to the offline cascade.
        if embedded_css {
            article.visibility_rules |= !inline_hidden.is_empty();
            inline_hidden.clear();
        }
    }
    let css_hidden_selectors = if css_blocks.is_empty() {
        Vec::new()
    } else {
        embedded_hidden_selectors(&css_blocks)
    };
    // ponytail: remove the site's explicit menu wrappers when they have no navigation role.
    let remove = Selector::parse(concat!(
        "script,style,noscript,template,nav,footer,aside,form,dialog,svg,a.self-link:empty,",
        "[hidden],[aria-hidden=true],[role=navigation],[role=banner],[role=contentinfo],",
        ".sr-only,.visually-hidden,.d-none,.is-hidden,.noprint,.printfooter,.mw-jump-link,.mw-empty-elt,",
        "#comments,.comments,#comment-list,.comment-list,.comment-section,.related-posts,.recommended-posts,.social-share,.share-buttons,.share-links,",
        "#p-lang,.mw-portlet-lang,.translation-banner .translation-banner__switch,",
        ".wp-block-nasa-blocks-secondary-navigation"
    ))
    .unwrap();
    let permalinks = Selector::parse("a.headerlink,a.self-link").unwrap();
    let mut ids: Vec<_> = doc
        .select(&remove)
        .chain(doc.select(&permalinks).filter(|node| {
            node.text()
                .all(|text| matches!(text.trim(), "" | "¶" | "§" | "#"))
        }))
        .map(|node| node.id())
        .chain(inline_hidden)
        .collect();
    for sel in &css_hidden_selectors {
        ids.extend(doc.select(sel).map(|node| node.id()));
    }
    for id in ids {
        if let Some(mut node) = doc.tree.get_mut(id) {
            node.detach();
        }
    }
    // Wikipedia presents the infobox beside the lead. Put the lead first in Markdown.
    let infoboxes = Selector::parse(concat!(
        ".mw-parser-output > table.infobox,",
        ".mw-parser-output > section:first-of-type > table.infobox"
    ))
    .unwrap();
    let lead_tables: Vec<_> = doc
        .select(&infoboxes)
        .filter_map(|table| {
            let lead = table
                .next_siblings()
                .filter_map(ElementRef::wrap)
                .take_while(|node| node.value().name() == "p")
                .take(3)
                .last()?;
            Some((lead.id(), table.id()))
        })
        .collect();
    for (lead, table) in lead_tables {
        doc.tree.get_mut(lead).unwrap().insert_id_after(table);
    }
    let anchors = Selector::parse("a[href],img[src]").unwrap();
    let links: Vec<_> = doc
        .select(&anchors)
        .map(|node| {
            let attr = if node.value().name() == "img" {
                "src"
            } else {
                "href"
            };
            let target = node.attr(attr).and_then(|raw| {
                let joined = url.join(raw).ok()?;
                let mut checked = net::web_url(joined.as_str()).ok()?;
                if attr == "href" {
                    checked.set_fragment(joined.fragment());
                }
                Some(checked)
            });
            (node.id(), attr, target)
        })
        .collect();
    for (id, attr, target) in links {
        if let Some(mut node) = doc.tree.get_mut(id)
            && let scraper::Node::Element(element) = node.value()
            && let Some(index) = element
                .attrs
                .iter()
                .position(|(name, _)| name.local.as_ref() == attr)
        {
            if let Some(target) = target {
                element.attrs[index].1 = target.as_str().into();
            } else {
                element.attrs.remove(index);
            }
        }
    }
    let candidate = doc
        .select(&Selector::parse("body").unwrap())
        .next()
        .map(readable_root);
    let mut html = String::new();
    if let Some(node) = candidate {
        let h1 = Selector::parse("h1").unwrap();
        if node.select(&h1).next().is_none()
            && let Some(heading) = doc.select(&h1).next()
        {
            let heading_html = heading.html();
            if heading_html.len() <= 1024 {
                html.push_str(&heading_html);
            }
            let subtitle =
                Selector::parse("#subtitle,.subtitle,[itemprop=alternativeHeadline]").unwrap();
            if let Some(element) = heading.next_siblings().find_map(ElementRef::wrap)
                && subtitle.matches(&element)
            {
                let subtitle_html = element.html();
                if subtitle_html.len() <= 1024 {
                    html.push_str(&subtitle_html);
                }
            }
        }
        html.push_str(&node.html());
    }
    let body = htmd::convert(&html).context("markdown_conversion_failed")?;
    article.body = body.trim().to_owned();
    if article.issue == Some("paywall") {
        if article.body.split_whitespace().count() >= 150 || article.body.chars().count() >= 600 {
            article.issue = None;
        } else {
            article.body.clear();
        }
    }
    Ok(article)
}

#[derive(Default)]
struct ReadableStats {
    text: usize,
    linked: usize,
    punctuation: usize,
}

fn readable_root(body: ElementRef<'_>) -> ElementRef<'_> {
    // ZimaOS-Blue webfetch scores prose, punctuation, link density, and DOM hints.
    // Aggregate once from children to parents to avoid rescanning nested candidates.
    let mut stats_by_parent = HashMap::<_, ReadableStats>::new();
    let mut best = None::<(f64, usize, ElementRef<'_>)>;
    let mut landmarks = Vec::new();
    for node in body.descendants().collect::<Vec<_>>().into_iter().rev() {
        if node.id() == body.id() {
            break;
        }
        let mut stats = stats_by_parent.remove(&node.id()).unwrap_or_default();
        if let Some(text) = node.value().as_text() {
            for ch in text.trim().chars() {
                stats.text += 1;
                stats.punctuation += usize::from(matches!(
                    ch,
                    '.' | ','
                        | ';'
                        | ':'
                        | '!'
                        | '?'
                        | '。'
                        | '，'
                        | '、'
                        | '；'
                        | '：'
                        | '！'
                        | '？'
                        | '،'
                        | '؛'
                        | '؟'
                ));
            }
        }
        if let Some(el) = ElementRef::wrap(node) {
            let tag = el.value().name();
            if tag == "a" {
                stats.linked = stats.text;
                stats.punctuation = 0;
            }
            let explicit = matches!(tag, "main" | "article") || el.attr("role") == Some("main");
            if stats.text > 0
                && (explicit || matches!(el.attr("id"), Some("content" | "main-content" | "main")))
            {
                landmarks.push((el, explicit, stats.text, stats.linked));
            }
            if stats.text > 0 && (explicit || matches!(tag, "div" | "section")) {
                let prose = stats.text - stats.linked;
                let density = stats.linked as f64 / stats.text as f64;
                let hints = format!(
                    "{} {}",
                    el.attr("id").unwrap_or(""),
                    el.attr("class").unwrap_or("")
                )
                .to_ascii_lowercase();
                let mut score = prose as f64 + 24.0 * stats.punctuation as f64 - 450.0 * density;
                let content_hint = [
                    "article",
                    "content",
                    "post",
                    "entry",
                    "main",
                    "story",
                    "prose",
                    "markdown",
                ]
                .iter()
                .any(|hint| hints.contains(hint));
                if content_hint {
                    score += 80.0;
                }
                if [
                    "article-body",
                    "post-content",
                    "entry-content",
                    "story-body",
                ]
                .iter()
                .any(|hint| hints.contains(hint))
                {
                    score += 80.0;
                }
                if [
                    "nav",
                    "menu",
                    "footer",
                    "sidebar",
                    "comment",
                    "promo",
                    "banner",
                    "related",
                    "recommend",
                    "share",
                    "social",
                    "breadcrumb",
                    "pagination",
                    "pager",
                ]
                .iter()
                .any(|hint| hints.contains(hint))
                {
                    score -= 240.0;
                }
                if prose >= 80
                    && score >= 120.0
                    && (tag != "section" || explicit || content_hint)
                    && best.is_none_or(|(current, _, _)| score > current)
                {
                    best = Some((score, prose, el));
                }
            }
        }
        let parent = stats_by_parent
            .entry(node.parent().unwrap().id())
            .or_default();
        parent.text += stats.text;
        parent.linked += stats.linked;
        parent.punctuation += stats.punctuation;
    }
    let total = stats_by_parent.remove(&body.id()).unwrap_or_default();
    // Require broad prose coverage so a dense example keeps its surrounding context.
    let best = best.filter(|&(_, prose, _)| prose * 3 >= (total.text - total.linked) * 2);
    let landmark = landmarks
        .iter()
        .copied()
        .rev()
        .filter(|&(_, explicit, text, _)| explicit || text * 3 >= total.text)
        .max_by_key(|&(_, _, text, linked)| text - linked / 3);
    if let Some((node, _, text, linked)) = landmark
        && (best.is_none() || text - linked >= 80 && linked * 2 <= text)
    {
        // ponytail: prefer a nested landmark when it retains the prose and
        // the omitted siblings are mostly links. Keep the outer landmark otherwise.
        return landmarks
            .into_iter()
            .filter(|&(inner, _, inner_text, inner_linked)| {
                inner_text < text
                    && (inner_text - inner_linked) * 3 >= (text - linked) * 2
                    && inner.ancestors().any(|parent| parent.id() == node.id())
                    && (linked - inner_linked) * 2 >= text - inner_text
            })
            .max_by_key(|&(_, _, inner_text, inner_linked)| inner_text - inner_linked)
            .map_or(node, |(inner, _, _, _)| inner);
    }
    best.map_or(body, |(_, _, node)| node)
}

#[allow(clippy::items_after_test_module)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webr_nodes_to_markdown_extracts_minimal_spa() {
        let snap = serde_json::json!({
            "nodes": [
                {"ref": "n1", "role": "document", "name": "SPA Test", "children": ["n2", "n3"]},
                {"ref": "n2", "role": "heading", "level": 1, "name": "Hydrated Dashboard"},
                {"ref": "n3", "role": "paragraph", "children": ["n4"]},
                {"ref": "n4", "role": "text", "text": "Metric: 42.5 ms latency from QuickJS DOM."}
            ]
        });
        assert_eq!(
            webr_nodes_to_markdown(&snap).as_deref(),
            Some("# Hydrated Dashboard\n\nMetric: 42.5 ms latency from QuickJS DOM.")
        );
    }

    #[test]
    fn nested_main_omits_link_menus_but_keeps_neighboring_prose() -> Result<()> {
        let url = Url::parse("https://example.org/manual")?;
        let text = "The main text describes what the service does and how to configure it. ";
        let main = format!(
            "<div id='main'><h1>Reference</h1><p>{}</p></div>",
            text.repeat(5)
        );
        let menu =
            "<div><a href='/directory'>Browse the related documents in the directory</a></div>";
        let page = |aside: &str| format!("<div id='content'>{aside}{main}</div>");
        let article_with_menu = article(&page(&menu.repeat(5)), &url)?;
        assert!(article_with_menu.body.contains(text.trim()));
        assert!(
            !article_with_menu
                .body
                .contains("Browse the related documents")
        );
        let intro = "This introduction defines the operating conditions before configuration.";
        let article_with_intro = article(&page(&format!("<p>{intro}</p>")), &url)?;
        assert!(article_with_intro.body.contains(intro));
        Ok(())
    }

    #[test]
    fn removes_language_and_section_menus_inside_main() -> Result<()> {
        let url = Url::parse("https://example.org/article")?;
        let reading = article(
            "<main><h1>Article title</h1>\
             <div class='mw-portlet-lang'><a href='/en'>English menu</a></div>\
             <div id='p-lang'><a href='/fr'>French menu</a></div>\
             <div class='translation-banner'>Translated by volunteers.\
             <p class='translation-banner__switch'>Switch language</p></div>\
             <div class='wp-block-nasa-blocks-secondary-navigation'>Explore menu</div>\
             <p>Read the <a href='/reference'>reference</a> for details.</p></main>",
            &url,
        )?;
        assert!(reading.body.contains("# Article title"));
        assert!(reading.body.contains("Translated by volunteers."));
        assert!(
            reading
                .body
                .contains("[reference](https://example.org/reference)")
        );
        for menu in [
            "English menu",
            "French menu",
            "Switch language",
            "Explore menu",
        ] {
            assert!(!reading.body.contains(menu));
        }
        Ok(())
    }

    #[test]
    fn density_recovers_untagged_prose_and_reads_wiki_lead_first() -> Result<()> {
        let url = Url::parse("https://example.org/article")?;
        let list = "<a href='/next'>An unrelated directory entry</a>".repeat(50);
        let reading = article(
            &format!(
                "<h1>Article title</h1><main class='menu'>{list}</main>\
                      <div class='mw-parser-output'><section><table class='infobox'>\
                      <tr><td>Sidebar data</td></tr></table>\
                      <p>The first paragraph defines the subject of the article. It gives readers the context they need, then points to the supporting evidence.</p>\
                      <p>These figures are explained by the supporting examples.</p></section></div>"
            ),
            &url,
        )?;
        let lead = reading
            .body
            .find("The first paragraph")
            .context("missing lead")?;
        let sidebar = reading
            .body
            .find("Sidebar data")
            .context("missing infobox")?;
        assert!(lead < sidebar);
        assert!(reading.body.contains("# Article title"));
        assert!(!reading.body.contains("An unrelated directory entry"));
        Ok(())
    }

    #[test]
    fn inline_display_none_uses_dom_removal_and_defers_to_embedded_css() -> Result<()> {
        let url = Url::parse("https://example.org/guide")?;
        let body = "<main><p>Public paragraph</p>\
            <div id='notice' style='DISPLAY : none ;'>Hidden paragraph</div>\
            <code>display: none</code></main>";
        let direct = article(body, &url)?;
        assert!(direct.body.contains("Public paragraph") && direct.body.contains("display: none"));
        assert!(!direct.body.contains("Hidden paragraph"));
        assert!(!direct.visibility_rules);

        let cascade = article(
            &format!("<style>#notice {{ display: block !important }}</style>{body}"),
            &url,
        )?;
        assert!(cascade.body.contains("Hidden paragraph"));
        assert!(cascade.visibility_rules);
        Ok(())
    }

    #[tokio::test]
    async fn browser_fallback_forwards_an_existing_session_target() -> Result<()> {
        let url = Url::parse("https://example.org/app")?;
        let mut page = Page {
            url: url.clone(),
            status: 200,
            content_type: "text/html".into(),
            text: Some("<div id='app'></div><script src='/app.js'></script>".into()),
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Default::default(),
            pdf: None,
            conditional_request: false,
        };
        let (host, mut requests) = host::Host::channel();
        let read = host.scope(read_with_host_target(&mut page, Some("tab-42")));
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
            assert_eq!(request.params["id"], "relay/browser");
            assert_eq!(request.params["arguments"]["browser_target_id"], "tab-42");
            request
                .reply
                .send(Ok(json!({
                    "status":"ok",
                    "url":"https://example.org/app",
                    "title":"App",
                    "text":"Rendered application content with enough readable text to prove that the existing browser session was used.",
                    "truncated":false
                })))
                .unwrap();
        };
        let (reading, _) = tokio::join!(read, broker);
        let reading = reading?;
        assert_eq!(reading.method, "host_browser");
        assert!(reading.body.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn an_explicit_session_reports_missing_host_capability() -> Result<()> {
        let url = Url::parse("https://example.org/app")?;
        let mut page = net::Page::browser_placeholder(url);
        let reading = read_with_host_target(&mut page, Some("tab-absent")).await?;
        assert_eq!(reading.reason, Some("host_capability_missing"));
        assert!(reading.body.is_none());
        Ok(())
    }

    #[test]
    fn local_engine_ladder_orders_engines_and_extracts_rendered_html() -> Result<()> {
        assert_eq!(
            LocalFetchEngine::LADDER,
            [
                LocalFetchEngine::SiteAdapter,
                LocalFetchEngine::WebR,
                LocalFetchEngine::Chromium,
                LocalFetchEngine::HttpBrowser,
            ]
        );
        assert!(site_adapter_supported(&Url::parse("https://www.zhihu.com/question/123")?));
        assert!(site_adapter_supported(&Url::parse("https://www.xiaohongshu.com/explore/abc")?));
        assert!(!site_adapter_supported(&Url::parse("https://doc.rust-lang.org/cargo/")?));

        let zhihu_ssr = r#"<html><body><script id="js-initialData" type="text/json">{"initialState":{"entities":{"questions":{"1":{"title":"Rust 异步运行时对比","excerpt":"Tokio 是 Rust 生态中最主流的异步运行时，支持多线程任务调度、定时器与高并发网络 I/O，广泛应用于服务端与网络代理组件中。"}}}}}</script></body></html>"#;
        let (title, body) = extract_embedded_ssr_text(zhihu_ssr).expect("ssr data should extract");
        assert_eq!(title, "Rust 异步运行时对比");
        assert!(body.contains("Tokio"));

        let xhs_ssr = r#"<html><body><script>window.__INITIAL_STATE__={"note":{"noteDetailMap":{"a":{"note":{"title":"小红书本地检索实测","desc":"无需打开重型浏览器，直接从服务端首屏注入状态中提取结构化笔记正文，延迟控制在毫秒级，同时保留完整原文引用与可核验的字节范围，确保离线与在线环境均稳定可用。","extra":undefined}}}}};</script></body></html>"#;
        let (xhs_title, xhs_body) =
            extract_embedded_ssr_text(xhs_ssr).expect("xhs initial state should extract");
        assert_eq!(xhs_title, "小红书本地检索实测");
        assert!(xhs_body.contains("毫秒级"));

        let next_ssr = r#"<html><body><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"post":{"title":"Next.js SSR Article","body":"This article body is embedded directly inside __NEXT_DATA__ so static extraction can recover it without JavaScript execution."}}}}</script></body></html>"#;
        let (next_title, next_body) =
            extract_embedded_ssr_text(next_ssr).expect("next data should extract");
        assert_eq!(next_title, "Next.js SSR Article");
        assert!(next_body.contains("__NEXT_DATA__"));

        let v2ex_raw = json!([{"title": "V2EX 话题标题", "content": "这里是 V2EX 公开接口返回的原始正文内容，用于验证纯 Rust 适配器解析。"}]).to_string();
        let v2ex_md = parse_v2ex_topic_json(&v2ex_raw).expect("v2ex json should parse");
        assert!(v2ex_md.contains("# V2EX 话题标题"));
        assert!(v2ex_md.contains("纯 Rust 适配器解析"));

        let bili_raw = json!({"data": {"aid": 12345, "cid": 67890, "title": "B站 Rust 教程", "desc": "系统讲解 Rust 所有权与异步编程模型。", "owner": {"name": "开源技术UP"}}}).to_string();
        let (bili_md, aid, cid) = parse_bilibili_view_json(&bili_raw).expect("bilibili json should parse");
        assert_eq!(aid, Some(12345));
        assert_eq!(cid, Some(67890));
        assert!(bili_md.contains("# B站 Rust 教程"));
        assert!(bili_md.contains("UP: 开源技术UP"));

        let player_raw = json!({"data": {"subtitle": {"subtitles": [{"subtitle_url": "//aisubtitle.hdslb.com/bfs/ai_subtitle/test.json"}]}}}).to_string();
        assert_eq!(
            parse_bilibili_player_subtitle_url(&player_raw).as_deref(),
            Some("https://aisubtitle.hdslb.com/bfs/ai_subtitle/test.json")
        );
        let bcc_raw = json!({"body": [{"from": 12.5, "to": 15.0, "content": "欢迎来到 Rust 课程"}]}).to_string();
        assert_eq!(
            parse_bilibili_bcc_subtitles(&bcc_raw).as_deref(),
            Some("[00:12] 欢迎来到 Rust 课程")
        );

        let yt_html = r#"<html><script>var ytInitialPlayerResponse = {"videoDetails":{"title":"Rust Async Deep Dive"},"captions":{"playerCaptionsTracklistRenderer":{"captionTracks":[{"baseUrl":"https://www.youtube.com/api/timedtext?v=abc"}]}}};</script></html>"#;
        let (yt_title, yt_cap) = extract_youtube_caption_url(yt_html).expect("yt caption url should extract");
        assert_eq!(yt_title, "Rust Async Deep Dive");
        assert_eq!(yt_cap, "https://www.youtube.com/api/timedtext?v=abc");
        let yt_xml = r#"<transcript><text start="5.2" dur="2.0">Hello &amp; welcome to Rust</text></transcript>"#;
        assert_eq!(
            parse_youtube_timedtext_xml(yt_xml).as_deref(),
            Some("[00:05] Hello & welcome to Rust")
        );

        let bili_reply_raw = json!({"data": {"replies": [{"member": {"uname": "学习者"}, "content": {"message": "讲得很清晰，收藏了！"}}]}}).to_string();
        let bili_comments = parse_bilibili_comments_json(&bili_reply_raw);
        assert_eq!(bili_comments, vec!["- **学习者**: 讲得很清晰，收藏了！"]);

        let zhuanlan_raw = json!({"title": "知乎专栏 Rust 实战", "content": "<p>这是一篇知乎专栏长文，用于验证专栏 JSON API 的纯 Rust Markdown 转换与提取能力。</p>"}).to_string();
        let zhuanlan_md = parse_zhihu_article_json(&zhuanlan_raw).expect("zhuanlan json should parse");
        assert!(zhuanlan_md.contains("# 知乎专栏 Rust 实战"));
        assert!(zhuanlan_md.contains("知乎专栏长文"));

        let hn_raw = json!({"title": "Show HN: DRJ", "url": "https://github.com/agentex-ai/drj", "children": [{"author": "dev1", "text": "<p>Fast zero-config Rust search engine for agents.</p>"}]}).to_string();
        let hn_md = parse_hn_item_json(&hn_raw).expect("hn item json should parse");
        assert!(hn_md.contains("# Show HN: DRJ"));
        assert!(hn_md.contains("**dev1**"));

        let reddit_raw = json!([{"data": {"children": [{"data": {"title": "Rust 1.93 released", "selftext": "Discussion about the new compiler improvements, async traits, and ecosystem benchmarks across platforms."}}]}}]).to_string();
        let reddit_md = parse_reddit_post_json(&reddit_raw).expect("reddit json should parse");
        assert!(reddit_md.contains("# Rust 1.93 released"));
        assert!(reddit_md.contains("compiler improvements"));
        let url = Url::parse("https://example.org/spa")?;
        let mut page = Page {
            url,
            status: 200,
            content_type: "text/html".into(),
            text: Some(r#"<div id="app"></div><script src="/app.js"></script>"#.into()),
            pdf: None,
            truncated: false,
            retrieved_at: String::new(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Default::default(),
            conditional_request: false,
        };
        let rendered_html = r#"<html><head><title>Rendered SPA</title></head><body><main><h1>Rendered SPA</h1><p>This dynamic article body was rendered by a headless browser engine with enough readable prose to pass extraction.</p></main></body></html>"#;
        let reading = extract_local_engine_output(
            LocalFetchEngine::WebR,
            &mut page,
            rendered_html,
            &["http", "webr"],
        )
        .expect("rendered html should extract");
        assert_eq!(reading.method, "local_webr");
        assert_eq!(reading.title, "Rendered SPA");
        assert!(reading.body.as_deref().unwrap().contains("dynamic article body"));
        assert_eq!(reading.attempts, vec!["http", "webr"]);

        let challenge_html = r#"<html><head><title>Captcha</title></head><body><form id="captcha"></form></body></html>"#;
        assert!(
            extract_local_engine_output(
                LocalFetchEngine::Chromium,
                &mut page,
                challenge_html,
                &["http", "chromium"],
            )
            .is_none()
        );
        Ok(())
    }
}

pub(super) fn access_issue(doc: &Html, title: &str) -> Option<&'static str> {
    let challenge = Selector::parse("form#challenge-form, #cf-challenge-running").unwrap();
    let captcha =
        Selector::parse("#anomaly-modal, #b_captcha, form#captcha, #captcha-challenge").unwrap();
    let password = Selector::parse("form input[type=password]").unwrap();
    let paywall =
        Selector::parse("meta[itemprop=isAccessibleForFree][content=false], [class=paywall]")
            .unwrap();
    let title = title.trim().trim_end_matches('.').to_lowercase();
    if doc.select(&captcha).next().is_some()
        || matches!(
            title.as_str(),
            "captcha" | "captcha verification" | "security check required"
        )
    {
        Some("captcha_required")
    } else if matches!(
        title.as_str(),
        "sucuri website firewall - access denied"
            | "web application firewall - access denied"
            | "access denied | akamai"
    ) {
        Some("waf_blocked")
    } else if matches!(
        title.as_str(),
        "bot verification" | "robot or human?" | "automated access blocked"
    ) {
        Some("bot_blocked")
    } else if matches!(
        title.as_str(),
        "content not available in your region"
            | "this content is not available in your country"
            | "service unavailable in your location"
    ) {
        Some("geo_restricted")
    } else if doc.select(&challenge).next().is_some()
        || matches!(
            title.as_str(),
            "just a moment" | "attention required! | cloudflare"
        )
    {
        Some("challenge")
    } else if doc.select(&password).next().is_some()
        && ["sign in", "log in", "login", "登录"]
            .iter()
            .any(|text| title.contains(text))
    {
        Some("login_required")
    } else if doc.select(&paywall).next().is_some() {
        Some("paywall")
    } else {
        None
    }
}

#[cfg(feature = "blitz")]
async fn render(raw: &str) -> Result<String> {
    let stdout = String::from_utf8(
        run_worker("--render-worker", raw.as_bytes(), 2 * MAX_RENDERED_HTML).await?,
    )?;
    let (content, length) = stdout
        .rsplit_once(RENDER_TRAILER)
        .context("invalid_render_frame")?;
    let length: usize = length
        .strip_suffix('\n')
        .context("invalid_render_frame")?
        .parse()?;
    ensure!(length <= MAX_RENDERED_HTML, "worker_output_too_large");
    let start = content
        .len()
        .checked_sub(length)
        .context("invalid_render_frame")?;
    Ok(content
        .get(start..)
        .context("invalid_render_frame")?
        .to_owned())
}

#[cfg(not(feature = "blitz"))]
async fn render(_raw: &str) -> Result<String> {
    anyhow::bail!("blitz_unavailable")
}

pub(crate) async fn run_worker(mode: &str, raw: &[u8], max_output: usize) -> Result<Vec<u8>> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut command = tokio::process::Command::new(std::env::current_exe()?);
        command
            .arg(mode)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let mut worker = command.spawn()?;
        let mut input = worker.stdin.take().context("worker_stdin")?;
        let mut output = worker
            .stdout
            .take()
            .context("worker_stdout")?
            .take(max_output as u64 + 1);
        let mut bytes = Vec::new();
        tokio::try_join!(
            async move {
                input.write_all(raw).await?;
                input.shutdown().await
            },
            output.read_to_end(&mut bytes)
        )?;
        ensure!(
            bytes.len() <= max_output && worker.wait().await?.success(),
            "worker_failed"
        );
        Ok(bytes)
    })
    .await
    .context("worker_timeout")?
}

#[cfg(feature = "blitz")]
pub fn render_worker() -> Result<()> {
    use blitz_dom::{DocumentConfig, NodeData};
    use blitz_html::HtmlDocument;
    use blitz_traits::net::DummyNetProvider;
    use html5ever::serialize::{HtmlSerializer, SerializeOpts, Serializer};
    let mut html = String::new();
    std::io::stdin()
        .take(512 * 1024 + 1)
        .read_to_string(&mut html)?;
    ensure!(html.len() <= 512 * 1024, "worker_input_too_large");
    let config = DocumentConfig {
        // Resolve relative resource references locally. The dummy provider performs no fetches.
        base_url: Some("https://offline.invalid/".into()),
        net_provider: Some(Arc::new(DummyNetProvider)),
        ..Default::default()
    };
    let mut doc = HtmlDocument::from_html(&html, config).into_inner();
    doc.resolve(0.0);
    let hidden: HashSet<_> = doc
        .tree()
        .iter()
        .filter_map(|(id, node)| {
            let tag = node.element_data()?.name.local.as_ref();
            let hidden = !matches!(
                tag,
                "html"
                    | "head"
                    | "title"
                    | "meta"
                    | "link"
                    | "style"
                    | "body"
                    | "script"
                    | "noscript"
                    | "template"
            ) && node
                .primary_styles()
                .is_some_and(|style| style.clone_display().is_none());
            hidden.then_some(id)
        })
        .collect();
    let output = if hidden.is_empty() {
        Vec::new()
    } else {
        // Blitz's debug HTML writes empty elements as self-closing tags and leaves
        // attribute values unescaped. Use the same HTML serializer as the parser.
        let mut html = HtmlSerializer::new(Vec::new(), SerializeOpts::default());
        let mut pending = vec![(doc.root_element().id, false)];
        while let Some((id, closing)) = pending.pop() {
            if hidden.contains(&id) {
                continue;
            }
            let node = &doc.tree()[id];
            match &node.data {
                NodeData::Element(element) if closing => html.end_elem(element.name.clone())?,
                NodeData::Element(element) => {
                    if matches!(
                        element.name.local.as_ref(),
                        "script" | "style" | "noscript" | "template"
                    ) {
                        continue;
                    }
                    html.start_elem(
                        element.name.clone(),
                        element
                            .attrs()
                            .iter()
                            .map(|attr| (&attr.name, attr.value.as_str())),
                    )?;
                    pending.push((id, true));
                }
                NodeData::Text(text) => html.write_text(text.content.as_str())?,
                NodeData::Comment => continue,
                NodeData::Document | NodeData::AnonymousBlock(_) => {}
            }
            if !closing {
                pending.extend(node.children.iter().rev().map(|&child| (child, false)));
            }
            ensure!(
                html.writer.len() <= MAX_RENDERED_HTML,
                "worker_output_too_large"
            );
        }
        html.writer
    };
    ensure!(output.len() <= MAX_RENDERED_HTML, "worker_output_too_large");
    // Blitz can print parser diagnostics before emitting the HTML.
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&output)?;
    writeln!(stdout, "{RENDER_TRAILER}{}", output.len())?;
    Ok(())
}

#[cfg(not(feature = "blitz"))]
pub fn render_worker() -> Result<()> {
    anyhow::bail!("blitz_unavailable")
}

pub fn links(page: &Page) -> Vec<Url> {
    if !is_html(page) {
        return Vec::new();
    }
    let doc = Html::parse_document(page.text.as_deref().unwrap_or_default());
    let main = Selector::parse("main a[href],article a[href],[role=main] a[href]").unwrap();
    let all = Selector::parse("a[href]").unwrap();
    let mut seen = HashSet::new();
    doc.select(&main)
        .chain(doc.select(&all))
        .filter_map(|node| link(&page.url, node.attr("href")?))
        .map(net::dedup_url)
        .filter(|url| seen.insert(url.to_string()))
        .take(500)
        .collect()
}

pub struct LinkDocument {
    pub kind: &'static str,
    pub entries: Vec<LinkEntry>,
}

pub struct LinkEntry {
    pub url: Url,
    pub kind: &'static str,
    pub title: Option<String>,
    pub description: Option<String>,
}

pub fn link_document(page: &Page) -> Option<LinkDocument> {
    let raw = page.text.as_deref().unwrap_or_default();
    let doc = roxmltree::Document::parse(raw).ok()?;
    let root = doc.root_element();
    let (kind, parent, tag, item_kind) = match root.tag_name().name() {
        "rss" => (
            "rss",
            root.children().find(|node| node.has_tag_name("channel"))?,
            "item",
            "entry",
        ),
        "RDF" => ("rss", root, "item", "entry"),
        "feed" => ("atom", root, "entry", "entry"),
        "urlset" => ("sitemap", root, "url", "url"),
        "sitemapindex" => ("sitemap", root, "sitemap", "sitemap"),
        _ => return None,
    };
    let entries = parent
        .children()
        .filter(|node| node.has_tag_name(tag))
        .filter_map(|node| {
            let title = node
                .children()
                .find(|child| child.has_tag_name("title"))
                .and_then(|child| child.text())
                .map(|text| slice(text, 0, 240).to_owned());
            let target = node
                .children()
                .find(|child| {
                    child.has_tag_name("loc")
                        || child.has_tag_name("link")
                            && child.attribute("rel").is_none_or(|rel| rel == "alternate")
                })
                .or_else(|| {
                    (kind == "rss")
                        .then(|| {
                            node.children().find(|child| {
                                child.has_tag_name("guid")
                                    && child
                                        .attribute("isPermaLink")
                                        .is_none_or(|flag| flag == "true")
                            })
                        })
                        .flatten()
                })?;
            let href = target.attribute("href").or_else(|| target.text())?.trim();
            if href.is_empty() {
                return None;
            }
            let mut bases: Vec<_> = target
                .ancestors()
                .filter_map(|node| node.attribute(("http://www.w3.org/XML/1998/namespace", "base")))
                .collect();
            let mut base = page.url.clone();
            while let Some(relative) = bases.pop() {
                base = base.join(relative).ok()?;
            }
            Some(LinkEntry {
                url: link(&base, href)?,
                kind: item_kind,
                title,
                description: node
                    .children()
                    .find(|child| child.has_tag_name("description"))
                    .and_then(|child| child.text())
                    .map(|text| slice(text, 0, 800).to_owned()),
            })
        })
        .collect();
    Some(LinkDocument { kind, entries })
}

pub async fn discover(page: &Page, offset: usize) -> Result<Value> {
    if let Some(reason) = page.reason() {
        return Ok(
            json!({"status":"unavailable","url":page.url,"reason":reason,"http_status":page.status}),
        );
    }
    let raw = page.text.as_deref().unwrap_or_default();
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    if let Some(doc) = link_document(page) {
        for entry in doc.entries {
            push_item(
                &mut items,
                &mut seen,
                Some(entry.url),
                entry.kind,
                entry.title.as_deref(),
            );
        }
        return Ok(discovery_output(page, doc.kind, &items, offset, &[]));
    }
    if page.content_type.to_ascii_lowercase().contains("xml") {
        return Ok(json!({"status":"unavailable","url":page.url,
            "reason":if page.truncated {"document_over_limit"} else {"unrecognized_xml"}}));
    }
    if is_html(page) {
        let doc = Html::parse_document(raw);
        let selector = Selector::parse("link[href][rel]").unwrap();
        for node in doc.select(&selector) {
            let rel = node.attr("rel").unwrap_or("");
            let kind = match (rel, node.attr("type").unwrap_or("")) {
                ("alternate", "application/rss+xml") => "rss",
                ("alternate", "application/atom+xml") => "atom",
                ("sitemap", _) => "sitemap",
                _ => continue,
            };
            push_item(
                &mut items,
                &mut seen,
                node.attr("href").and_then(|href| link(&page.url, href)),
                kind,
                node.attr("title"),
            );
        }
    }
    let robots_url = page.url.join("/robots.txt")?;
    let mut warnings = Vec::new();
    match net::fetch(robots_url, Some(&page.url.origin())).await {
        Ok(robots) if robots.reason().is_none() => {
            for line in robots.text.as_deref().unwrap_or_default().lines() {
                if let Some((key, value)) = line.split_once(':')
                    && key.trim().eq_ignore_ascii_case("sitemap")
                {
                    push_item(
                        &mut items,
                        &mut seen,
                        link(&robots.url, value.trim()),
                        "sitemap",
                        None,
                    );
                }
            }
        }
        Ok(robots) if robots.status == 404 => {}
        _ => warnings.push("robots_unavailable"),
    }
    Ok(discovery_output(
        page,
        "discovery",
        &items,
        offset,
        &warnings,
    ))
}

fn discovery_output(
    page: &Page,
    kind: &str,
    items: &[Value],
    offset: usize,
    warnings: &[&str],
) -> Value {
    let end = offset.saturating_add(12).min(items.len());
    json!({"status":if warnings.is_empty() {"ok"} else {"partial"},
        "url":page.url,"kind":kind,"items":items.get(offset..end).unwrap_or_default(),
        "warnings":warnings,"next_offset":(end < items.len()).then_some(end),"truncated":page.truncated})
}

fn push_item(
    items: &mut Vec<Value>,
    seen: &mut HashSet<String>,
    target: Option<Url>,
    kind: &str,
    title: Option<&str>,
) {
    if let Some(target) = target
        && seen.insert(target.as_str().to_owned())
    {
        items.push(json!({"url":target,"kind":kind,"title":title.map(|text| slice(text, 0, 240))}));
    }
}
