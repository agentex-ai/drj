use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, ops::Range};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Args {
    pub request: String,
}

fn trim(text: &str) -> &str {
    text.trim_matches(|ch: char| ch.is_whitespace() || ",，、。:：;；".contains(ch))
}

fn mentions(text: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| text.contains(phrase))
}

fn number(text: &str) -> Option<u64> {
    if let Ok(value) = text.parse() {
        return Some(value);
    }
    let digit = |word: &str| match word {
        "零" => Some(0),
        "一" => Some(1),
        "二" | "两" => Some(2),
        "三" => Some(3),
        "四" => Some(4),
        "五" => Some(5),
        "六" => Some(6),
        "七" => Some(7),
        "八" => Some(8),
        "九" => Some(9),
        _ => None,
    };
    if let Some((a, b)) = text.split_once('十') {
        Some(
            digit(if a.is_empty() { "一" } else { a })? * 10
                + if b.is_empty() { 0 } else { digit(b)? },
        )
    } else if text == "一百" {
        Some(100)
    } else {
        digit(text)
    }
}

fn seconds(text: &str) -> Result<Option<(Range<usize>, u64)>> {
    let lower = text.to_ascii_lowercase();
    let mut found = None;
    for (offset, unit) in lower.match_indices(|ch| matches!(ch, '秒' | 's')) {
        let suffix = &lower[offset..];
        let (unit, after) = if unit == "秒" {
            let unit = if suffix.starts_with("秒钟") {
                "秒钟"
            } else {
                "秒"
            };
            (unit, suffix.strip_prefix(unit).unwrap())
        } else if let Some(after) = suffix
            .strip_prefix("seconds")
            .or_else(|| suffix.strip_prefix("second"))
        {
            (&suffix[..suffix.len() - after.len()], after)
        } else {
            continue;
        };
        if unit.starts_with('s') && after.starts_with(char::is_alphanumeric) {
            continue;
        }
        let before = lower[..offset].trim_end();
        let start = before
            .rfind(|ch: char| !ch.is_ascii_digit() && !"零一二两三四五六七八九十百".contains(ch))
            .map_or(0, |last| {
                last + before[last..].chars().next().unwrap().len_utf8()
            });
        let prefix = before[..start].trim_end();
        let cue = [
            "within",
            "in",
            "at most",
            "up to",
            "不超过",
            "用",
            "在",
            "限时",
            "最多",
            "至多",
        ]
        .into_iter()
        .find(|cue| {
            prefix.strip_suffix(cue).is_some_and(|rest| {
                !cue.is_ascii()
                    || rest
                        .chars()
                        .next_back()
                        .is_none_or(|ch| !ch.is_alphanumeric())
            })
        });
        if cue.is_none() && !after.starts_with('内') {
            continue;
        }
        ensure!(
            !prefix.ends_with(['.', '-']),
            "invalid_arguments: specify the time limit as whole positive seconds"
        );
        let count = number(&before[start..])
            .context("invalid_arguments: specify one time limit in whole seconds")?;
        ensure!(
            (1..=crate::crawl::MAX_TIMEOUT_MS / 1_000).contains(&count),
            "invalid_arguments: time limit must be 1 to 90 seconds"
        );
        ensure!(
            found.is_none(),
            "invalid_arguments: specify just one time limit"
        );
        let length = unit.len() + usize::from(after.starts_with('内')) * '内'.len_utf8();
        found = Some((
            cue.map_or(start, |cue| prefix.len() - cue.len())..offset + length,
            count * 1000,
        ));
    }
    Ok(found)
}

fn pieces(text: &str) -> Result<(String, Vec<&str>, Vec<&str>)> {
    let mut command = String::new();
    let mut quotes = Vec::new();
    let mut urls = Vec::new();
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        if let Some(end) = match ch {
            '“' => Some('”'),
            '"' => Some('"'),
            '`' => Some('`'),
            _ => None,
        } {
            let (literal, after) = rest[ch.len_utf8()..]
                .split_once(end)
                .context("invalid_arguments: close the quotation in the request")?;
            let literal = literal.trim();
            if literal.starts_with("https://") || literal.starts_with("http://") {
                urls.push(literal);
            } else if !literal.is_empty() {
                quotes.push(literal);
            }
            command.push(' ');
            rest = after;
        } else if rest.starts_with("https://") || rest.starts_with("http://") {
            let end = rest
                .find(|c: char| c.is_whitespace() || "<>\"`，。；、！？）】”".contains(c))
                .unwrap_or(rest.len());
            urls.push(rest[..end].trim_end_matches(['.', ',', ';']));
            command.push(' ');
            rest = &rest[end..];
        } else {
            command.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    let mut unique = std::collections::HashSet::new();
    urls.retain(|url| unique.insert(*url));
    for url in &urls {
        crate::web_url(url).context("invalid_arguments: use a public HTTP or HTTPS URL")?;
    }
    Ok((command, urls, quotes))
}

fn quantity(text: &str) -> Result<Option<(&'static str, u64, usize)>> {
    let amount = text.strip_prefix('$').unwrap_or(text);
    let end = amount
        .char_indices()
        .find_map(|(i, ch)| {
            let decimal = ch == '.' && amount.as_bytes().get(i + 1).is_some_and(u8::is_ascii_digit);
            (!ch.is_ascii_digit() && !decimal && !"零一二两三四五六七八九十百".contains(ch))
                .then_some(i)
        })
        .unwrap_or(amount.len());
    let raw = &amount[..end];
    let tail = amount[end..].trim_start();
    let unit = [
        ("pages", "max_pages"),
        ("page", "max_pages"),
        ("页", "max_pages"),
        ("levels", "max_depth"),
        ("level", "max_depth"),
        ("层", "max_depth"),
        ("results", "limit"),
        ("result", "limit"),
        ("条结果", "limit"),
        ("sources", "max_sources"),
        ("source", "max_sources"),
        ("个来源", "max_sources"),
        ("tokens", "max_tokens"),
        ("token", "max_tokens"),
        ("us dollars", "max_cost_microusd"),
        ("usd", "max_cost_microusd"),
        ("美元", "max_cost_microusd"),
    ]
    .into_iter()
    .find(|(unit, _)| {
        tail.strip_prefix(unit).is_some_and(|rest| {
            !unit.is_ascii() || !rest.starts_with(|ch: char| ch.is_ascii_alphanumeric())
        })
    });
    let (unit, key) = if text.starts_with('$') {
        ensure!(
            !amount[end..].starts_with(|ch: char| ch.is_ascii_alphanumeric()),
            "invalid_arguments: use a dollar amount without abbreviations"
        );
        unit.filter(|(_, key)| *key == "max_cost_microusd")
            .unwrap_or(("", "max_cost_microusd"))
    } else if let Some(unit) = unit {
        unit
    } else {
        return Ok(None);
    };
    let value = if key == "max_cost_microusd" {
        let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
        ensure!(
            fraction.len() <= 6 && fraction.bytes().all(|byte| byte.is_ascii_digit()),
            "invalid_arguments: use dollars with at most six decimal places"
        );
        let fraction = fraction.parse::<u64>().unwrap_or(0) * 10_u64.pow(6 - fraction.len() as u32);
        number(whole)
            .and_then(|whole| whole.checked_mul(1_000_000))
            .and_then(|whole| whole.checked_add(fraction))
    } else {
        number(raw)
    }
    .context("invalid_arguments: use a non-negative numeric limit")?;
    Ok(Some((key, value, text.len() - tail.len() + unit.len())))
}

fn restrictions(command: &mut String) -> Result<BTreeMap<&'static str, Value>> {
    let lower = command.to_ascii_lowercase();
    let mut spans = Vec::new();
    let mut limits = BTreeMap::new();
    for (kind, markers) in [
        (
            "quantity",
            &[
                "最多",
                "最多返回",
                "至多",
                "不超过",
                "at most ",
                "up to ",
                "no more than ",
                "budget ",
                "预算",
            ][..],
        ),
        (
            "source_domain",
            &["只查", "仅查", "只限域名", "only on ", "site:"][..],
        ),
        (
            "max_cost_microusd",
            &[
                "不花钱",
                "不要付费",
                "不付费",
                "zero cost",
                "no paid services",
            ][..],
        ),
    ] {
        for marker in markers {
            for (start, _) in lower.match_indices(marker) {
                let after = &lower[start + marker.len()..];
                if marker.is_ascii()
                    && (lower[..start].ends_with(|ch: char| ch.is_ascii_alphanumeric())
                        || kind == "max_cost_microusd"
                            && after.starts_with(|ch: char| ch.is_ascii_alphanumeric()))
                {
                    continue;
                }
                let rest = after.trim_start();
                let (key, value, end) = match kind {
                    "quantity" => {
                        let Some((key, count, consumed)) = quantity(rest)? else {
                            continue;
                        };
                        (key, json!(count), lower.len() - rest.len() + consumed)
                    }
                    "source_domain" => {
                        let end = rest
                            .find(|ch: char| ch.is_whitespace() || ",，、。;；!?！？".contains(ch))
                            .unwrap_or(rest.len());
                        let domain = crate::net::source_domain(&rest[..end])?;
                        (kind, json!(domain), lower.len() - rest.len() + end)
                    }
                    _ => (kind, json!(0), start + marker.len()),
                };
                ensure!(
                    limits.insert(key, value).is_none(),
                    "invalid_arguments: specify each limit only once"
                );
                spans.push(start..end);
            }
        }
    }
    spans.sort_unstable_by_key(|span| span.start);
    ensure!(
        spans.windows(2).all(|pair| pair[0].end <= pair[1].start),
        "invalid_arguments: separate limits with punctuation"
    );
    for span in spans.into_iter().rev() {
        command.replace_range(span, " ");
    }
    Ok(limits)
}

pub(crate) fn parse(text: &str) -> Result<(&'static str, Value)> {
    let text = text.trim();
    ensure!(
        !text.is_empty() && text.chars().count() <= 1600 && !text.chars().any(char::is_control),
        "invalid_arguments: write one requirement in up to 1600 characters"
    );
    let (mut command, urls, quotes) = pieces(text)?;
    let timeout = seconds(&command)?;
    if let Some((span, _)) = &timeout {
        command.replace_range(span.clone(), " ");
    }
    let limits = restrictions(&mut command)?;
    let mut request = trim(&command);
    while let Some(rest) = ["请帮我", "帮我", "请", "please "]
        .into_iter()
        .find_map(|prefix| {
            request
                .get(..prefix.len())
                .filter(|beginning| beginning.eq_ignore_ascii_case(prefix))
                .map(|_| &request[prefix.len()..])
        })
    {
        request = trim(rest);
    }
    let lower = request.to_ascii_lowercase();
    ensure!(
        !mentions(
            &lower,
            &[
                "不要爬",
                "不要下载",
                "不许",
                "do not ",
                "don't ",
                "without ",
                "禁止",
                "只读第",
                "only page",
                "不超过",
                "最多",
                "至多",
                "at most ",
                "up to ",
                "no more than ",
                "分钟内",
                " minutes",
                " milliseconds",
                "毫秒",
                "美元",
                " token",
                "付费",
                "不花钱",
                "预算",
                "budget ",
                "zero cost",
                "site:",
                "只限域名"
            ]
        ),
        "invalid_arguments: the sentence includes a restriction this entry point cannot apply"
    );
    let started = |prefixes: &[&str]| {
        prefixes
            .iter()
            .any(|prefix| lower.starts_with(prefix) || lower == prefix.trim_end())
    };
    let select = |name: &'static str, mut args: Value| -> Result<(&'static str, Value)> {
        let mut budget = serde_json::Map::new();
        for (&key, value) in &limits {
            match (name, key, args["action"].as_str()) {
                ("web_crawl", "max_pages" | "max_depth", Some("start"))
                | ("web_search", "limit" | "source_domain", _)
                | ("web_research", "max_sources" | "source_domain", None | Some("start")) => {
                    if key == "source_domain" && args[key] == "rfc-editor.org" {
                        let url = crate::web_url(&format!("https://{}/", value.as_str().unwrap()))?;
                        ensure!(
                            crate::net::in_domain(&url, Some("rfc-editor.org")),
                            "invalid_arguments: the source domain conflicts with the RFC original"
                        );
                    }
                    args[key] = value.clone();
                }
                (
                    "web_search" | "web_read" | "web_research" | "web_crawl",
                    "max_cost_microusd" | "max_tokens",
                    _,
                ) => {
                    budget.insert(key.into(), value.clone());
                }
                _ => bail!("invalid_arguments: {key} does not apply to this request"),
            }
        }
        if !budget.is_empty() {
            args["host_budget"] = Value::Object(budget);
        }
        Ok((name, args))
    };
    let ids: Vec<_> = request
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| {
            matches!(word.len(), 32 | 64) && word.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .collect();
    let one_url = || -> Result<&str> {
        ensure!(
            urls.len() == 1,
            "invalid_arguments: give exactly one public URL for this request"
        );
        Ok(urls[0])
    };
    if let Some(action) = match lower.as_str() {
        "查看运行状态" | "查询运行状态" | "show runtime status" => Some("runtime"),
        "查看宿主调用" | "查询宿主调用" | "show host calls" => Some("trace"),
        _ => None,
    } {
        ensure!(
            timeout.is_none() && urls.is_empty() && quotes.is_empty(),
            "invalid_arguments: runtime status and host calls take no URL, quotation or time limit"
        );
        return select("web_monitor", json!({"action":action}));
    }
    let mut pick = None;
    let crawl_failures = started(&["查看爬取失败", "查询爬取失败", "show crawl failures "]);
    let job_action = [
        ("查看爬取失败", "failures"),
        ("查询爬取失败", "failures"),
        ("show crawl failures ", "failures"),
        ("查询", "status"),
        ("查看", "status"),
        ("继续", "resume"),
        ("恢复", "resume"),
        ("暂停", "pause"),
        ("取消", "cancel"),
        ("status ", "status"),
        ("resume ", "resume"),
        ("pause ", "pause"),
        ("cancel ", "cancel"),
    ]
    .into_iter()
    .find(|(prefix, _)| lower.starts_with(prefix));
    if let Some((_, action)) = job_action
        && (crawl_failures || ids.iter().any(|id| id.len() == 32))
    {
        ensure!(
            ids.len() == 1 && ids[0].len() == 32 && urls.is_empty() && quotes.is_empty(),
            "invalid_arguments: give one saved research or crawl job ID"
        );
        let research = mentions(&lower, &["研究", "research"]);
        let crawl = mentions(&lower, &["爬取", "采集", "crawl"]);
        ensure!(
            research != crawl,
            "invalid_arguments: say whether this is a research or crawl job"
        );
        let mut args = json!({"action":action,"job_id":ids[0]});
        if let Some((_, ms)) = timeout {
            ensure!(
                crawl && action == "resume",
                "invalid_arguments: a time limit applies only when resuming a crawl job"
            );
            args["timeout_ms"] = json!(ms);
        }
        return select(
            if research {
                "web_research"
            } else {
                "web_crawl"
            },
            args,
        );
    }
    if started(&["核对引文", "核对引用", "verify quote"]) {
        ensure!(
            timeout.is_none()
                && urls.is_empty()
                && (1..=6).contains(&ids.len())
                && ids.iter().all(|id| id.len() == 64)
                && quotes.len() == 1,
            "invalid_arguments: give snapshot IDs and one quoted passage to verify"
        );
        return select(
            "web_evidence",
            json!({"action":"verify","source_ids":ids,"quote":quotes[0]}),
        );
    }
    if started(&["在证据中查找", "在证据里查找", "find in evidence"]) {
        ensure!(
            timeout.is_none()
                && urls.is_empty()
                && ids.len() == 1
                && ids[0].len() == 64
                && quotes.len() == 1,
            "invalid_arguments: give one snapshot ID and one quoted topic to find"
        );
        return select(
            "web_evidence",
            json!({"action":"find","source_id":ids[0],"topic":quotes[0]}),
        );
    }
    if started(&["比较证据", "对照证据", "compare evidence"]) {
        ensure!(
            timeout.is_none()
                && urls.is_empty()
                && (2..=6).contains(&ids.len())
                && ids.iter().all(|id| id.len() == 64)
                && quotes.len() == 1,
            "invalid_arguments: give at least two snapshot IDs and one quoted topic"
        );
        return select(
            "web_evidence",
            json!({"action":"compare","source_ids":ids,"topic":quotes[0]}),
        );
    }
    if started(&["读取证据", "查看证据", "read evidence"]) {
        ensure!(
            timeout.is_none() && urls.is_empty() && ids.len() == 1 && ids[0].len() == 64,
            "invalid_arguments: give one saved snapshot ID"
        );
        return select("web_evidence", json!({"source_id":ids[0]}));
    }
    let incremental = started(&["增量爬取", "incremental crawl "]);
    let url_action = if started(&["下载", "download "]) {
        Some(("web_fetch", json!({"download":true})))
    } else if started(&["查看监控状态", "查询监控状态", "show monitor status "]) {
        Some(("web_monitor", json!({"action":"status"})))
    } else if started(&[
        "监控",
        "检查变化",
        "检查页面变化",
        "monitor ",
        "check changes ",
    ]) {
        Some(("web_monitor", json!({"action":"check"})))
    } else if started(&[
        "发现订阅",
        "查找订阅",
        "发现站点地图",
        "读取订阅",
        "列出订阅",
        "discover ",
        "list feed ",
    ]) {
        Some(("web_discover", json!({})))
    } else if incremental || started(&["爬取", "采集站点", "crawl "]) {
        let mode = if mentions(&lower, &["站点地图", "sitemap"]) {
            "sitemap"
        } else if mentions(&lower, &["订阅", "feed"]) {
            "feed"
        } else {
            "recursive"
        };
        Some(("web_crawl", json!({"action":"start","mode":mode})))
    } else if started(&["阅读", "读取", "读", "打开", "read ", "open "])
        || request.is_empty() && !urls.is_empty()
    {
        Some(("web_read", json!({})))
    } else {
        None
    };
    if let Some((name, mut args)) = url_action {
        if let Some((_, ms)) = timeout {
            ensure!(
                name == "web_crawl",
                "invalid_arguments: a time limit applies to crawl or research"
            );
            args["timeout_ms"] = json!(ms);
        }
        if incremental {
            ensure!(
                ids.len() == 1 && ids[0].len() == 32,
                "invalid_arguments: give one completed crawl job ID as the baseline"
            );
            args["baseline_job_id"] = json!(ids[0].to_ascii_lowercase());
        }
        args["url"] = json!(one_url()?);
        return select(name, args);
    }
    for (prefix, is_research) in [
        ("开始研究", true),
        ("研究", true),
        ("research ", true),
        ("查证", true),
        ("查一下", false),
        ("查找", false),
        ("搜索", false),
        ("检索", false),
        ("search for ", false),
        ("search ", false),
        ("find ", false),
        ("找", false),
    ] {
        if let Some(rest) = lower
            .strip_prefix(prefix)
            .or_else(|| (lower == prefix.trim_end()).then_some(""))
        {
            pick = Some((
                trim(&request[request.len() - rest.len()..]),
                is_research,
                prefix == "开始研究",
            ));
            break;
        }
    }
    let question = text.ends_with(['?', '？'])
        && mentions(
            &lower,
            &["什么", "哪些", "如何", "怎么", "what ", "how ", "why "],
        );
    let (topic, explicit_research, background) = pick.or_else(|| question.then_some((request,true,false)))
        .or_else(|| limits.contains_key("source_domain").then_some((
            trim(request.strip_prefix("上的").or_else(|| request.strip_prefix("的")).unwrap_or(request)),
            false, false,
        )))
        .context("invalid_arguments: start with a request to search, read, research, or verify public sources")?;
    let official_rfc = mentions(&lower, &["rfc 原文", "rfc原文", "official rfc"]);
    let exhaustive = mentions(
        &lower,
        &[
            "查完所有候选",
            "检查所有候选",
            "查完候选",
            "check every candidate",
            "all discovered sources",
        ],
    );
    let trace = mentions(&lower, &["来源耗时", "逐个来源的耗时", "source timings"]);
    if explicit_research
        || limits.contains_key("max_sources")
        || timeout.is_some()
        || !urls.is_empty()
        || official_rfc
        || exhaustive
        || trace
        || mentions(
            &lower,
            &[
                "给我出处",
                "给我原文",
                "附上引用",
                "with citations",
                "cite the",
            ],
        )
    {
        ensure!(
            quotes.len() <= 1,
            "invalid_arguments: quote one research question"
        );
        let mut topic = quotes.first().copied().unwrap_or(topic).to_owned();
        for suffix in [
            "给我 RFC 原文",
            "给我RFC原文",
            "给我出处",
            "并给出引用",
            "附上引用",
            "查完所有候选",
            "检查所有候选",
            "给出来源耗时",
            "并列出来源耗时",
        ] {
            if let Some(stem) = topic.strip_suffix(suffix) {
                topic = trim(stem).to_owned();
            }
        }
        let mut args = json!({"query":trim(&topic),"exhaustive":exhaustive,"trace":trace});
        if let Some((_, ms)) = timeout {
            ensure!(
                ms <= crate::research::MAX_TIMEOUT_MS,
                "invalid_arguments: research time limit must be 1 to 34 seconds"
            );
            args["timeout_ms"] = json!(ms);
        }
        if !urls.is_empty() {
            args["urls"] = json!(urls);
        }
        if official_rfc {
            args["source_domain"] = json!("rfc-editor.org");
        }
        if background {
            args["action"] = json!("start");
        }
        return select("web_research", args);
    }
    if quotes.len() > 1 || !ids.is_empty() {
        bail!("invalid_arguments: give one search topic");
    }
    let (category, topic) = [
        ("新闻", "news"),
        ("论文", "academic"),
        ("图片", "images"),
        ("视频", "videos"),
        ("公开讨论", "social"),
    ]
    .into_iter()
    .find_map(|(prefix, category)| {
        topic
            .strip_prefix(prefix)
            .map(|rest| (category, trim(rest)))
    })
    .unwrap_or(("web", topic));
    select(
        "web_search",
        json!({"query":quotes.first().copied().unwrap_or(topic),"category":category}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_use_real_arguments_and_carry_the_users_limits() -> Result<()> {
        let (op, args) = parse("用十秒查一下 Retry-After 有哪些合法格式，给我 RFC 原文")?;
        assert_eq!(op, "web_research");
        assert_eq!(args["query"], "Retry-After 有哪些合法格式");
        assert_eq!(args["timeout_ms"], 10000);
        assert_eq!(args["source_domain"], "rfc-editor.org");
        let (_, args) = parse(
            "Within 12 seconds research \"Cargo workspaces\" at https://doc.rust-lang.org/cargo/reference/workspaces.html",
        )?;
        assert_eq!(args["timeout_ms"], 12000);
        assert_eq!(args["urls"].as_array().unwrap().len(), 1);
        assert!(parse("用0秒查一下 Cargo 有什么用").is_err());
        assert!(parse("读取 http://127.0.0.1/private").is_err());
        assert!(parse("不要下载 https://example.org/doc.pdf").is_err());
        assert_eq!(
            parse("不超过十秒查一下 Retry-After")?.1["timeout_ms"],
            10000
        );
        assert_eq!(parse("Retry-After 有哪些合法格式？")?.0, "web_research");
        assert_eq!(
            parse("爬取 https://example.org/ 最多三页")?.1["max_pages"],
            3
        );
        let id = "1234567890abcdef1234567890abcdef";
        let (_, args) = parse(&format!(
            "限时六十秒增量爬取 https://example.org/，最多两层，基线任务 {id}"
        ))?;
        assert_eq!(args["timeout_ms"], 60_000);
        assert_eq!(args["max_depth"], 2);
        assert_eq!(args["baseline_job_id"], id);
        assert_eq!(
            parse(&format!("查看爬取失败 {id}"))?.1["action"],
            "failures"
        );
        assert_eq!(parse("查看运行状态")?.1["action"], "runtime");
        let snapshot = "ab".repeat(32);
        assert_eq!(
            parse(&format!("在证据中查找“shared lockfile” {snapshot}"))?.1,
            json!({"action":"find","source_id":snapshot,"topic":"shared lockfile"})
        );
        assert!(parse("限时六十秒研究 Cargo").is_err());
        assert!(parse("增量爬取 https://example.org/").is_err());
        let (op, args) =
            parse("研究“Cargo workspaces”，只查 doc.rust-lang.org，最多两个来源，不花钱")?;
        assert_eq!(op, "web_research");
        assert_eq!(args["source_domain"], "doc.rust-lang.org");
        assert_eq!(args["max_sources"], 2);
        assert_eq!(args["host_budget"]["max_cost_microusd"], 0);
        let (op, args) = parse(
            "Search for \"three pages at most\" only on docs.python.org, at most 4 results, at most $0.01, at most 125 tokens",
        )?;
        assert_eq!(op, "web_search");
        assert_eq!(args["query"], "three pages at most");
        assert_eq!(args["source_domain"], "docs.python.org");
        assert_eq!(args["limit"], 4);
        assert_eq!(
            args["host_budget"],
            json!({"max_cost_microusd":10000,"max_tokens":125})
        );
        assert!(parse("搜索 Cargo，最多三页").is_err());
        assert!(parse("搜索 Cargo，最多三条结果，至多四条结果").is_err());
        assert!(parse("搜索 Cargo，最多 0.0000001 美元").is_err());
        assert!(parse("研究 Cargo，给我 RFC 原文，只查 rfc-editor.org.example.com").is_err());
        Ok(())
    }
}
