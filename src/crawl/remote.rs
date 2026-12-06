use crate::{Engine, host, net, slice, store};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use url::Url;

#[derive(Deserialize, Serialize)]
struct RemoteJob {
    seed: Url,
    capability: String,
    max_pages: usize,
    max_depth: usize,
    state: String,
    provider_job_id: Option<String>,
    results: Vec<Value>,
    rejected_pages: usize,
    attempt: Option<Value>,
}

impl Engine {
    pub(super) async fn remote_start(
        &self,
        db: &mut Connection,
        url: &str,
        capability: String,
        job_id: Option<String>,
        max_pages: usize,
        max_depth: usize,
    ) -> Result<Value> {
        let seed = net::web_url(url)?;
        ensure!(
            host::valid_capability(&capability) && (1..=10).contains(&max_pages) && max_depth <= 4,
            "invalid_arguments: remote crawl capability or limits are invalid"
        );
        let id = match job_id {
            Some(id) => {
                store::validate_job_id(&id)?;
                id.to_ascii_lowercase()
            }
            None => store::job_id()?,
        };
        let Some(_guard) = store::lock(&self.state, "remote-crawl", &id)? else {
            return Ok(json!({"status":"partial","reason":"remote_job_busy","job_id":id}));
        };
        if let Some(saved) = load(db, &id)? {
            ensure!(
                saved.seed == seed
                    && saved.capability == capability
                    && saved.max_pages == max_pages
                    && saved.max_depth == max_depth,
                "invalid_arguments: job_id already identifies a different remote crawl"
            );
            return Ok(saved.output(&id, 0));
        }
        match host::capabilities("crawl").await {
            Ok(list) if list.contains(&capability) => {}
            result => {
                return Ok(
                    json!({"status":"unavailable","reason":result.err().unwrap_or("host_capability_missing")}),
                );
            }
        }
        let mut job = RemoteJob {
            seed,
            capability,
            max_pages,
            max_depth,
            state: "unknown".into(),
            provider_job_id: None,
            results: Vec::new(),
            rejected_pages: 0,
            attempt: None,
        };
        // ponytail: keep one checkpoint for up to ten pages. The request ID is durable
        // before dispatch, so an interrupted start can be reconciled with status.
        db.execute(
            "INSERT INTO remote_crawls VALUES (?1,?2)",
            params![id, serde_json::to_string(&job)?],
        )?;
        advance(db, &id, &mut job, "start").await?;
        Ok(job.output(&id, 0))
    }

    pub(super) async fn remote_next(
        &self,
        db: &mut Connection,
        id: &str,
        action: &str,
        offset: usize,
    ) -> Result<Value> {
        store::validate_job_id(id)?;
        let id = id.to_ascii_lowercase();
        let Some(_guard) = store::lock(&self.state, "remote-crawl", &id)? else {
            return Ok(json!({"status":"partial","reason":"remote_job_busy","job_id":id}));
        };
        let Some(mut job) = load(db, &id)? else {
            return Ok(json!({"status":"unavailable","reason":"job_not_found","job_id":id}));
        };
        if !matches!(job.state.as_str(), "completed" | "failed" | "cancelled") && offset == 0 {
            advance(db, &id, &mut job, action).await?;
        }
        Ok(job.output(&id, offset))
    }
}

impl RemoteJob {
    fn output(&self, id: &str, offset: usize) -> Value {
        let end = offset.saturating_add(7).min(self.results.len());
        let reason = self
            .attempt
            .as_ref()
            .and_then(|attempt| attempt["status"].as_str())
            .filter(|status| *status != "ok");
        json!({"status":self.state,"job_id":id,"seed":self.seed,"capability":self.capability,
            "provider_job_id":self.provider_job_id,"reason":reason,"attempt":self.attempt,
            "processed":self.results.len(),"rejected_pages":self.rejected_pages,
            "results":self.results.get(offset..end).unwrap_or_default(),"next_offset":(end<self.results.len()).then_some(end)})
    }
}

fn load(db: &Connection, id: &str) -> Result<Option<RemoteJob>> {
    db.query_row(
        "SELECT checkpoint FROM remote_crawls WHERE id=?1",
        [id],
        |row| row.get::<_, String>(0),
    )
    .optional()?
    .map(|checkpoint| serde_json::from_str(&checkpoint).context("remote_crawl_checkpoint_invalid"))
    .transpose()
}

async fn advance(db: &mut Connection, id: &str, job: &mut RemoteJob, action: &str) -> Result<()> {
    let mut args = json!({"action":action,"url":job.seed,"request_id":id});
    if action == "start" {
        args["max_pages"] = json!(job.max_pages);
        args["max_depth"] = json!(job.max_depth);
    } else if let Some(provider_job_id) = &job.provider_job_id {
        args["provider_job_id"] = json!(provider_job_id);
    }
    let response = host::call_selected("crawl", Some(&job.capability), args).await;
    let tx = db.transaction()?;
    job.attempt = Some(match response {
        Some(mut response) => {
            if let Some(data) = response.result
                && !apply_result(&tx, id, job, &data)?
            {
                response.trace["status"] = json!("host_invalid_response");
            }
            response.trace
        }
        None => {
            json!({"kind":"crawl","capability":job.capability,"status":"host_capability_missing"})
        }
    });
    if action == "start"
        && job
            .attempt
            .as_ref()
            .is_some_and(|attempt| attempt["status"] == "host_budget")
    {
        // No remote start was sent, so the caller may repeat this ID with a larger budget.
        tx.execute("DELETE FROM remote_crawls WHERE id=?1", [id])?;
        tx.commit()?;
        job.state = "unavailable".into();
        return Ok(());
    }
    tx.execute(
        "UPDATE remote_crawls SET checkpoint=?2 WHERE id=?1",
        params![id, serde_json::to_string(&job)?],
    )?;
    tx.commit()?;
    Ok(())
}

fn apply_result(db: &Connection, id: &str, job: &mut RemoteJob, data: &Value) -> Result<bool> {
    if let Some(reported) = data["provider_job_id"].as_str() {
        if job
            .provider_job_id
            .as_deref()
            .is_some_and(|previous| previous != reported)
        {
            return Ok(false);
        }
        job.provider_job_id = Some(reported.to_owned());
    }
    let mut seen: HashSet<_> = job
        .results
        .iter()
        .filter_map(|page| page["url"].as_str())
        .filter_map(|url| net::web_url(url).ok())
        .map(net::dedup_url)
        .collect();
    for item in data["pages"].as_array().into_iter().flatten() {
        let accepted = item["url"]
            .as_str()
            .and_then(|url| net::web_url(url).ok())
            .zip(item["depth"].as_u64())
            .zip(item["text"].as_str())
            .zip(item["truncated"].as_bool());
        let Some((((url, depth), text), truncated)) =
            accepted.filter(|(((url, depth), text), _)| {
                url.origin() == job.seed.origin()
                    && *depth <= job.max_depth as u64
                    && !text.trim().is_empty()
            })
        else {
            job.rejected_pages += 1;
            continue;
        };
        if !seen.insert(net::dedup_url(url.clone())) {
            continue;
        }
        if job.results.len() == job.max_pages {
            job.rejected_pages += 1;
            continue;
        }
        let title = slice(item["title"].as_str().unwrap_or_default(), 0, 360);
        let source = store::save_snapshot(
            db,
            text,
            &json!({"citation_url":url,"title":title,
            "retrieved_at":jiff::Timestamp::now().to_string(),"method":"host_crawl","representation":"markdown",
            "content_truncated":truncated,"host_crawl":{"capability":job.capability,"request_id":id,"seed":job.seed}}),
        )?;
        job.results.push(
            json!({"status":"ok","url":url,"depth":depth,"title":title,"source_id":source.id,
            "sha256":source.sha256,"content_truncated":truncated}),
        );
    }
    job.state = data["state"]
        .as_str()
        .context("remote_crawl_state_missing")?
        .to_owned();
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn interrupted_remote_start_resumes_by_id_and_keeps_only_scoped_evidence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let engine = Engine::new(dir.path().to_owned());
        let id = "0123456789abcdef0123456789abcdef";
        let start = json!({"action":"remote_start","url":"https://books.toscrape.com/","capability":"fixture/crawl",
            "job_id":id,"max_pages":1,"max_depth":1});
        let denied = engine.call("web_crawl", start.clone()).await?;
        assert_eq!(denied["reason"], "host_capability_missing");
        let (host, mut requests) = host::Host::channel();
        let calls = host.scope(async {
            let mut limited = start.clone();
            limited["host_budget"] = json!({"max_cost_microusd":0});
            let denied = engine.call("web_crawl", limited).await?;
            assert_eq!(denied["reason"], "host_budget");
            assert_eq!(denied["status"], "unavailable");
            let unknown = engine.call("web_crawl", start.clone()).await?;
            assert_eq!(unknown["status"], "unknown");
            assert_eq!(unknown["job_id"], id);
            assert_eq!(engine.call("web_crawl", start).await?, unknown);
            let result = engine.call("web_crawl", json!({"action":"remote_status","job_id":id})).await?;
            assert_eq!(result["status"], "completed");
            assert_eq!(result["processed"], 1);
            assert_eq!(result["rejected_pages"], 2);
            let proof = engine.call("web_evidence", json!({"source_id":result["results"][0]["source_id"],"quote":"Public evidence"})).await?;
            assert_eq!(proof["verified"], true);
            assert_eq!(proof["metadata"]["host_crawl"]["capability"], "fixture/crawl");
            Ok::<_, anyhow::Error>(())
        });
        let broker = async {
            let list = requests.recv().await.unwrap();
            list.reply
                .send(Ok(
                    json!({"capabilities":[{"kind":"crawl","id":"fixture/crawl"}]}),
                ))
                .unwrap();
            let launch = requests.recv().await.unwrap();
            assert_eq!(launch.params["arguments"]["action"], "start");
            assert_eq!(launch.params["arguments"]["request_id"], id);
            launch.reply.send(Err("host_unavailable")).unwrap();
            let poll = requests.recv().await.unwrap();
            assert_eq!(poll.params["arguments"]["action"], "status");
            assert_eq!(poll.params["arguments"]["request_id"], id);
            let page = |url, depth| json!({"url":url,"depth":depth,"text":"Public evidence","truncated":false});
            poll.reply.send(Ok(json!({"state":"completed","provider_job_id":"remote-7","pages":[
                page("https://example.org/outside",0),page("https://books.toscrape.com/deep",2),
                page("https://books.toscrape.com/inside",1)
            ]}))).unwrap();
        };
        tokio::join!(calls, broker).0?;
        assert!(requests.try_recv().is_err());
        Ok(())
    }
}
