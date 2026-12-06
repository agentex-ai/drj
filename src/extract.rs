use crate::{Engine, content, net, store, wire_slice};
use anyhow::{Result, anyhow, ensure};
use scraper::{ElementRef, Html, Selector};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractArgs {
    pub(super) url: String,
    #[serde(default)]
    pub(super) fields: Vec<FieldSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractOptions {
    #[serde(default)]
    pub(super) fields: Vec<FieldSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FieldSpec {
    name: String,
    selector: Option<String>,
    attribute: Option<String>,
    pointer: Option<String>,
}

enum Locator {
    Css {
        source: String,
        selector: Selector,
        attribute: Option<String>,
    },
    Pointer(String),
}

impl Engine {
    pub(super) async fn extract(&self, url: &str, fields: Vec<FieldSpec>) -> Result<Value> {
        let url = net::web_url(url)?;
        let fields = validate(fields)?;
        let page = net::fetch(url.clone(), None).await?;
        self.extract_page(&url, &page, &fields)
    }

    fn extract_page(
        &self,
        requested: &Url,
        page: &net::Page,
        fields: &[(String, Locator)],
    ) -> Result<Value> {
        let unavailable = |reason: &str| {
            json!({"status":"unavailable","reason":reason,
            "citation_url":page.url,"http_status":page.status})
        };
        if let Some(reason) = page.reason() {
            return Ok(unavailable(reason));
        }
        if page.status == 206 {
            return Ok(unavailable("incomplete_representation"));
        }
        let body = page.text.as_deref().unwrap_or_default();
        if body.trim().is_empty() {
            return Ok(unavailable("empty"));
        }
        let (kind, title, canonical_url, data, fields, clipped) = if content::is_html(page) {
            let doc = Html::parse_document(body);
            let (title, canonical_url) = content::page_identity(&doc, &page.url);
            if let Some(reason) = content::access_issue(&doc, &title) {
                return Ok(unavailable(reason));
            }
            let (data, clipped) = html_metadata(&doc);
            let fields: Map<_, _> = fields
                .iter()
                .map(|(name, locator)| (name.clone(), html_field(locator, &doc, &page.url)))
                .collect();
            ("html", title, canonical_url, data, fields, clipped)
        } else if page.content_type.split(';').next().is_some_and(|media| {
            let media = media.trim().to_ascii_lowercase();
            media == "application/json" || media.ends_with("+json")
        }) {
            let Ok(document) = serde_json::from_str::<Value>(body) else {
                return Ok(unavailable(if page.truncated {
                    "incomplete_representation"
                } else {
                    "invalid_json"
                }));
            };
            let found: Map<_, _> = fields
                .iter()
                .map(|(name, locator)| (name.clone(), json_field(locator, &document)))
                .collect();
            let (data, clipped) = if fields.is_empty() {
                let oversized = !fits_value(&document, 7_000);
                (if oversized { Value::Null } else { document }, oversized)
            } else {
                (Value::Null, false)
            };
            ("json", String::new(), None, data, found, clipped)
        } else {
            return Ok(unavailable("unsupported_extraction_type"));
        };

        let title = wire_slice(&title, 512, 750);
        let mut metadata = json!({"representation":"http_source","requested_url":requested,"citation_url":page.url,
            "canonical_url":canonical_url,"title":title,"retrieved_at":page.retrieved_at,
            "content_type":page.content_type,"http_status":page.status,"method":"http_source",
            "input_truncated":page.truncated,"redirects":page.redirects});
        if kind == "html"
            && let Some(published_at) = data["published_at"].as_str()
        {
            metadata["published_at"] = json!(published_at);
        }
        let source = store::save_snapshot(&store::open(&self.state)?, body, &metadata)?;
        let incomplete =
            page.truncated || clipped || fields.values().any(|value| value["status"] != "ok");
        Ok(
            json!({"status":if incomplete {"partial"} else {"ok"},"kind":kind,"source_id":source.id,"sha256":source.sha256,
            "citation_url":page.url,"title":title,"canonical_url":canonical_url,"retrieved_at":page.retrieved_at,
            "input_truncated":page.truncated,"data_truncated":clipped,"data":data,"fields":fields}),
        )
    }
}

fn validate(fields: Vec<FieldSpec>) -> Result<Vec<(String, Locator)>> {
    ensure!(
        fields.len() <= 8,
        "invalid_arguments: at most 8 extraction fields"
    );
    let mut names = HashSet::new();
    fields.into_iter().map(|field| {
        ensure!(!field.name.is_empty() && field.name.len() <= 48
            && field.name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            && names.insert(field.name.clone()), "invalid_arguments: field names must be distinct ASCII names");
        let locator = match (field.selector, field.pointer, field.attribute) {
            (Some(source), None, attribute) => {
                ensure!(!source.trim().is_empty() && source.len() <= 256 && !source.contains('('),
                    "invalid_arguments: use a CSS selector of 1–256 bytes without functional selectors");
                if let Some(attribute) = &attribute {
                    ensure!(!attribute.is_empty() && attribute.len() <= 64 && !attribute.to_ascii_lowercase().starts_with("on")
                        && attribute.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':')),
                        "invalid_arguments: invalid extraction attribute");
                }
                let selector = Selector::parse(&source).map_err(|_| anyhow!("invalid_arguments: malformed CSS selector"))?;
                Locator::Css { source, selector, attribute }
            }
            (None, Some(pointer), None) => {
                ensure!(valid_pointer(&pointer), "invalid_arguments: malformed JSON Pointer");
                Locator::Pointer(pointer)
            }
            _ => anyhow::bail!("invalid_arguments: each field requires one CSS selector or JSON Pointer"),
        };
        Ok((field.name, locator))
    }).collect()
}

fn valid_pointer(pointer: &str) -> bool {
    pointer.len() <= 256
        && (pointer.is_empty() || pointer.starts_with('/'))
        && !pointer.chars().any(char::is_control)
        && pointer
            .split('~')
            .skip(1)
            .all(|part| part.starts_with(['0', '1']))
}

fn html_metadata(doc: &Html) -> (Value, bool) {
    let meta = |selector: &str| {
        let selector = Selector::parse(selector).unwrap();
        doc.select(&selector)
            .filter_map(|element| element.attr("content").or_else(|| element.attr("datetime")))
            .map(str::trim)
            .find(|text| !text.is_empty())
            .map(|text| wire_slice(text, 500, 700))
    };
    let selector = Selector::parse("script[type='application/ld+json']").unwrap();
    let mut objects = Vec::new();
    let mut clipped = false;
    for (index, script) in doc.select(&selector).enumerate() {
        if index == 12 || objects.len() == 3 {
            clipped = true;
            break;
        }
        let raw = script.text().collect::<String>();
        if raw.len() > 64 * 1024 {
            clipped = true;
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if fits_value(&value, 1_800) {
            objects.push(value);
        } else {
            clipped = true;
        }
    }
    (
        json!({"description":meta("meta[name=description],meta[property='og:description']"),
        "author":meta("meta[name=author]"),
        "published_at":content::published_at(doc),
        "json_ld":objects}),
        clipped,
    )
}

fn html_field(locator: &Locator, doc: &Html, base: &Url) -> Value {
    let Locator::Css {
        source,
        selector,
        attribute,
    } = locator
    else {
        return json!({"status":"wrong_input_type","items":[]});
    };
    let mut items = Vec::new();
    let mut clipped = false;
    for (index, node) in doc.select(selector).enumerate() {
        if index == 2_000 {
            clipped = true;
            break;
        }
        if skipped(node) {
            continue;
        }
        let (value, text_clipped) = if let Some(attribute) = attribute {
            (
                node.attr(attribute).and_then(|text| {
                    if matches!(attribute.to_ascii_lowercase().as_str(), "href" | "src") {
                        net::link(base, text).map(|url| url.to_string())
                    } else {
                        Some(text.to_owned())
                    }
                }),
                false,
            )
        } else {
            let (text, text_clipped) = visible_text(node);
            (Some(text), text_clipped)
        };
        let Some(value) = value.filter(|value| !value.trim().is_empty()) else {
            continue;
        };
        if items.len() == 4 {
            clipped = true;
            break;
        }
        let output = wire_slice(&value, 550, 600);
        let truncated = text_clipped || output.len() < value.len();
        clipped |= truncated;
        items.push(json!({"index":index,"value":output,"truncated":truncated}));
    }
    json!({"status":if clipped {"truncated"} else if items.is_empty() {"missing"} else {"ok"},
        "selector":source,"attribute":attribute,"items":items})
}

fn visible_text(node: ElementRef<'_>) -> (String, bool) {
    let mut text = String::new();
    let mut truncated = false;
    for (index, child) in node.descendants().enumerate() {
        if index == 4096 {
            truncated = true;
            break;
        }
        if let Some(raw) = child.value().as_text()
            && !child
                .ancestors()
                .take_while(|ancestor| ancestor.id() != node.id())
                .filter_map(ElementRef::wrap)
                .any(hidden)
        {
            let taken = crate::slice(raw, 0, 4_096 - text.len());
            text.push_str(taken);
            if taken.len() < raw.len() {
                truncated = true;
                break;
            }
        }
    }
    (
        text.split_whitespace().collect::<Vec<_>>().join(" "),
        truncated,
    )
}

fn hidden(node: ElementRef<'_>) -> bool {
    matches!(
        node.value().name(),
        "script" | "style" | "template" | "noscript" | "iframe" | "form"
    ) || node.attr("hidden").is_some()
        || node.attr("aria-hidden") == Some("true")
}

fn skipped(node: ElementRef<'_>) -> bool {
    hidden(node) || node.ancestors().filter_map(ElementRef::wrap).any(hidden)
}

fn json_field(locator: &Locator, doc: &Value) -> Value {
    let Locator::Pointer(pointer) = locator else {
        return json!({"status":"wrong_input_type","items":[]});
    };
    let Some(value) = doc.pointer(pointer) else {
        return json!({"status":"missing","pointer":pointer,"items":[]});
    };
    if fits_value(value, 2_000) {
        json!({"status":"ok","pointer":pointer,"items":[{"value":value}]})
    } else {
        json!({"status":"truncated","pointer":pointer,"items":[]})
    }
}

fn fits_value(value: &Value, max: usize) -> bool {
    serde_json::to_vec(value).is_ok_and(|encoded| encoded.len() <= max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extraction_archives_the_source_and_reports_missing_fields() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let url = net::web_url("https://docs.example.com/records/1")?;
        let mut page = net::Page {
            url: url.clone(),
            status: 200,
            content_type: "text/html; charset=utf-8".into(),
            text: Some(
                r#"<html><head><title>示例</title><meta name="author" content="作者">
                <script type="application/ld+json">{"@type":"Article","name":"测试"}</script></head>
                <body><main><p id="data">金额 <b>42</b> 元<span hidden>隐藏内容</span></p>
                <a class="ref" href="../about">原文</a>
                <a class="unsafe" href="http://127.0.0.1/">本机</a></main></body></html>"#
                    .into(),
            ),
            truncated: false,
            retrieved_at: "2026-12-04T00:00:00Z".into(),
            retry_after: None,
            redirects: vec![],
            validators: Default::default(),
            pdf: None,
            conditional_request: false,
        };
        let fields = validate(crate::argument(json!([
            {"name":"amount","selector":"#data"},
            {"name":"url","selector":".ref","attribute":"href"},
            {"name":"unsafe","selector":".unsafe","attribute":"href"}
        ]))?)?;
        let result = engine.extract_page(&url, &page, &fields)?;
        assert_eq!(result["data"]["json_ld"][0]["name"], "测试");
        assert_eq!(
            result["fields"]["amount"]["items"][0]["value"],
            "金额 42 元"
        );
        assert_eq!(
            result["fields"]["url"]["items"][0]["value"],
            "https://docs.example.com/about"
        );
        assert_eq!(result["fields"]["unsafe"]["status"], "missing");
        let db = store::open(dir.path())?;
        let snapshot = store::load(&db, result["source_id"].as_str().unwrap())?.unwrap();
        assert_eq!(snapshot.metadata["representation"], "http_source");
        assert_eq!(snapshot.body, page.text.as_deref().unwrap());
        page.content_type = "application/json".into();
        page.text = Some(r#"{"a/b":{"~name":42},"nil":null}"#.into());
        let fields = validate(crate::argument(json!([
            {"name":"escaped","pointer":"/a~1b/~0name"},
            {"name":"null_value","pointer":"/nil"},
            {"name":"missing","pointer":"/missing"}
        ]))?)?;
        let result = engine.extract_page(&url, &page, &fields)?;
        assert_eq!(result["fields"]["escaped"]["items"][0]["value"], 42);
        assert_eq!(
            result["fields"]["null_value"]["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(result["fields"]["missing"]["status"], "missing");
        assert_eq!(result["status"], "partial");
        assert!(!valid_pointer("/bad~X"));
        Ok(())
    }
}
