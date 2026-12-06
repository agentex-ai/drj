use crate::{Engine, content, health, net, store};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorArgs {
    url: Option<String>,
    before: Option<i64>,
    #[serde(default)]
    action: Action,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    #[default]
    Check,
    Status,
    Runtime,
    Trace,
}

#[derive(Deserialize, Serialize)]
struct Baseline {
    final_url: Url,
    canonical_url: Option<Url>,
    title: String,
    published_at: Option<String>,
    method: String,
    source_id: String,
    sha256: String,
    previous_source_id: Option<String>,
    version: u64,
    checked_at: String,
    changed_at: String,
    validators: net::Validators,
}

impl Baseline {
    fn output(&self, status: &str, requested: &Url, http_status: Option<u16>) -> Value {
        json!({"status":status,"url":requested,"citation_url":self.final_url,
            "canonical_url":self.canonical_url,"title":self.title,"published_at":self.published_at,"source_id":self.source_id,
            "previous_source_id":self.previous_source_id,"sha256":self.sha256,"version":self.version,
            "checked_at":self.checked_at,"changed_at":self.changed_at,"http_status":http_status})
    }
}

impl Engine {
    pub(super) async fn monitor(&self, args: MonitorArgs) -> Result<Value> {
        if matches!(args.action, Action::Trace) {
            ensure!(
                args.url.is_none() && args.before.is_none_or(|id| id > 0),
                "invalid_arguments: trace accepts only a positive before cursor"
            );
            return health::traces(&self.state, args.before);
        }
        ensure!(
            args.before.is_none(),
            "invalid_arguments: before requires action=trace"
        );
        if matches!(args.action, Action::Runtime) {
            ensure!(
                args.url.is_none(),
                "invalid_arguments: runtime takes no URL"
            );
            return health::status(&self.state);
        }
        let url = net::web_url(
            args.url
                .as_deref()
                .context("invalid_arguments: url is required")?,
        )?;
        let mut db = store::open(&self.state)?;
        if matches!(args.action, Action::Status) {
            return Ok(match baseline(&db, &url)? {
                Some(previous) => previous.output("ok", &url, None),
                None => json!({"status":"unavailable","reason":"no_baseline","url":url}),
            });
        }
        let id = store::hash(url.as_str().as_bytes());
        let Some(_lock) = store::lock(&self.state, "monitor", &id)? else {
            return Ok(json!({"status":"partial","reason":"monitor_busy","url":url}));
        };
        let previous = baseline(&db, &url)?;
        let conditions = previous
            .as_ref()
            .map(|saved| (&saved.final_url, &saved.validators));
        let page = net::fetch_conditional(url.clone(), conditions).await?;
        // Keep the SQLite transaction short and open it after all network and rendering work.
        let reading = if page.status == 304 {
            None
        } else {
            Some(content::read(&page).await?)
        };
        record(&mut db, &url, &page, reading.as_ref(), previous)
    }
}

fn baseline(db: &Connection, url: &Url) -> Result<Option<Baseline>> {
    db.query_row(
        "SELECT baseline FROM monitors WHERE url=?1",
        [url.as_str()],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|data| serde_json::from_str(&data).context("monitor_baseline_invalid"))
    .transpose()
}

fn record(
    db: &mut Connection,
    url: &Url,
    page: &net::Page,
    reading: Option<&content::Reading>,
    mut previous: Option<Baseline>,
) -> Result<Value> {
    if page.status == 304 {
        let Some(mut saved) =
            previous.filter(|saved| page.conditional_request && saved.final_url == page.url)
        else {
            return Ok(
                json!({"status":"unavailable","reason":"unexpected_not_modified","url":url}),
            );
        };
        saved.checked_at.clone_from(&page.retrieved_at);
        saved.validators = page.validators.clone();
        write_baseline(db, url, &saved)?;
        return Ok(saved.output("unchanged", url, Some(304)));
    }
    let Some(reading) = reading else {
        anyhow::bail!("missing_monitor_reading")
    };
    if let Some(saved) = &previous
        && saved.method == "blitz_static"
        && reading.attempts.contains(&"blitz_unavailable")
    {
        return Ok(
            json!({"status":"partial","reason":"previous_extractor_unavailable",
            "url":url,"source_id":saved.source_id,"checked_at":page.retrieved_at}),
        );
    }
    let Some(body) = reading
        .body
        .as_deref()
        .filter(|_| !reading.truncated && page.status != 206)
    else {
        return Ok(
            json!({"status":"unavailable","reason":if reading.truncated || page.status == 206 {
                "incomplete_representation"
            } else { reading.reason.unwrap_or("no_readable_body") },
            "url":url,"http_status":page.status,"checked_at":page.retrieved_at,
            "source_id":previous.as_ref().map(|saved| &saved.source_id)}),
        );
    };
    let hash = store::hash(body.as_bytes());
    if let Some(saved) = previous.as_mut().filter(|saved| {
        saved.final_url == page.url
            && saved.canonical_url == reading.canonical_url
            && saved.title == reading.title
            && saved.published_at == reading.published_at
            && saved.sha256 == hash
    }) {
        saved.checked_at.clone_from(&page.retrieved_at);
        saved.validators = page.validators.clone();
        write_baseline(db, url, saved)?;
        return Ok(saved.output("unchanged", url, Some(page.status)));
    }
    let tx = db.transaction()?;
    let source = store::save(&tx, url, page, reading, body)?;
    let status = if previous.is_some() {
        "changed"
    } else {
        "baseline_created"
    };
    let saved = Baseline {
        final_url: page.url.clone(),
        canonical_url: reading.canonical_url.clone(),
        title: reading.title.clone(),
        published_at: reading.published_at.clone(),
        method: reading.method.into(),
        source_id: source.id,
        sha256: source.sha256,
        version: previous.as_ref().map_or(1, |saved| saved.version + 1),
        previous_source_id: previous.map(|saved| saved.source_id),
        checked_at: page.retrieved_at.clone(),
        changed_at: page.retrieved_at.clone(),
        validators: page.validators.clone(),
    };
    write_baseline(&tx, url, &saved)?;
    tx.commit()?;
    Ok(saved.output(status, url, Some(page.status)))
}

fn write_baseline(db: &Connection, url: &Url, saved: &Baseline) -> Result<()> {
    db.execute(
        "INSERT INTO monitors(url, baseline) VALUES (?1, ?2)
        ON CONFLICT(url) DO UPDATE SET baseline=excluded.baseline",
        params![url.as_str(), serde_json::to_string(saved)?],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn monitor_retains_evidence_across_not_modified_failure_and_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = store::open(dir.path())?;
        let url = net::web_url("https://example.com/monitor")?;
        let mut page = net::Page {
            url: url.clone(),
            status: 200,
            text: Some("测试文本第一版".into()),
            truncated: false,
            content_type: "text/plain; charset=utf-8".into(),
            retrieved_at: "2026-12-04T00:00:00Z".into(),
            retry_after: None,
            redirects: Vec::new(),
            validators: Default::default(),
            pdf: None,
            conditional_request: false,
        };
        let reading = content::read(&page).await?;
        let first = record(&mut db, &url, &page, Some(&reading), None)?;
        assert_eq!(first["status"], "baseline_created");
        page.status = 304;
        page.conditional_request = true;
        let saved = baseline(&db, &url)?;
        let unchanged = record(&mut db, &url, &page, None, saved)?;
        assert_eq!(unchanged["source_id"], first["source_id"]);
        assert_eq!(unchanged["status"], "unchanged");
        page.status = 200;
        page.conditional_request = false;
        page.truncated = true;
        page.text = Some("不完整的文本".into());
        let saved = baseline(&db, &url)?;
        let reading = content::read(&page).await?;
        let partial = record(&mut db, &url, &page, Some(&reading), saved)?;
        assert_eq!(partial["reason"], "incomplete_representation");
        assert_eq!(baseline(&db, &url)?.unwrap().version, 1);
        page.text = Some("测试文本第二版".into());
        page.truncated = false;
        let saved = baseline(&db, &url)?;
        let reading = content::read(&page).await?;
        let changed = record(&mut db, &url, &page, Some(&reading), saved)?;
        assert_eq!(changed["status"], "changed");
        assert_eq!(changed["version"], 2);
        assert_eq!(changed["previous_source_id"], first["source_id"]);
        let previous = store::evidence(
            dir.path(),
            first["source_id"].as_str().unwrap(),
            None,
            Some("测试文本第一版"),
        )?;
        assert_eq!(previous["verified"], true);
        let current = store::evidence(
            dir.path(),
            changed["source_id"].as_str().unwrap(),
            None,
            Some("测试文本第二版"),
        )?;
        assert_eq!(current["verified"], true);
        Ok(())
    }
}
