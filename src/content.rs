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
    io::{Read, Write},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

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
        match (reading.reason, page.truncated || page.status != 200) {
            (Some("render_required"), false) => {
                &[("browser", "host_browser"), ("reader", "host_reader")]
            }
            (Some("empty" | "pdf_no_text" | "pdf_extractor_unavailable"), false) => {
                &[("reader", "host_reader")]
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

fn hides_content(css: &str) -> bool {
    let lower = css.to_ascii_lowercase();
    lower.contains("display:none")
        || lower.contains("display: none")
        || lower.contains("visibility:hidden")
        || lower.contains("visibility: hidden")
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
    if issue.is_some() {
        return Ok(article);
    }
    let mut inline_hidden = Vec::new();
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
                article.visibility_rules |= node.text().any(hides_content);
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
    // ponytail: remove the site's explicit menu wrappers when they have no navigation role.
    let remove = Selector::parse(concat!(
        "script,style,noscript,template,nav,footer,aside,form,dialog,svg,a.self-link:empty,",
        "[hidden],[aria-hidden=true],[role=navigation],[role=banner],[role=contentinfo],",
        "#p-lang,.mw-portlet-lang,.translation-banner .translation-banner__switch,",
        ".wp-block-nasa-blocks-secondary-navigation"
    ))
    .unwrap();
    let permalinks = Selector::parse("a.headerlink,a.self-link").unwrap();
    let ids: Vec<_> = doc
        .select(&remove)
        .chain(doc.select(&permalinks).filter(|node| {
            node.text()
                .all(|text| matches!(text.trim(), "" | "¶" | "§" | "#"))
        }))
        .map(|node| node.id())
        .chain(inline_hidden)
        .collect();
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
                let content_hint = ["article", "content", "post", "entry", "main", "story"]
                    .iter()
                    .any(|hint| hints.contains(hint));
                if content_hint {
                    score += 80.0;
                }
                if [
                    "nav", "menu", "footer", "sidebar", "comment", "promo", "banner",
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
