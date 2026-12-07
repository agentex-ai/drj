use crate::{Engine, argument, search, site, store, wire_slice};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    ops::Range,
};

mod facts;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    source_id: String,
    offset: Option<usize>,
    quote: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindArgs {
    source_id: String,
    topic: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyArgs {
    source_ids: Vec<String>,
    quote: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompareArgs {
    source_ids: Vec<String>,
    topic: String,
    #[serde(default)]
    values: Vec<String>,
    normalization: Option<Normalization>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckArgs {
    source_ids: Vec<String>,
    topic: String,
    expected: String,
    #[serde(default)]
    alternatives: Vec<String>,
    normalization: Normalization,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Normalization {
    kind: facts::Kind,
    #[serde(default)]
    context: Vec<String>,
}

impl Engine {
    pub(super) fn evidence(&self, mut args: Value) -> Result<Value> {
        let action = args.as_object_mut().and_then(|args| args.remove("action"));
        match action.as_ref().map(Value::as_str) {
            Some(Some("find")) => self.find(argument(args)?),
            Some(Some("verify")) => self.verify(args),
            Some(Some("check")) => self.check(argument(args)?),
            Some(Some("compare")) => self.compare(args),
            Some(Some("read")) | None => {
                let args: ReadArgs = argument(args)?;
                store::evidence(
                    &self.state,
                    &args.source_id,
                    args.offset,
                    args.quote.as_deref(),
                )
            }
            _ => anyhow::bail!(
                "invalid_arguments: action must be read, find, verify, check or compare"
            ),
        }
    }

    fn find(&self, args: FindArgs) -> Result<Value> {
        let (topic, terms) = checked_topic(&args.topic)?;
        let Some(source) = store::load(&store::open(&self.state)?, &args.source_id)? else {
            return Ok(missing_source(&args.source_id, None));
        };
        let mut result = source_reference(&args.source_id, &source);
        result["topic"] = json!(topic);
        if result["representation"] == "http_source" {
            result["status"] = json!("unavailable");
            result["reason"] = json!("requires_readable_snapshot");
            return Ok(result);
        }
        let spans = passages(&source.body, &terms, &[], 5);
        result["status"] = json!(if source.is_truncated() {
            "partial"
        } else if spans.is_empty() {
            "empty"
        } else {
            "ok"
        });
        result["passages"] = json!(spans.into_iter().map(|span| {
            let mut passage = json!({"text_span":&source.body[span.clone()],"start_offset":span.start,"end_offset":span.end});
            if let Some(location) = store::pdf_location(&source.metadata, span) {
                passage["pdf_location"] = location;
            }
            passage
        }).collect::<Vec<_>>());
        Ok(result)
    }

    pub(super) fn verify(&self, args: Value) -> Result<Value> {
        let args: VerifyArgs = argument(args)?;
        let ids = source_ids(args.source_ids, 1)?;
        store::validate_quote(&args.quote)?;
        let db = store::open(&self.state)?;
        let mut matches = 0;
        let mut uncertain = 0;
        let mut domains = HashSet::new();
        let mut results = Vec::with_capacity(ids.len());
        for id in &ids {
            let source = match store::load(&db, id) {
                Ok(Some(source)) => source,
                other => {
                    results.push(missing_source(id, other.err()));
                    uncertain += 1;
                    continue;
                }
            };
            let mut result = source_reference(id, &source);
            if let Some(start) = source.body.find(&args.quote) {
                matches += 1;
                if let Some(url) = source.metadata["citation_url"]
                    .as_str()
                    .and_then(|url| crate::web_url(url).ok())
                {
                    domains.insert(site(&url));
                }
                result["status"] = json!("match");
                result["start_offset"] = json!(start);
                result["end_offset"] = json!(start + args.quote.len());
                if let Some(location) =
                    store::pdf_location(&source.metadata, start..start + args.quote.len())
                {
                    result["pdf_location"] = location;
                }
            } else if source.is_truncated() {
                uncertain += 1;
                result["status"] = json!("incomplete_snapshot");
            } else {
                result["status"] = json!("not_found");
            }
            results.push(result);
        }
        let verdict = if matches > 0 {
            "quote_found"
        } else if uncertain > 0 {
            "insufficient_evidence"
        } else {
            "quote_not_found"
        };
        Ok(
            json!({"status":if uncertain == ids.len() {"unavailable"} else if uncertain > 0 {"partial"} else {"ok"},
            "verification":"exact_quote","verdict":verdict,"quote":args.quote,
            "matching_sources":matches,"matching_site_count":domains.len(),"sources":results}),
        )
    }

    pub(super) fn compare(&self, args: Value) -> Result<Value> {
        self.compare_values(argument(args)?, 2)
    }

    fn check(&self, args: CheckArgs) -> Result<Value> {
        let values = std::iter::once(args.expected)
            .chain(args.alternatives)
            .collect();
        let mut result = self.compare_values(
            CompareArgs {
                source_ids: args.source_ids,
                topic: args.topic,
                values,
                normalization: Some(args.normalization),
            },
            1,
        )?;
        let candidates = result["fact_comparison"]["candidates"]
            .as_array()
            .context("missing_fact_candidates")?;
        let expected = &candidates[0];
        let mut supported = 0;
        let mut contradicted = 0;
        let mut ambiguous = 0;
        let sources = result["sources"]
            .as_array()
            .context("missing_fact_sources")?;
        for source in sources {
            match source["fact_status"].as_str() {
                Some("observed") => {
                    let index = source["fact_observations"][0]["candidate_index"]
                        .as_u64()
                        .context("missing_fact_observation")?
                        as usize
                        - 1;
                    if candidates[index]["normalized_value"] == expected["normalized_value"] {
                        supported += 1;
                    } else {
                        contradicted += 1;
                    }
                }
                Some("multiple_values") => ambiguous += 1,
                _ => {}
            }
        }
        let verdict = if supported > 0 && contradicted > 0 {
            "conflicting"
        } else if ambiguous > 0 {
            "ambiguous"
        } else if supported == sources.len() {
            "supported"
        } else if contradicted == sources.len() {
            "contradicted"
        } else {
            "insufficient_evidence"
        };
        let check = json!({"verdict":verdict,"expected":expected,"supporting_sources":supported,
            "contradicting_sources":contradicted,"ambiguous_sources":ambiguous,
            "sources_without_observation":sources.len()-supported-contradicted-ambiguous});
        result["fact_check"] = check;
        Ok(result)
    }

    fn compare_values(&self, args: CompareArgs, minimum: usize) -> Result<Value> {
        let ids = source_ids(args.source_ids, minimum)?;
        let (topic, terms) = checked_topic(&args.topic)?;
        ensure!(
            args.values.len() <= 8,
            "invalid_arguments: at most 8 literal values"
        );
        let mut values_seen = HashSet::new();
        let values = args
            .values
            .iter()
            .map(|value| value.trim())
            .map(|value| {
                ensure!(
                    !value.is_empty()
                        && value.chars().count() <= 100
                        && !value.chars().any(char::is_control)
                        && values_seen.insert(value),
                    "invalid_arguments: values must be distinct and contain 1–100 characters"
                );
                Ok(value)
            })
            .collect::<Result<Vec<_>>>()?;
        let mut context = Vec::new();
        let normalized = if let Some(spec) = &args.normalization {
            ensure!(
                !values.is_empty() && spec.context.len() <= 4,
                "invalid_arguments: normalization requires values and supports at most four context qualifiers"
            );
            for qualifier in &spec.context {
                let qualifier = qualifier.trim();
                ensure!(
                    !qualifier.is_empty()
                        && qualifier.chars().count() <= 100
                        && !qualifier.chars().any(char::is_control),
                    "invalid_arguments: context qualifier must contain 1–100 characters"
                );
                context.push(qualifier);
            }
            Some(
                values
                    .iter()
                    .map(|value| {
                        spec.kind.normalize(value).ok_or_else(|| {
                            anyhow::anyhow!(
                                "invalid_arguments: unsupported candidate for {}",
                                spec.kind.unit()
                            )
                        })
                    })
                    .collect::<Result<Vec<_>>>()?,
            )
        } else {
            None
        };
        let db = store::open(&self.state)?;
        let mut results = Vec::new();
        let mut observed_counts = vec![0; values.len()];
        let mut readable = 0;
        let mut comparable = 0;
        let mut fact_sources = 0;
        let mut ambiguous = false;
        let mut distinct = HashSet::new();
        for id in &ids {
            let source = match store::load(&db, id) {
                Ok(Some(source)) => source,
                other => {
                    results.push(missing_source(id, other.err()));
                    continue;
                }
            };
            let mut result = source_reference(id, &source);
            if source.metadata["representation"] == "http_source" {
                result["status"] = json!("unavailable");
                result["reason"] = json!("readable_snapshot_required");
                results.push(result);
                continue;
            }
            let mut passages = if normalized.is_some() {
                qualified_passages(&source.body, &terms, &values, &context, usize::MAX)
            } else {
                passages(&source.body, &terms, &values, 2)
            };
            if let Some(normalized) = &normalized {
                let mut observations = vec![None; values.len()];
                let version = args
                    .normalization
                    .as_ref()
                    .is_some_and(|spec| matches!(spec.kind, facts::Kind::Version));
                for span in &passages {
                    let text = &source.body[span.clone()];
                    let hidden = link_destinations(text);
                    for (index, value) in values.iter().enumerate() {
                        if observations[index].is_none()
                            && let Some(matched) = literal_span(text, value, version, &hidden)
                        {
                            observations[index] =
                                Some((span.start + matched.start)..(span.start + matched.end));
                        }
                    }
                    if observations.iter().all(Option::is_some) {
                        break;
                    }
                }
                let mut source_values = HashSet::new();
                let witnesses = observations.into_iter().enumerate().filter_map(|(index, matched)| {
                    let matched = matched?;
                    source_values.insert(normalized[index].as_str());
                    Some(json!({"candidate_index":index + 1,"start_offset":matched.start,"end_offset":matched.end}))
                }).collect::<Vec<_>>();
                result["fact_observations"] = json!(witnesses);
                result["fact_status"] = json!(if source.is_truncated() {
                    "incomplete_snapshot"
                } else {
                    match source_values.len() {
                        0 => "no_observation",
                        1 => {
                            fact_sources += 1;
                            distinct.extend(source_values);
                            "observed"
                        }
                        _ => {
                            ambiguous = true;
                            "multiple_values"
                        }
                    }
                });
                passages.truncate(2);
            }
            let observed = values
                .iter()
                .enumerate()
                .filter_map(|(index, value)| {
                    passages
                        .iter()
                        .any(|span| literal_value(&source.body[span.clone()], value))
                        .then(|| {
                            observed_counts[index] += 1;
                            *value
                        })
                })
                .collect::<Vec<_>>();
            comparable += usize::from(!observed.is_empty());
            readable += usize::from(!passages.is_empty());
            result["status"] = json!(if passages.is_empty() {
                if source.is_truncated() {
                    "incomplete_snapshot"
                } else {
                    "no_relevant_passage"
                }
            } else {
                "ok"
            });
            result["observed_values"] = json!(observed);
            result["passages"] = json!(
                passages
                    .into_iter()
                    .map(|span| json!({"text_span":&source.body[span.clone()],
                "start_offset":span.start,"end_offset":span.end}))
                    .collect::<Vec<_>>()
            );
            results.push(result);
        }
        let common = values
            .iter()
            .zip(&observed_counts)
            .filter_map(|(value, count)| (comparable >= 2 && *count == comparable).then_some(value))
            .collect::<Vec<_>>();
        let counts = values
            .iter()
            .zip(&observed_counts)
            .map(|(value, count)| json!({"value":value,"source_count":count}))
            .collect::<Vec<_>>();
        let mut output = json!({"status":if readable == 0 {"unavailable"} else if readable < ids.len() || !values.is_empty() && comparable < 2 {"partial"} else {"ok"},
            "topic":topic,"sources":results,"sources_with_passages":readable,"sources_with_values":comparable,
            "common_observed_values":common,"observed_value_counts":counts});
        if let (Some(spec), Some(normalized)) = (&args.normalization, &normalized) {
            let verdict = if ambiguous {
                "ambiguous"
            } else if fact_sources < ids.len() {
                "insufficient_evidence"
            } else if distinct.len() > 1 {
                "different"
            } else {
                "equivalent"
            };
            if matches!(verdict, "equivalent" | "different") {
                output["status"] = json!("ok");
            } else if readable > 0 {
                output["status"] = json!("partial");
            }
            output["fact_comparison"] = json!({"unit":spec.kind.unit(),"context":context,
                "verdict":verdict,"compared_sources":fact_sources,
                "candidates":values.iter().zip(normalized).enumerate().map(|(index,(value,normalized))| {
                    json!({"candidate_index":index+1,"value":value,"normalized_value":normalized})
                }).collect::<Vec<_>>()});
        }
        Ok(output)
    }
}

fn checked_topic(topic: &str) -> Result<(&str, HashSet<String>)> {
    let topic = topic.trim();
    ensure!(
        topic.chars().count() <= 500 && !topic.chars().any(char::is_control),
        "invalid_arguments: topic must contain searchable text of at most 500 characters"
    );
    let terms = search::terms(topic);
    ensure!(
        !terms.is_empty(),
        "invalid_arguments: topic must contain searchable text"
    );
    Ok((topic, terms))
}

fn source_ids(ids: Vec<String>, minimum: usize) -> Result<Vec<String>> {
    ensure!(
        (minimum..=6).contains(&ids.len()),
        "invalid_arguments: supply {minimum}–6 distinct source IDs"
    );
    let mut seen = HashSet::new();
    ids.into_iter()
        .map(|id| {
            store::validate_id(&id)?;
            let id = id.to_ascii_lowercase();
            ensure!(
                seen.insert(id.clone()),
                "invalid_arguments: duplicate source ID"
            );
            Ok(id)
        })
        .collect()
}

fn missing_source(id: &str, error: Option<anyhow::Error>) -> Value {
    json!({"source_id":id,"status":"unavailable",
    "reason":match error.as_ref().map(ToString::to_string).as_deref() {
        None => "source_not_found",
        Some("snapshot_integrity_failed") => "snapshot_integrity_failed",
        Some("snapshot_metadata_failed") => "snapshot_metadata_failed",
        Some(_) => "source_unavailable",
    }})
}

fn source_reference(id: &str, source: &store::Snapshot) -> Value {
    let representation = source.metadata["representation"]
        .as_str()
        .unwrap_or("markdown");
    json!({"source_id":id,"sha256":source.sha256,"citation_url":source.metadata["citation_url"],
        "title":source.metadata["title"].as_str().map(|title| wire_slice(title, 300, 420)),
        "retrieved_at":source.metadata["retrieved_at"],"published_at":source.metadata["published_at"],
        "representation":representation,"content_truncated":source.is_truncated()})
}

fn literal_value(text: &str, value: &str) -> bool {
    literal_span(text, value, false, &[]).is_some()
}

fn literal_span(
    text: &str,
    value: &str,
    complete_version: bool,
    hidden: &[Range<usize>],
) -> Option<Range<usize>> {
    text.match_indices(value).find_map(|(start, _)| {
        let end = start + value.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        let starts_word = value.starts_with(|ch: char| ch.is_ascii_alphanumeric());
        let ends_word = value.ends_with(|ch: char| ch.is_ascii_alphanumeric());
        let starts_number = value.starts_with(|ch: char| ch.is_ascii_digit());
        let ends_number = value.ends_with(|ch: char| ch.is_ascii_digit());
        let bounded = !(starts_word && before.is_some_and(|ch| ch.is_ascii_alphanumeric()))
            && !(ends_word && after.is_some_and(|ch| ch.is_ascii_alphanumeric()))
            && !(starts_number && before.is_some_and(|ch| matches!(ch, '+' | '-' | '.' | '−')))
            && !(ends_number
                && text[end..]
                    .strip_prefix('.')
                    .is_some_and(|tail| tail.starts_with(|ch: char| ch.is_ascii_digit())));
        (bounded
            && !(complete_version && after.is_some_and(|ch| matches!(ch, '-' | '+')))
            && hidden
                .iter()
                .all(|span| span.end <= start || span.start >= end))
        .then_some(start..end)
    })
}

pub fn passages(
    body: &str,
    terms: &HashSet<String>,
    values: &[&str],
    limit: usize,
) -> Vec<Range<usize>> {
    qualified_passages(body, terms, values, &[], limit)
}

pub(super) fn exact_call_examples(body: &str, query: &str) -> Vec<Range<usize>> {
    let identifier = |ch: char| ch.is_ascii_alphanumeric() || "._$".contains(ch);
    let names = query.split(|ch| !identifier(ch));
    let Some(name) = names.clone().find(|word| {
        word.contains('.')
            && word.split('.').all(|part| {
                part.starts_with(|ch: char| ch.is_ascii_alphabetic() || "_$".contains(ch))
            })
    }) else {
        return Vec::new();
    };
    let member = name.rsplit('.').next().unwrap();
    let quoted = [('\'', '\''), ('"', '"'), ('“', '”')]
        .into_iter()
        .find_map(|(open, close)| {
            let content = query.split_once(open)?.1.split_once(close)?.0;
            (!content.contains('\\')).then_some(vec![(true, content)])
        });
    let mut targets = [name, member]
        .into_iter()
        .filter(|name| names.clone().any(|word| word == *name))
        .filter_map(|name| {
            let args = call_arguments(query, name).or_else(|| quoted.clone())?;
            Some((name, args, None::<(u8, Range<usize>)>))
        })
        .collect::<Vec<_>>();
    if targets.is_empty() {
        return Vec::new();
    }

    // ponytail: handle single-line calls with scalar arguments in Markdown code
    // fences. Keep the normal ranker for expressions and multiline examples.
    let mut fence = None;
    let mut preceding_comment = None;
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let text = line.trim();
        let start = offset + line.len() - line.trim_start().len();
        offset += line.len();
        let previous = preceding_comment.take();
        if let Some(mark @ ('\x60' | '~')) = text.chars().next() {
            let tail = text.trim_start_matches(mark);
            let count = text.len() - tail.len();
            if count >= 3 && fence.is_none() {
                fence = Some((mark, count));
                continue;
            }
            if fence.is_some_and(|(open, width)| mark == open && count >= width) && tail.is_empty()
            {
                fence = None;
                continue;
            }
        }
        if fence.is_none() || text.len() > 400 {
            continue;
        }
        if text.starts_with("//") {
            preceding_comment = Some(start);
            continue;
        }
        let (code, comment) = text.split_once("//").unwrap_or((text, ""));
        let previous = previous.filter(|&p| start + text.len() - p <= 400);
        let (quality, position) = if !comment.trim().is_empty() {
            (2, start)
        } else if let Some(position) = previous {
            (1, position)
        } else {
            (0, start)
        };
        for (name, args, matched) in &mut targets {
            if matched.as_ref().is_none_or(|(best, _)| quality > *best)
                && call_arguments(code, name).as_ref() == Some(args)
            {
                *matched = Some((quality, position..start + text.len()));
            }
        }
        if targets
            .iter()
            .all(|(_, _, matched)| matched.as_ref().is_some_and(|(quality, _)| *quality == 2))
        {
            break;
        }
    }
    let mut examples = targets
        .into_iter()
        .filter_map(|(_, _, matched)| matched.map(|(_, span)| span))
        .collect::<Vec<_>>();
    examples.dedup();
    examples
}

fn call_arguments<'a>(text: &'a str, name: &str) -> Option<Vec<(bool, &'a str)>> {
    text.match_indices(name).find_map(|(start, _)| {
        if text[..start]
            .ends_with(|ch: char| ch.is_alphanumeric() && ch.is_ascii() || "._$".contains(ch))
        {
            return None;
        }
        let arguments = text[start + name.len()..]
            .trim_start()
            .strip_prefix('(')?
            .split_once(')')?
            .0;
        arguments
            .split(',')
            .map(|arg| {
                let arg = arg.trim();
                if let Some(quote @ ('\'' | '"')) = arg.chars().next() {
                    let value = arg.strip_prefix(quote)?.strip_suffix(quote)?;
                    return (!value.contains([quote, '\\'])).then_some((true, value));
                }
                (!arg.is_empty()
                    && arg
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || "+-._$".contains(ch)))
                .then_some((false, arg))
            })
            .collect()
    })
}

fn qualified_passages(
    body: &str,
    terms: &HashSet<String>,
    values: &[&str],
    context: &[&str],
    limit: usize,
) -> Vec<Range<usize>> {
    if terms.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    let mut frequency = HashMap::<&String, usize>::new();
    let topical = values.is_empty() && context.is_empty();
    let has_identifiers = terms.iter().any(|term| term.contains(['-', '.', '_']));
    let tokenize = |text: &str| {
        if has_identifiers {
            topic_terms(text)
        } else {
            search::terms(text)
        }
    };
    let mut offset = 0;
    let mut heading_level = 0;
    let mut heading_matches = 0;
    let mut headings = Vec::<(usize, Cow<str>)>::new();
    let mut lead = false;
    let mut fence = None;
    let mut lines = body.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let mut text = line.trim();
        let mut start = offset + line.len() - line.trim_start().len();
        offset += line.len();
        if topical && let Some(mark @ ('`' | '~')) = text.chars().next() {
            let tail = text.trim_start_matches(mark);
            let length = text.len() - tail.len();
            if length >= 3 {
                if fence.is_none() {
                    fence = Some((mark, length));
                    continue;
                }
                if fence.is_some_and(|(open, width)| mark == open && length >= width)
                    && tail.is_empty()
                {
                    fence = None;
                    continue;
                }
            }
        }
        if fence.is_none() && text.starts_with('#') {
            heading_level = text.bytes().take_while(|&byte| byte == b'#').count();
            let visible = visible_markdown(text);
            heading_matches = tokenize(&visible)
                .iter()
                .filter(|word| {
                    terms.contains(*word)
                        || topical
                            && word
                                .strip_suffix('s')
                                .is_some_and(|stem| stem.len() >= 4 && terms.contains(stem))
                })
                .count();
            lead = topical;
            if !context.is_empty() {
                while headings
                    .last()
                    .is_some_and(|(parent, _)| *parent >= heading_level)
                {
                    headings.pop();
                }
                headings.push((heading_level, visible));
            }
            continue;
        }
        // ponytail: the reader emits bullet lists and inline-code definition labels.
        // Group those exact ranges. Use a Markdown event parser if the reader emits other block forms.
        if topical {
            if let Some((marker, width)) = fence {
                while let Some(next) = lines.next_if(|next| {
                    let end = next.trim();
                    offset - start + next.len() <= 760
                        && !(end.len() >= width && end.trim_start_matches(marker).is_empty())
                }) {
                    offset += next.len();
                }
                text = body[start..offset].trim_end();
            } else if text.starts_with("* ") || text.starts_with("- ") {
                while let Some(next) = lines.next_if(|next| {
                    let next = next.trim_start();
                    offset - start + next.len() <= 760
                        && (next.starts_with("* ") || next.starts_with("- "))
                }) {
                    offset += next.len();
                }
                text = body[start..offset].trim_end();
            } else if text.starts_with("[`")
                && visible_markdown(text).trim_end().ends_with("`]")
                && let Some(separator) = lines.next_if(|line| line.trim().is_empty())
            {
                offset += separator.len();
                if let Some(next) = lines.next_if(|line| {
                    let text = line.trim();
                    offset - start + line.len() <= 760 && text.starts_with(char::is_alphanumeric)
                }) {
                    offset += next.len();
                    text = body[start..offset].trim_end();
                }
            }
        }
        if text.len() < 12
            || text.starts_with("[](")
            || text.starts_with('[')
                && text.split_once("](").is_some_and(|(_, tail)| {
                    tail.strip_suffix(')')
                        .is_some_and(|target| !target.contains(')'))
                })
        {
            continue;
        }
        let mut rest = text;
        let block_start = start;
        let destinations = if topical {
            link_destinations(text)
        } else {
            Vec::new()
        };
        while !rest.is_empty() {
            let prefix = wire_slice(rest, 800, 1_150);
            let mut length = if prefix.len() < rest.len() {
                prefix
                    .rfind(char::is_whitespace)
                    .filter(|&index| index >= 400)
                    .unwrap_or(prefix.len())
            } else {
                prefix.len()
            };
            let relative = start - block_start;
            if let Some(link) = destinations.iter().find(|range| {
                range.contains(&relative)
                    || range.start < relative + length && relative + length < range.end
            }) {
                if relative >= link.start {
                    let skipped = link.end - relative;
                    start += skipped;
                    rest = &rest[skipped..];
                    continue;
                }
                length = link.start - relative;
            }
            let window = rest[..length].trim();
            let visible = visible_markdown(window);
            let words = tokenize(&visible);
            let matched: Vec<_> = if topical {
                terms.iter().filter(|term| words.contains(*term)).collect()
            } else {
                Vec::new()
            };
            let direct = if topical {
                matched.len()
            } else {
                words.intersection(terms).count()
            };
            let intro = lead && fence.is_none() && words.len() >= 5;
            lead &= !intro;
            let literal = values
                .iter()
                .filter(|value| literal_value(window, value))
                .count();
            if (direct > 0
                || heading_matches > 0 && literal > 0
                || heading_matches >= 2 && words.len() >= 5
                || intro && heading_matches > 0)
                && context.iter().all(|qualifier| {
                    literal_span(&visible, qualifier, true, &[]).is_some()
                        || headings.iter().any(|(_, heading)| {
                            literal_span(heading, qualifier, true, &[]).is_some()
                        })
                })
            {
                // Short matching titles carry fewer term matches. Give their
                // definition some weight without crowding out more specific sections.
                let introduction = 16
                    + if heading_level == 1 {
                        16 * 3_usize.saturating_sub(heading_matches)
                    } else {
                        0
                    };
                let score = (direct * 8
                    + 24 * matched
                        .iter()
                        .filter(|word| word.contains(['-', '.', '_']))
                        .count()
                    + heading_matches.min(4) * 4
                    + literal * 9
                    + introduction * usize::from(intro && heading_matches > 0))
                .saturating_sub(8 * usize::from(fence.is_some()));
                let window_start =
                    start + (rest[..length].len() - rest[..length].trim_start().len());
                for &term in &matched {
                    *frequency.entry(term).or_default() += 1;
                }
                candidates.push((score, window_start..window_start + window.len(), matched));
            }
            start += length;
            rest = &rest[length..];
        }
    }
    let common = frequency.values().copied().max().unwrap_or(1);
    // ponytail: use within-document frequency for topical ranking. Related words
    // that appear everywhere receive less weight than more specific query terms.
    candidates.sort_by_cached_key(|(score, span, matched)| {
        let specificity: usize = matched
            .iter()
            .map(|term| 6 * (common / frequency[term]).ilog2().min(3) as usize)
            .sum();
        (std::cmp::Reverse(score + specificity), span.start)
    });
    let mut unique = HashSet::new();
    let mut remaining: HashSet<_> = terms
        .iter()
        .filter(|term| topical && has_identifiers && term.is_ascii())
        .collect();
    let mut spans = Vec::new();
    let mut fallback = None;
    for (_, span, matched) in candidates {
        if !unique.insert(&body[span.clone()]) {
            continue;
        }
        // ponytail: reserve the final excerpt for a missing Latin term when
        // the same excerpt matches a compound identifier. This is lexical coverage.
        if !spans.is_empty()
            && spans.len() + 1 == limit
            && !remaining.is_empty()
            && !(matched.iter().any(|term| term.contains(['-', '.', '_']))
                && matched.iter().any(|term| remaining.contains(term)))
        {
            fallback.get_or_insert(span);
            continue;
        }
        for term in matched {
            remaining.remove(term);
        }
        spans.push(span);
        if spans.len() == limit {
            break;
        }
    }
    if spans.len() < limit {
        spans.extend(fallback);
    }
    spans
}

pub(crate) fn passage_terms(text: &str) -> HashSet<String> {
    topic_terms(&visible_markdown(text))
}

pub(crate) fn topic_terms(text: &str) -> HashSet<String> {
    let mut terms = search::terms(text);
    // ponytail: preserve ordinary technical identifiers and filenames. Prose
    // tokens still come from the existing Chinese and English tokenizer.
    terms.extend(
        text.split(|ch: char| !ch.is_ascii_alphanumeric() && !"-._".contains(ch))
            .map(|word| word.trim_matches(['-', '.', '_']))
            .filter(|word| {
                word.contains(['-', '.', '_']) && word.bytes().any(|b| b.is_ascii_alphabetic())
            })
            .map(str::to_ascii_lowercase),
    );
    terms
}

fn visible_markdown(text: &str) -> Cow<'_, str> {
    let destinations = link_destinations(text);
    if destinations.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut visible = String::new();
    let mut offset = 0;
    for range in destinations {
        visible.push_str(&text[offset..range.start]);
        visible.push(' ');
        offset = range.end;
    }
    visible.push_str(&text[offset..]);
    Cow::Owned(visible)
}

fn link_destinations(text: &str) -> Vec<Range<usize>> {
    // ponytail: strip inline Markdown destinations produced by the reader. If
    // source snapshots gain other Markdown forms, use a Markdown event parser.
    let mut ranges = Vec::new();
    let mut offset = 0;
    while let Some(index) = text[offset..].find("](") {
        let start = offset + index;
        let rest = &text[start + 2..];
        let mut depth = 1;
        let mut escaped = false;
        let end = rest
            .char_indices()
            .find_map(|(i, ch)| {
                if escaped {
                    escaped = false;
                } else {
                    match ch {
                        '\\' => escaped = true,
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                }
                (depth == 0).then_some(i + 1)
            })
            .unwrap_or(rest.len());
        offset = start + 2 + end;
        ranges.push((start + 1)..offset);
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn claim_check_distinguishes_equivalent_units_conflicting_and_missing_sources()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let db = store::open(dir.path())?;
        let snapshot = |body| {
            store::save_snapshot(
                &db,
                body,
                &json!({"citation_url":"https://example.org/help"}),
            )
        };
        let yes = snapshot("# Request timeout\n\nA request timeout is 1000 ms.")?;
        let no = snapshot("# Request timeout\n\nA request timeout is 2 s.")?;
        let missing = "0".repeat(64);
        let request = |ids| {
            json!({"action":"check","source_ids":ids,"topic":"request timeout",
            "expected":"1 s","alternatives":["1000 ms","2 s"],"normalization":{"kind":"duration"}})
        };
        let support = engine.call("web_verify", request(vec![&yes.id])).await?;
        assert_eq!(support["fact_check"]["verdict"], "supported");
        assert_eq!(
            support["sources"][0]["fact_observations"][0]["candidate_index"],
            2
        );
        let conflict = engine
            .call("web_evidence", request(vec![&yes.id, &no.id]))
            .await?;
        assert_eq!(conflict["fact_check"]["verdict"], "conflicting");
        let unknown = engine
            .call("web_evidence", request(vec![&yes.id, &missing]))
            .await?;
        assert_eq!(unknown["fact_check"]["verdict"], "insufficient_evidence");
        Ok(())
    }

    #[test]
    fn passage_ranking_ignores_link_destinations_but_keeps_exact_offsets() {
        let body = "[Example](https://example.com/run?code=renewal+period+renewal+period)\n\n## Renewal period\n\nThe renewal period is 42 days.\n";
        let spans = passages(body, &search::terms("renewal period"), &[], 2);
        assert_eq!(spans.len(), 1);
        assert_eq!(&body[spans[0].clone()], "The renewal period is 42 days.");
        assert_eq!(
            passage_terms("See [renewal](https://example.com/a\\(x\\)/period) now"),
            search::terms("See renewal now")
        );
    }

    #[test]
    fn exact_examples_preserve_requested_calls_and_their_comments() {
        let body = [
            "JavaScript prose Object.is(+0, -0); // not an example",
            "\x60\x60\x60js",
            "helper.Object.is(+0, -0); // unrelated receiver",
            "Object.is(0, -0); // different spelling",
            "Object.is(+0, -0);",
            "Object.is(+0, -0); // false",
            "// Number.isNaN('NaN'); // true",
            "Number.isNaN(NaN); // true",
            "  Number.isNaN(\"NaN\"); // false",
            "isNaN('NaN'); // true",
            "  // Array.prototype is an array.",
            "  Array.isArray(Array.prototype);",
            "\x60\x60\x60",
        ]
        .join("\n");
        let quoted = |query| {
            exact_call_examples(&body, query)
                .into_iter()
                .map(|span| &body[span])
                .collect::<Vec<_>>()
        };
        assert_eq!(
            quoted("对于字符串 'NaN'，Number.isNaN 和全局 isNaN 各返回什么？"),
            ["Number.isNaN(\"NaN\"); // false", "isNaN('NaN'); // true"]
        );
        assert_eq!(
            quoted("Object.is(+0, -0) 返回什么？"),
            ["Object.is(+0, -0); // false"]
        );
        assert_eq!(
            quoted("Array.isArray(Array.prototype) 返回什么？"),
            ["// Array.prototype is an array.\n  Array.isArray(Array.prototype);"]
        );
        assert!(quoted("Object.is 是什么？").is_empty());
    }

    #[test]
    fn topical_passages_keep_introductions_and_linked_definitions() {
        let body = "# Retry interval\n\nThe receiver waits before sending another request.\n\n## Examples\n\n```\n# retry interval\nlet retry_interval = 12;\n```\n\n## Options\n\n[`retry interval`](https://example.org/guide#retry-interval)\n\nA non-negative value in whole seconds.\n";
        let spans = passages(body, &search::terms("retry interval"), &[], 2);
        assert_eq!(spans.len(), 2);
        assert!(spans.iter().any(
            |span| &body[span.clone()] == "The receiver waits before sending another request."
        ));
        assert!(
            spans
                .iter()
                .any(|span| body[span.clone()].ends_with("A non-negative value in whole seconds."))
        );
    }

    #[test]
    fn topical_passages_prioritize_specific_terms_and_keep_syntax_together() {
        let precise = "Vue uses the `v-for` directive to render a list of items.";
        let body = format!("Vue supports list rendering for various uses.\n\n{precise}");
        let span = passages(&body, &topic_terms("Vue v-for"), &[], 1).remove(0);
        assert_eq!(&body[span], precise);

        let detail = "Use a stable `key` attribute with `v-for` to keep each item's identity.";
        let body =
            format!("{precise}\n\nThe `v-for` directive also supports Vue templates.\n\n{detail}");
        let spans = passages(&body, &topic_terms("Vue v-for key"), &[], 2);
        assert!(spans.iter().any(|span| &body[span.clone()] == detail));

        let prefix = "格式示例请见 [外部说明](https://example.org/";
        let long_link = format!("{prefix}{}fakeidentifier)\n", "a".repeat(860));
        assert!(passages(&long_link, &search::terms("fakeidentifier"), &[], 1).is_empty());

        let syntax = "Retry-After: <http-date>\nRetry-After: <delay-seconds>";
        let body = format!("# Server responses\n\n{long_link}\n```http\n{syntax}\n```\n");
        let span = passages(&body, &search::terms("HTTP Retry-After formats"), &[], 1).remove(0);
        assert_eq!(&body[span], syntax);

        let syntax = "Retry-After = HTTP-date / delay-seconds";
        let body = format!(
            "HTTP uses Retry-After to indicate a delay before the next request.\n\n{syntax}\n\nThree different formats were used for dates in early protocols."
        );
        let spans = passages(&body, &topic_terms("HTTP Retry-After formats"), &[], 2);
        assert!(spans.iter().any(|span| &body[span.clone()] == syntax));

        let precise = "修改 `server.conf` 配置文件后重新加载。";
        let body = format!("{}\n{precise}\n", "服务状态会定期更新。\n\n".repeat(12));
        let span = passages(&body, &search::terms("服务 状态 配置 文件"), &[], 1).remove(0);
        assert_eq!(&body[span], precise);

        let definition = "A primitive that allows one write for its entire lifetime.";
        let body = format!(
            "# Single initialization cells\n\n{definition}\n\n## Method examples\n\nInitialize the atomic state with a single safe cell.\n\nFetch the atomic state of the single safe cell with another method."
        );
        let span = passages(
            &body,
            &search::terms("single safe cell atomic state"),
            &[],
            1,
        )
        .remove(0);
        assert_eq!(&body[span], definition);
    }

    #[tokio::test]
    async fn find_reuses_full_snapshot_and_reports_verifiable_offsets() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let quote = "The cancellation window closes after 40 seconds.";
        let body = format!(
            "{}\n\n## Cancellation window\n\n{quote}",
            "其他内容。\n".repeat(2000)
        );
        let source = store::save_snapshot(
            &store::open(dir.path())?,
            &body,
            &json!({"citation_url":"https://example.org/guide","title":"Guide"}),
        )?;
        let result = engine
            .call(
                "web_evidence",
                json!({"action":"find","source_id":source.id,"topic":"cancellation window"}),
            )
            .await?;
        let found = &result["passages"][0];
        assert_eq!(found["text_span"], quote);
        assert!(found["start_offset"].as_u64().unwrap() > 20_000);
        let proof = engine
            .call(
                "web_evidence",
                json!({"source_id":source.id,"quote":quote,"offset":found["start_offset"]}),
            )
            .await?;
        assert_eq!(proof["verified"], true);
        assert_eq!(proof["end_offset"], found["end_offset"]);
        Ok(())
    }

    #[test]
    fn typed_candidates_convert_only_supported_units_and_exact_versions() {
        use facts::Kind;
        assert_eq!(
            Kind::Duration.normalize("1.25 ms").as_deref(),
            Some("1250000")
        );
        assert_eq!(Kind::Duration.normalize("1 m"), None);
        assert_eq!(Kind::DataSize.normalize("1.5 KiB").as_deref(), Some("1536"));
        assert_ne!(
            Kind::DataSize.normalize("1 MB"),
            Kind::DataSize.normalize("1 MiB")
        );
        assert_eq!(Kind::Date.normalize("2025-02-29"), None);
        assert_eq!(
            Kind::Instant.normalize("2026-12-04T08:00:00+08:00"),
            Kind::Instant.normalize("2026-12-04T00:00:00Z")
        );
        assert_eq!(
            Kind::Version.normalize("v2.4.0-rc.1+linux").as_deref(),
            Some("2.4.0-rc.1+linux")
        );
        assert_eq!(Kind::Version.normalize("2.4.0-03"), None);
        assert_eq!(
            literal_span("Requires 2.4.0-beta.", "2.4.0", true, &[]),
            None
        );
    }

    #[tokio::test]
    async fn facts_compare_qualified_original_offsets_and_detect_uncertain_sources() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let db = store::open(dir.path())?;
        let metadata = json!({"citation_url":"https://docs.example.org/service","retrieved_at":"2026-12-04T00:00:00Z"});
        let left_body = "# Service\n## Version 2.0.0\n### Configuration\nThe request timeout is 1 s on Linux.\n## Version 2.0.0-rc\nThe request timeout is 3 s on Linux.\n";
        let left = store::save_snapshot(&db, left_body, &metadata)?;
        let right_body = "On Linux the Version 2.0.0 request timeout is 1000 ms. See the [configuration](https://example.org/3 s).";
        let right = store::save_snapshot(&db, right_body, &metadata)?;
        let args = |first: &str, second: &str| {
            json!({
                "action":"compare","source_ids":[first,second],"topic":"request timeout",
                "values":["1 s","1000 ms","3 s"],
                "normalization":{"kind":"duration","context":["Version 2.0.0","Linux"]}
            })
        };
        let result = engine
            .call("web_evidence", args(&left.id, &right.id))
            .await?;
        assert_eq!(result["fact_comparison"]["verdict"], "equivalent");
        assert_eq!(result["status"], "ok");
        for (index, body) in [left_body, right_body].into_iter().enumerate() {
            let matches = result["sources"][index]["fact_observations"]
                .as_array()
                .unwrap();
            assert_eq!(matches.len(), 1);
            let start = matches[0]["start_offset"].as_u64().unwrap() as usize;
            let end = matches[0]["end_offset"].as_u64().unwrap() as usize;
            assert_eq!(&body[start..end], ["1 s", "1000 ms"][index]);
        }
        let different = store::save_snapshot(
            &db,
            "In Version 2.0.0 on Linux the request timeout is 3 s.",
            &metadata,
        )?;
        let result = engine
            .call("web_evidence", args(&left.id, &different.id))
            .await?;
        assert_eq!(result["fact_comparison"]["verdict"], "different");
        let ambiguous = store::save_snapshot(
            &db,
            "In Version 2.0.0 on Linux the request timeout is 3 s or 1 s.",
            &metadata,
        )?;
        let result = engine
            .call("web_evidence", args(&left.id, &ambiguous.id))
            .await?;
        assert_eq!(result["fact_comparison"]["verdict"], "ambiguous");
        let mut truncated = metadata.clone();
        truncated["content_truncated"] = json!(true);
        let partial = store::save_snapshot(&db, right_body, &truncated)?;
        let result = engine
            .call("web_evidence", args(&left.id, &partial.id))
            .await?;
        assert_eq!(
            result["fact_comparison"]["verdict"],
            "insufficient_evidence"
        );
        Ok(())
    }

    #[tokio::test]
    async fn dossier_checks_old_snapshots_and_reports_literal_disagreement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let db = store::open(dir.path())?;
        let first_body = format!(
            "{}\n\nThe renewal period is 42 days.\n",
            "Overview of standard policies.\n".repeat(800)
        );
        let first = store::save_snapshot(
            &db,
            &first_body,
            &json!({"citation_url":"https://docs.example.com/contract"}),
        )?;
        let second = store::save_snapshot(
            &db,
            "The renewal period is 142 days.\n\nAn unrelated limit is 42 entries.",
            &json!({"citation_url":"https://notes.example.org/contract"}),
        )?;
        let partial = store::save_snapshot(
            &db,
            "The remaining document is unavailable",
            &json!({"citation_url":"https://other.example.net/contract","content_truncated":true}),
        )?;
        let args = json!({"action":"verify","source_ids":[first.id,second.id,partial.id],
            "quote":"The renewal period is 42 days."});
        let verified = engine.call("web_evidence", args).await?;
        assert_eq!(verified["verdict"], "quote_found");
        assert_eq!(verified["matching_sources"], 1);
        assert_eq!(verified["sources"][1]["status"], "not_found");
        assert_eq!(verified["sources"][2]["status"], "incomplete_snapshot");
        let start = verified["sources"][0]["start_offset"].as_u64().unwrap() as usize;
        assert!(start > 20_000);
        assert!(first_body[start..].starts_with("The renewal period is 42 days."));
        let comparison = engine
            .call(
                "web_compare",
                json!({"source_ids":[first.id,second.id],
            "topic":"renewal period","values":["42 days","142 days"]}),
            )
            .await?;
        assert_eq!(
            comparison["sources"][0]["observed_values"],
            json!(["42 days"])
        );
        assert_eq!(
            comparison["sources"][1]["observed_values"],
            json!(["142 days"])
        );
        assert_eq!(comparison["common_observed_values"], json!([]));
        let missing = engine
            .call(
                "web_verify",
                json!({"source_ids":[partial.id],"quote":"not present"}),
            )
            .await?;
        assert_eq!(missing["verdict"], "insufficient_evidence");
        assert!(!literal_value("The renewal period is 142 days.", "42 days"));
        db.execute("UPDATE sources SET metadata='{}' WHERE id=?1", [&first.id])?;
        assert_eq!(
            store::load(&db, &first.id).err().unwrap().to_string(),
            "snapshot_integrity_failed"
        );
        Ok(())
    }
}
