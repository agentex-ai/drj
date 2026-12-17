use crate::{
    content, net,
    search::{self, Hit},
    wire_slice,
};
use anyhow::Result;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use url::Url;

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct CachedCatalog {
    pub target: Url,
    pub validators: net::Validators,
    pub hits: Vec<Hit>,
    fresh_until: i64,
}

static CATALOG_CACHE: OnceLock<Mutex<HashMap<(PathBuf, String), (i64, Option<CachedCatalog>)>>> =
    OnceLock::new();

fn catalog_cache() -> &'static Mutex<HashMap<(PathBuf, String), (i64, Option<CachedCatalog>)>> {
    CATALOG_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) struct CatalogCache {
    state: PathBuf,
    key: Url,
    requested_at: i64,
    pub previous: Option<CachedCatalog>,
}

impl CatalogCache {
    pub fn open(state: &Path, url: &Url) -> Result<Self> {
        let requested_at = i64::try_from(jiff::Timestamp::now().as_nanosecond())?;
        let previous = catalog_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(state.to_path_buf(), url.as_str().to_owned()))
            .and_then(|(_, entry)| entry.as_ref())
            .filter(|entry| entry.target.origin() == url.origin())
            .cloned();
        Ok(Self {
            state: state.to_path_buf(),
            key: url.clone(),
            requested_at,
            previous,
        })
    }

    pub fn fresh(&mut self) -> Option<Vec<Hit>> {
        let entry = self.previous.as_ref()?;
        let remaining = entry
            .fresh_until
            .saturating_sub(jiff::Timestamp::now().as_second());
        if (1..=300).contains(&remaining) {
            self.previous.take().map(|entry| entry.hits)
        } else {
            None
        }
    }

    pub fn write(&self, target: &Url, validators: &net::Validators, hits: &[Hit]) -> Result<()> {
        let mut cache = catalog_cache().lock().unwrap_or_else(|e| e.into_inner());
        let map_key = (self.state.clone(), self.key.as_str().to_owned());
        if let Some((prev_ts, _)) = cache.get(&map_key)
            && self.requested_at < *prev_ts
        {
            return Ok(());
        }
        let next_entry = if let Some(ttl) = validators.catalog_ttl()
            && (ttl != 0 || !validators.is_empty())
            && !hits.is_empty()
        {
            let entry = CachedCatalog {
                target: target.clone(),
                validators: validators.clone(),
                hits: hits.to_vec(),
                fresh_until: jiff::Timestamp::now()
                    .as_second()
                    .saturating_add(ttl as i64),
            };
            (serde_json::to_string(&entry)?.len() <= 2 * net::MAX_BODY).then_some(entry)
        } else {
            None
        };
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(map_key, (self.requested_at, next_entry));
        Ok(())
    }
}

pub fn request(query: &str, language: &str, region: &str) -> Result<Option<(&'static str, Url)>> {
    if let Some(url) = ietf_request(query)? {
        return Ok(Some(("ietf_docs", url)));
    }
    let words = search::terms(query);
    let has = |word| words.contains(word);
    let rfc_scope = query.split_ascii_whitespace().any(|word| {
        ["site:rfc-editor.org", "site:www.rfc-editor.org"]
            .iter()
            .any(|scope| word.eq_ignore_ascii_case(scope))
    });
    let header_syntax = has("http")
        && !has("mdn")
        && !query
            .split_ascii_whitespace()
            .any(|word| word.to_ascii_lowercase().starts_with("site:"))
        && (["syntax", "format", "formats", "grammar", "abnf"]
            .into_iter()
            .any(has)
            || ["格式", "语法"].iter().any(|term| query.contains(term)));
    if (rfc_scope || header_syntax) && http_fields(query).next().is_some() {
        return Ok(Some((
            "iana_fields_docs",
            Url::parse("https://www.iana.org/assignments/http-fields/http-fields.xml")?,
        )));
    }
    let headers = query.split_whitespace().find(|word| {
        has("http")
            && word.split_once('-').is_some_and(|(a, b)| {
                a.bytes().all(|c| c.is_ascii_alphabetic())
                    && b.bytes().all(|c| c.is_ascii_alphabetic())
                    && a.len() >= 2
                    && b.len() >= 2
            })
    });
    let javascript_topic = has("javascript")
        .then(|| {
            query
                .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '.'))
                .find(|word| {
                    word.contains('.')
                        && word.split('.').all(|part| {
                            part.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
                        })
                })
                .or_else(|| has("fetch").then_some("Window.fetch"))
        })
        .flatten();
    let host = match () {
        _ if has("mdn") || headers.is_some() || javascript_topic.is_some() => {
            let locale = match (language, region) {
                ("zh", "tw" | "hk") => "zh-TW",
                ("zh", _) => "zh-CN",
                ("pt", _) => "pt-BR",
                ("de" | "es" | "fr" | "ja" | "ko" | "ru", _) => language,
                _ => "en-US",
            };
            let topic = query
                .split_whitespace()
                .filter(|word| {
                    !matches!(
                        word.to_ascii_lowercase().as_str(),
                        "mdn" | "official" | "documentation" | "docs" | "中文" | "文档"
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            let url = Url::parse_with_params(
                "https://developer.mozilla.org/api/v1/search",
                &[
                    ("q", headers.or(javascript_topic).unwrap_or(&topic)),
                    ("locale", locale),
                ],
            )?;
            return Ok(Some(("mdn_docs", url)));
        }
        _ if has("github") && has("actions") => (
            "github_actions_docs",
            if language == "zh" {
                "https://docs.github.com/zh/actions/reference"
            } else {
                "https://docs.github.com/en/actions/reference"
            },
        ),
        _ if has("docker") && has("compose") => (
            "docker_compose_docs",
            "https://docs.docker.com/reference/compose-file/",
        ),
        _ if has("whatwg") && has("html") => (
            "whatwg_html_docs",
            "https://html.spec.whatwg.org/multipage/",
        ),
        _ if has("whatwg") && has("url") => ("whatwg_url_docs", "https://url.spec.whatwg.org/"),
        _ if has("postgresql") || has("postgres") => (
            "postgresql_docs",
            if ["index", "indexes", "indexing"].into_iter().any(has) {
                "https://www.postgresql.org/docs/current/indexes.html"
            } else {
                "https://www.postgresql.org/docs/current/index.html"
            },
        ),
        _ if has("wcag") => {
            let translations = ["translation", "translations", "中文", "翻译", "译本"]
                .into_iter()
                .any(has);
            match (wcag_version(query), translations) {
                (Some("2.2"), false) => (
                    "wcag_criteria_docs",
                    "https://www.w3.org/WAI/WCAG22/Understanding/",
                ),
                (Some("2.1"), false) => (
                    "wcag_criteria_docs",
                    "https://www.w3.org/WAI/WCAG21/Understanding/",
                ),
                _ if language == "zh" || translations => (
                    "wcag_docs",
                    "https://www.w3.org/WAI/standards-guidelines/wcag/translations/",
                ),
                _ => (
                    "wcag_docs",
                    "https://www.w3.org/WAI/standards-guidelines/wcag/",
                ),
            }
        }
        _ if has("python") => (
            "python_docs",
            if language == "zh" {
                "https://docs.python.org/zh-cn/3/py-modindex.html"
            } else {
                "https://docs.python.org/3/py-modindex.html"
            },
        ),
        _ if has("vue") => (
            "vue_docs",
            if language == "zh" {
                "https://cn.vuejs.org/llms.txt"
            } else {
                "https://vuejs.org/llms.txt"
            },
        ),
        _ if has("kubernetes") || has("k8s") => (
            "kubernetes_docs",
            if language == "zh" {
                "https://kubernetes.io/zh-cn/sitemap.xml"
            } else {
                "https://kubernetes.io/en/sitemap.xml"
            },
        ),
        _ if has("sqlite") => ("sqlite_docs", "https://sqlite.org/doclist.html"),
        _ if has("cargo") => (
            "cargo_docs",
            "https://doc.rust-lang.org/cargo/reference/index.html",
        ),
        _ if has("rust")
            && (has("std")
                || query.split_whitespace().any(|word| {
                    word.contains("::")
                        || word.chars().skip(1).any(char::is_uppercase)
                            && word.chars().any(char::is_lowercase)
                })) =>
        {
            ("rust_docs", "https://doc.rust-lang.org/std/all.html")
        }
        _ if has("git") => ("git_docs", "https://git-scm.com/docs"),
        _ => return Ok(None),
    };
    Ok(Some((host.0, Url::parse(host.1)?)))
}

fn wcag_version(query: &str) -> Option<&'static str> {
    ["2.0", "2.1", "2.2"].into_iter().find(|version| {
        query.match_indices(version).any(|(i, matched)| {
            !query[..i].ends_with(|c: char| c == '.' || c.is_ascii_digit())
                && !query[i + matched.len()..].starts_with(|c: char| c.is_ascii_digit())
        })
    })
}

pub(super) fn wcag_criterion_excerpt(url: &Url, body: &str) -> Option<Range<usize>> {
    if url.host_str() != Some("www.w3.org")
        || !["/WAI/WCAG21/Understanding/", "/WAI/WCAG22/Understanding/"]
            .iter()
            .any(|prefix| url.path().starts_with(prefix))
    {
        return None;
    }
    // ponytail: use the criterion heading emitted by W3C's Understanding pages.
    // Other layouts keep the regular passage ranker.
    let (_, section) = body.split_once("\n## Success Criterion (SC)\n")?;
    let text = section
        .split_once("\n## ")
        .map_or(section, |(criterion, _)| criterion)
        .trim();
    let excerpt = wire_slice(text, 800, 1_150).trim_end();
    let start = body.len() - section.len() + (section.len() - section.trim_start().len());
    (!excerpt.is_empty()).then_some(start..start + excerpt.len())
}

fn http_fields(query: &str) -> impl Iterator<Item = &str> {
    query
        .split_whitespace()
        .filter(|word| !word.to_ascii_lowercase().starts_with("site:"))
        .flat_map(|word| word.split(|c: char| !c.is_ascii_alphanumeric() && c != '-'))
        .filter(|word| {
            word.contains('-')
                && word.split('-').all(|part| {
                    !part.is_empty() && part.bytes().all(|ch| ch.is_ascii_alphanumeric())
                })
        })
}

fn ietf_request(query: &str) -> Result<Option<Url>> {
    let tokens = query
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    let mut visited = HashSet::new();
    let ids = tokens
        .iter()
        .enumerate()
        .filter_map(|(i, token)| {
            let lower = token.to_ascii_lowercase();
            let suffix = lower.strip_prefix("rfc")?;
            let number = if suffix.is_empty() {
                tokens.get(i + 1)?
            } else {
                suffix
            };
            let number = number
                .parse::<u32>()
                .ok()
                .filter(|n| (1..=99_999).contains(n))?;
            visited.insert(number).then(|| format!("rfc{number}"))
        })
        .take(6)
        .collect::<Vec<_>>();
    let filter = if !ids.is_empty() {
        ("name__in", ids.join(","))
    } else if let Some(end) = tokens.iter().position(|word| *word == "Protocol") {
        let title = &tokens[..=end];
        let start = title
            .iter()
            .rposition(|word| !word.starts_with(char::is_uppercase))
            .map_or(0, |index| index + 1);
        if !(2..=5).contains(&(title.len() - start)) {
            return Ok(None);
        }
        ("title__iexact", title[start..].join(" "))
    } else {
        return Ok(None);
    };
    Ok(Some(Url::parse_with_params(
        "https://datatracker.ietf.org/api/v1/doc/document/",
        &[("type", "rfc"), ("limit", "6"), (filter.0, &filter.1)],
    )?))
}

#[allow(clippy::items_after_test_module)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn technical_catalogs_rank_specific_same_origin_references() -> Result<()> {
        for (query, language, provider, raw, path) in [
            (
                "GitHub Actions 工作流语法",
                "zh",
                "github_actions_docs",
                r#"<main><a href="/zh/actions/reference/workflows-and-actions/workflow-commands">工作流命令</a><a href="/zh/actions/reference/workflows-and-actions/workflow-syntax">GitHub Actions 的工作流语法</a><a href="https://elsewhere.example.com/zh/actions/x">工作流语法</a></main>"#,
                "/zh/actions/reference/workflows-and-actions/workflow-syntax",
            ),
            (
                "Docker Compose 网络",
                "zh",
                "docker_compose_docs",
                "- [Services top-level element](/reference/compose-file/services/)\n- [Networks top-level element](/reference/compose-file/networks/): Configure Compose networks.",
                "/reference/compose-file/networks/",
            ),
            (
                "WHATWG HTML parsing HTML documents",
                "en",
                "whatwg_html_docs",
                r#"<ol class="toc"><li><a href="images.html#at">Parsing a srcset attribute</a><li><a href="parsing.html#parsing">13.2 Parsing HTML documents</a></ol>"#,
                "/multipage/parsing.html",
            ),
            (
                "WHATWG URL living standard",
                "en",
                "whatwg_url_docs",
                "<h1>URL</h1>",
                "/",
            ),
            (
                "PostgreSQL index-only scans",
                "en",
                "postgresql_docs",
                r#"<div class="toc"><a href="indexes-types.html">Index Types</a><a href="indexes-index-only-scans.html">Index-Only Scans and Covering Indexes</a></div>"#,
                "/docs/current/indexes-index-only-scans.html",
            ),
            (
                "WCAG 2.1 中文",
                "zh",
                "wcag_docs",
                r#"<main><a href="/Translations/WCAG22-zh/">WCAG 2.2 中文</a><a href="/Translations/WCAG21-zh/">WCAG 2.1 中文</a></main>"#,
                "/Translations/WCAG21-zh/",
            ),
            (
                "WCAG 2.2 Resize Text 条款要求是什么？",
                "zh",
                "wcag_criteria_docs",
                r#"<main><ul><li><a href="non-text-contrast"><span>1.4.11 </span>Non-text Contrast</a></li><li><a href="resize-text"><span>1.4.4 </span>Resize Text</a></li><li><a href="https://example.org/resize-text">Resize Text</a></li></ul></main>"#,
                "/WAI/WCAG22/Understanding/resize-text",
            ),
            (
                "WCAG 2.1 1.4.10 要求是什么？",
                "zh",
                "wcag_criteria_docs",
                r#"<main><ul><li><a href="orientation"><span>1.3.4 </span>Orientation</a></li><li><a href="reflow"><span>1.4.10 </span>Reflow</a></li></ul></main>"#,
                "/WAI/WCAG21/Understanding/reflow",
            ),
        ] {
            let (selected, url) = request(query, language, "us")?.unwrap();
            assert_eq!(selected, provider);
            let page = net::Page {
                url,
                status: 200,
                text: Some(raw.into()),
                pdf: None,
                truncated: false,
                content_type: if raw.starts_with('-') {
                    "text/markdown"
                } else {
                    "text/html"
                }
                .into(),
                retrieved_at: String::new(),
                retry_after: None,
                redirects: Vec::new(),
                validators: Default::default(),
                conditional_request: false,
            };
            let candidates = hits(provider, &page).unwrap();
            assert!(
                candidates
                    .iter()
                    .all(|(url, ..)| url.origin() == page.url.origin())
            );
            assert_eq!(
                rank(provider, query, candidates)[0].0.path(),
                path,
                "{query}"
            );
        }
        Ok(())
    }

    #[test]
    fn wcag_criterion_excerpt_keeps_original_text_and_offsets() -> Result<()> {
        let url = net::web_url("https://www.w3.org/WAI/WCAG22/Understanding/resize-text")?;
        let other = net::web_url("https://example.com/WAI/WCAG22/Understanding/resize-text")?;
        let body = "# Resize Text\n\n## Success Criterion (SC)\n\n200 percent without loss.\n\n## Intent\nText.";
        assert_eq!(
            wcag_criterion_excerpt(&url, body).map(|span| &body[span]),
            Some("200 percent without loss.")
        );
        assert!(wcag_criterion_excerpt(&other, body).is_none());
        Ok(())
    }

    #[test]
    fn static_catalog_cache_reuses_fresh_hits_and_respects_revalidation_and_no_store() -> Result<()>
    {
        use reqwest::header::{AGE, CACHE_CONTROL, ETAG, HeaderMap, HeaderValue};

        let dir = tempfile::tempdir()?;
        let url = Url::parse("https://doc.rust-lang.org/cargo/reference/index.html")?;
        let hits = vec![(
            url.join("workspaces.html")?,
            "Workspaces".into(),
            String::new(),
        )];
        let mut old = CatalogCache::open(dir.path(), &url)?;
        let mut current = CatalogCache::open(dir.path(), &url)?;
        old.requested_at = 1;
        current.requested_at = 2;
        let mut headers = HeaderMap::new();
        headers.insert(ETAG, HeaderValue::from_static("\"catalog\""));
        headers.insert(
            CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=120"),
        );
        headers.insert(AGE, HeaderValue::from_static("10"));
        let validators = net::Validators::from_headers(&headers);
        assert_eq!(validators.catalog_ttl(), Some(110));
        old.write(&url, &validators, &hits)?;
        assert_eq!(CatalogCache::open(dir.path(), &url)?.fresh().unwrap(), hits);

        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        let validated = net::Validators::from_headers(&headers);
        current.write(&url, &validated, &hits)?;
        let mut saved = CatalogCache::open(dir.path(), &url)?;
        assert!(saved.fresh().is_none());
        assert!(!saved.previous.take().unwrap().validators.is_empty());

        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        current.write(&url, &net::Validators::from_headers(&headers), &hits)?;
        old.write(&url, &validators, &hits)?;
        assert!(CatalogCache::open(dir.path(), &url)?.previous.is_none());
        Ok(())
    }

    #[test]
    fn scoped_http_research_uses_the_registered_rfc() -> Result<()> {
        let query = "HTTP `Retry-After` valid formats";
        let (provider, url) = request(query, "en", "us")?.unwrap();
        assert_eq!(provider, "iana_fields_docs");
        assert_eq!(
            request("Retry-After valid formats site:rfc-editor.org", "en", "us")?
                .unwrap()
                .0,
            provider
        );
        assert_eq!(
            request("MDN HTTP Retry-After syntax", "en", "us")?
                .unwrap()
                .0,
            "mdn_docs"
        );
        let page=net::Page {url,status:200,content_type:"application/xml".into(),
            text:Some(r#"<registry xmlns="http://www.iana.org/assignments">
                <record><value>Retry-After</value><status>permanent</status><xref type="rfc" data="rfc9110">RFC 9110</xref></record>
                <record><value>Retry-After</value><status>obsoleted</status><xref type="rfc" data="rfc1945"/></record>
                </registry>"#.into()),pdf:None,truncated:false,retrieved_at:String::new(),retry_after:None,
            redirects:vec![],validators:Default::default(),conditional_request:false};
        let ranked = rank(provider, query, hits(provider, &page).unwrap());
        assert_eq!(ranked.len(), 1);
        assert_eq!(
            ranked[0].0.as_str(),
            "https://www.rfc-editor.org/rfc/rfc9110.html"
        );
        Ok(())
    }

    #[test]
    fn rust_catalog_prefers_named_symbol_to_generic_match() -> Result<()> {
        let cell = net::web_url("https://doc.rust-lang.org/std/cell/struct.Cell.html")?;
        let once = net::web_url("https://doc.rust-lang.org/std/sync/struct.OnceLock.html")?;
        let hits = vec![
            (cell, "Cell".into(), String::new()),
            (once.clone(), "sync::OnceLock".into(), String::new()),
        ];
        let ranked = rank("rust_docs", "Rust OnceLock thread-safe cell", hits);
        assert_eq!(ranked[0].0, once);
        Ok(())
    }

    #[test]
    fn official_catalog_keeps_localized_links_and_filters_other_origins() -> Result<()> {
        let (provider, url) = request(
            "对于字符串 'NaN'，JavaScript Number.isNaN 和全局 isNaN 各返回什么？",
            "zh",
            "cn",
        )?
        .unwrap();
        assert_eq!(provider, "mdn_docs");
        assert!(
            url.query_pairs()
                .any(|(key, value)| key == "q" && value == "Number.isNaN")
        );
        assert!(request("JavaScript 语言发展史", "zh", "cn")?.is_none());
        let (provider, url) = request("MDN Fetch API 中文文档", "zh", "cn")?.unwrap();
        assert_eq!(provider, "mdn_docs");
        assert!(
            url.query_pairs()
                .any(|(key, value)| key == "locale" && value == "zh-CN")
        );
        let page = net::Page {
            url,
            status: 200,
            truncated: false,
            content_type: "application/json".into(),
            retrieved_at: String::new(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Default::default(),
            pdf: None,
            conditional_request: false,
            text: Some(
                r#"{"documents":[
                {"mdn_url":"https://example.org/docs/Fetch_API","title":"Fetch API"},
                {"mdn_url":"/zh-CN/docs/Web/API/Request","title":"Request"},
                {"mdn_url":"/zh-CN/docs/Web/API/Fetch_API","title":"Fetch API"}
            ]}"#
                .into(),
            ),
        };
        let hits = rank(
            provider,
            "MDN Fetch API Request",
            hits(provider, &page).unwrap(),
        );
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0.path(), "/zh-CN/docs/Web/API/Fetch_API");
        let (provider, url) =
            request("RFC 9309 and RFC9110 HTTP Retry-After", "en", "us")?.unwrap();
        assert_eq!(provider, "ietf_docs");
        assert!(
            url.query_pairs()
                .any(|(key, value)| key == "name__in" && value == "rfc9309,rfc9110")
        );
        let mut page = page;
        page.url = net::web_url("https://doc.rust-lang.org/cargo/reference/index.html")?;
        page.text = Some(
            r#"<main><ul><li><a href="workspaces.html">Workspaces</a></li>
            <li><a href="features.html">Features</a></li></ul></main>"#
                .into(),
        );
        let ranked = rank(
            "cargo_docs",
            "Cargo workspace lockfile",
            super::hits("cargo_docs", &page).unwrap(),
        );
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].0.path(), "/cargo/reference/workspaces.html");
        let url = net::web_url(
            "https://kubernetes.io/docs/concepts/services-networking/network-policies/",
        )?;
        let hits = vec![(url.clone(), "network policies".into(), String::new())];
        assert_eq!(
            rank("kubernetes_docs", "Kubernetes NetworkPolicy concept", hits)[0].0,
            url
        );
        Ok(())
    }
}

pub fn hits(provider: &str, page: &net::Page) -> Option<Vec<Hit>> {
    let raw = page.text.as_deref()?;
    let origin = page.url.origin();
    if provider == "iana_fields_docs" {
        let doc = roxmltree::Document::parse(raw).ok()?;
        return Some(
            doc.descendants()
                .filter(|node| node.has_tag_name("record"))
                .filter_map(|record| {
                    let field = record
                        .children()
                        .find(|node| node.has_tag_name("value"))?
                        .text()?;
                    let status = record
                        .children()
                        .find(|node| node.has_tag_name("status"))?
                        .text()?;
                    if status == "obsoleted" {
                        return None;
                    }
                    let reference = record.children().find(|node| {
                        node.has_tag_name("xref") && node.attribute("type") == Some("rfc")
                    })?;
                    let rfc = reference
                        .attribute("data")?
                        .strip_prefix("rfc")?
                        .parse::<u32>()
                        .ok()?;
                    let url =
                        net::web_url(&format!("https://www.rfc-editor.org/rfc/rfc{rfc}.html"))
                            .ok()?;
                    Some((
                        url,
                        field.to_owned(),
                        reference.text().unwrap_or_default().to_owned(),
                    ))
                })
                .collect(),
        );
    }
    if provider == "kubernetes_docs" {
        let doc = content::link_document(page).filter(|doc| doc.kind == "sitemap")?;
        return Some(
            doc.entries
                .into_iter()
                .filter_map(|entry| {
                    let slug = entry.url.path().trim_end_matches('/').rsplit('/').next()?;
                    let title = slug.replace('-', " ");
                    (entry.kind == "url"
                        && entry.url.origin() == origin
                        && entry.url.path().contains("/docs/"))
                    .then_some((entry.url, title, String::new()))
                })
                .collect(),
        );
    }
    if matches!(provider, "ietf_docs" | "mdn_docs") {
        let data: Value = serde_json::from_str(raw).ok()?;
        let rows = if provider == "ietf_docs" {
            &data["objects"]
        } else {
            &data["documents"]
        };
        return Some(
            rows.as_array()?
                .iter()
                .filter_map(|row| {
                    let (url, summary) = if provider == "ietf_docs" {
                        let number = row["rfc"]
                            .as_u64()
                            .or_else(|| row["rfc"].as_str()?.parse().ok())?;
                        (
                            net::web_url(&format!(
                                "https://www.rfc-editor.org/rfc/rfc{number}.html"
                            ))
                            .ok()?,
                            row["abstract"].as_str(),
                        )
                    } else {
                        let url = net::link(&page.url, row["mdn_url"].as_str()?)?;
                        if url.origin() != origin || !url.path().contains("/docs/") {
                            return None;
                        }
                        (url, row["summary"].as_str())
                    };
                    Some((
                        url,
                        row["title"].as_str()?.to_owned(),
                        summary.unwrap_or_default().to_owned(),
                    ))
                })
                .collect(),
        );
    }
    let markdown_prefix = match provider {
        "vue_docs" => Some("/guide/"),
        "docker_compose_docs" if page.content_type.starts_with("text/markdown") => {
            Some("/reference/compose-file/")
        }
        _ => None,
    };
    if let Some(prefix) = markdown_prefix {
        // ponytail: these indexes publish one Markdown link per item. Use a full
        // Markdown parser if they start using escaped or nested destinations.
        return Some(
            raw.lines()
                .filter_map(|line| {
                    let (title, href) = line.trim().strip_prefix("- [")?.split_once("](")?;
                    let (href, _) = href.split_once(')')?;
                    // Vue publishes the same documentation as Markdown and as HTML.
                    let url = if provider == "vue_docs" {
                        net::link(&page.url, &format!("{}.html", href.strip_suffix(".md")?))?
                    } else {
                        net::link(&page.url, href)?
                    };
                    let title = title.split(" {#").next()?.to_owned();
                    (url.origin() == origin && url.path().starts_with(prefix)).then_some((
                        url,
                        title,
                        String::new(),
                    ))
                })
                .collect(),
        );
    }
    let selector = Selector::parse(match provider {
        "python_docs" => "table.indextable a[href]",
        "cargo_docs" => "main a[href]",
        "rust_docs" => "ul.all-items a[href]",
        "git_docs" | "sqlite_docs" => "a[href]",
        "wcag_criteria_docs" => "main li a[href]",
        "github_actions_docs" | "docker_compose_docs" | "wcag_docs" => "main a[href]",
        "whatwg_html_docs" => ".toc a[href]",
        "whatwg_url_docs" => "h1",
        "postgresql_docs" => ".toc a[href]",
        _ => return None,
    })
    .ok()?;
    let doc = Html::parse_document(raw);
    Some(
        doc.select(&selector)
            .filter_map(|anchor| {
                let title = search::compact(anchor.text());
                if provider == "whatwg_url_docs" {
                    return (!title.is_empty()).then(|| (page.url.clone(), title, String::new()));
                }
                let url = net::link(&page.url, anchor.attr("href")?)?;
                let path = url.path();
                let in_catalog = match provider {
                    "python_docs" => path.contains("/library/"),
                    "cargo_docs" => path.starts_with("/cargo/reference/"),
                    "rust_docs" => path.starts_with("/std/"),
                    "git_docs" => path.starts_with("/docs/git-"),
                    "github_actions_docs" => page
                        .url
                        .path()
                        .strip_suffix("/reference")
                        .is_some_and(|prefix| {
                            path.starts_with(prefix) && path[prefix.len()..].starts_with('/')
                        }),
                    "docker_compose_docs" => path.starts_with("/reference/compose-file/"),
                    "whatwg_html_docs" => {
                        path.starts_with("/multipage/") && path.ends_with(".html")
                    }
                    "postgresql_docs" => {
                        path.starts_with("/docs/current/") && path.ends_with(".html")
                    }
                    "wcag_docs" => {
                        path.starts_with("/Translations/WCAG2") || path.starts_with("/TR/WCAG2")
                    }
                    "wcag_criteria_docs" => {
                        path.strip_prefix(page.url.path()).is_some_and(|criterion| {
                            !criterion.is_empty() && !criterion.contains('/')
                        }) && url.fragment().is_none()
                    }
                    _ => path.ends_with(".html"),
                };
                (in_catalog && url.origin() == origin && url != page.url && !title.is_empty())
                    .then_some((url, title, String::new()))
            })
            .collect(),
    )
}

pub fn rank(provider: &str, query: &str, hits: Vec<Hit>) -> Vec<Hit> {
    if provider == "iana_fields_docs" {
        return hits
            .into_iter()
            .filter(|(_, field, _)| http_fields(query).any(|word| word.eq_ignore_ascii_case(field)))
            .take(10)
            .collect();
    }
    if provider == "wcag_docs" {
        let standard =
            wcag_version(query).map(|version| format!("WCAG{}", version.replace('.', "")));
        let mut hits = hits
            .into_iter()
            .filter(|(url, _, _)| {
                standard.as_ref().is_none_or(|standard| {
                    url.path().split('/').any(|part| {
                        part == standard
                            || part
                                .strip_prefix(standard.as_str())
                                .is_some_and(|rest| rest.starts_with('-'))
                    })
                })
            })
            .collect::<Vec<_>>();
        let words = search::terms(query);
        hits.sort_by_cached_key(|(_, title, _)| {
            std::cmp::Reverse(search::terms(title).intersection(&words).count())
        });
        hits.truncate(10);
        return hits;
    }
    if provider == "wcag_criteria_docs" {
        let words = search::terms(query);
        let query_terms = query.split(|ch: char| !(ch.is_ascii_digit() || ch == '.'));
        let query_phrase = format!(" {} ", search::title_key(query));
        let mut ranked = hits
            .into_iter()
            .filter_map(|hit| {
                // ponytail: match numbered English labels in the W3C catalog. A localized
                // index can supply aliases if criterion titles need other languages.
                let (number, title) = hit.1.split_once(' ')?;
                if number.bytes().filter(|&byte| byte == b'.').count() != 2
                    || !number
                        .bytes()
                        .all(|byte| byte == b'.' || byte.is_ascii_digit())
                {
                    return None;
                }
                let exact = query_terms
                    .clone()
                    .any(|term| term.trim_matches('.') == number);
                let phrase = query_phrase.contains(&format!(" {} ", search::title_key(title)));
                let overlap = search::terms(title).intersection(&words).count();
                (exact || phrase || overlap >= 2)
                    .then_some((std::cmp::Reverse((exact, phrase, overlap)), hit))
            })
            .collect::<Vec<_>>();
        ranked.sort_by_key(|item| item.0);
        return ranked.into_iter().take(10).map(|(_, hit)| hit).collect();
    }
    let mut topic = search::terms(query);
    let rust_symbols = query
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .filter(|word| {
            provider == "rust_docs"
                && word.chars().skip(1).any(|ch| ch.is_ascii_uppercase())
                && word.bytes().any(|ch| ch.is_ascii_lowercase())
        })
        .collect::<HashSet<_>>();
    // ponytail: split ASCII identifiers for indexes that publish hyphenated page
    // names. Use a language-aware tokenizer if official catalogs broaden.
    let mut expanded = String::new();
    let mut previous = '\0';
    for ch in query.chars() {
        if previous.is_ascii_lowercase() && ch.is_ascii_uppercase() {
            expanded.push(' ');
        }
        expanded.push(ch);
        previous = ch;
    }
    topic.extend(search::terms(&expanded));
    let query_phrase = format!(" {} ", search::title_key(query));
    for ignore in [
        "api",
        "cargo",
        "concept",
        "docs",
        "git",
        "http",
        "ietf",
        "k8s",
        "kubernetes",
        "mdn",
        "python",
        "rfc",
        "rust",
        "sqlite",
        "std",
        "vue",
        "中文",
        "官方",
        "文档",
        "手册",
    ] {
        topic.remove(ignore);
    }
    let focus: &[&str] = match provider {
        "github_actions_docs" => &["github", "actions", "reference", "方中"],
        "docker_compose_docs" => &["docker", "compose", "file", "reference"],
        "whatwg_html_docs" => &["whatwg", "html", "living", "standard", "protocol"],
        "whatwg_url_docs" => &["whatwg", "living", "standard", "protocol"],
        "postgresql_docs" => &["postgresql", "postgres", "reference"],
        _ => &[],
    };
    if !focus.is_empty() {
        if let Some((subject, _)) = query.rsplit_once(" site:") {
            let subject = search::terms(subject);
            topic.retain(|word| subject.contains(word));
        }
        topic.retain(|word| !focus.contains(&word.as_str()));
    }
    let aliases: &[(&str, &str)] = match provider {
        "docker_compose_docs" => &[
            ("服务", "service"),
            ("网络", "network"),
            ("构建", "build"),
            ("数据卷", "volume"),
        ],
        "postgresql_docs" => &[
            ("索引", "index"),
            ("类型", "type"),
            ("全文搜索", "full text search"),
        ],
        _ => &[],
    };
    let translated = aliases
        .iter()
        .filter(|(word, _)| query.contains(word))
        .flat_map(|(_, label)| search::terms(label))
        .collect::<Vec<_>>();
    if !translated.is_empty() {
        topic.retain(|word| word.is_ascii());
        topic.extend(translated);
    }
    let numeric_reference = provider == "ietf_docs"
        && query.split(|ch: char| !ch.is_alphanumeric()).any(|word| {
            word.bytes()
                .last()
                .is_some_and(|last| last.is_ascii_digit())
        });
    if topic.is_empty() && !numeric_reference {
        return Vec::new();
    }
    let mut ranked = Vec::new();
    for (i, hit) in hits.into_iter().enumerate() {
        let mut label_terms = search::terms(&hit.1);
        let file = hit
            .0
            .path()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .trim_end_matches(".html");
        label_terms.extend(search::terms(file));
        let exact_symbol = file
            .split_once('.')
            .is_some_and(|(_, name)| rust_symbols.contains(name));
        let labels = label_terms
            .iter()
            .map(|term| singular(term))
            .collect::<HashSet<_>>();
        let count = topic
            .iter()
            .filter(|term| labels.contains(singular(term)))
            .count();
        if count
            >= if focus.is_empty() {
                1
            } else {
                topic.len().clamp(1, 2)
            }
            || numeric_reference
            || provider == "whatwg_url_docs" && topic.contains("url")
        {
            let title = search::title_key(&hit.1);
            let phrase = title.contains(' ') && query_phrase.contains(&format!(" {title} "));
            let extra = label_terms.len().saturating_sub(count);
            ranked.push((
                std::cmp::Reverse((exact_symbol, phrase, count)),
                extra,
                i,
                hit,
            ));
        }
    }
    ranked.sort_by_key(|item| (item.0, item.1, item.2));
    let mut visited = HashSet::new();
    ranked
        .into_iter()
        .filter_map(|(_, _, _, hit)| visited.insert(hit.0.clone()).then_some(hit))
        .take(10)
        .collect()
}

fn singular(term: &str) -> &str {
    if term.len() > 4 && term.bytes().all(|ch| ch.is_ascii_alphabetic()) && !term.ends_with("ss") {
        term.strip_suffix("ies")
            .or_else(|| term.strip_suffix(['s', 'y']))
            .unwrap_or(term)
    } else {
        term
    }
}
