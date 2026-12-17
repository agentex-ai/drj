use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode, header};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    fs::{File, OpenOptions},
    io::{AsyncSeekExt, AsyncWriteExt, SeekFrom},
    task::JoinSet,
};

static INSTALL_STARTED: AtomicBool = AtomicBool::new(false);

pub(crate) fn ensure_in_background(has_obscura: bool, has_chromium: bool) {
    if cfg!(test) || (has_obscura && has_chromium) {
        return;
    }
    if std::env::var("DRJ_AUTO_INSTALL_BROWSERS").is_ok_and(|v| v == "0") {
        return;
    }
    if INSTALL_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let _ = install_missing(has_obscura, has_chromium).await;
    });
}

fn bin_dir() -> Result<PathBuf> {
    let home = dirs::home_dir().context("home_dir_unavailable")?;
    Ok(home.join(".drj").join("bin"))
}

fn build_client(timeout: Duration) -> Result<Client> {
    Ok(Client::builder()
        .user_agent("drj-browser-installer/1.0")
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .build()?)
}

fn github_mirror_candidates(direct_url: &str) -> Vec<String> {
    vec![
        direct_url.to_owned(),
        format!("https://gh-proxy.com/{direct_url}"),
        format!("https://ghfast.top/{direct_url}"),
    ]
}

pub(crate) fn plan_chunks(total_bytes: u64, concurrency: usize) -> Vec<(u64, u64)> {
    let n = concurrency.max(1) as u64;
    let chunk = total_bytes.div_ceil(n).max(1);
    let mut ranges = Vec::new();
    let mut start = 0u64;
    while start < total_bytes {
        let end = (start + chunk - 1).min(total_bytes - 1);
        ranges.push((start, end));
        start = end + 1;
    }
    ranges
}

const MIN_SPEED_BYTES_PER_SEC: u64 = 32 * 1024;
const SPEED_CHECK_INTERVAL: Duration = Duration::from_secs(3);
const SLOW_CHANNEL_STRIKES: u8 = 3;

async fn probe_and_rank_channels(client: &Client, urls: &[String]) -> Vec<String> {
    let mut tasks = JoinSet::new();
    for (idx, url) in urls.iter().enumerate() {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            continue;
        }
        let client = client.clone();
        let url = trimmed.to_owned();
        tasks.spawn(async move {
            let started = Instant::now();
            let resp = client
                .get(&url)
                .header(header::RANGE, "bytes=0-65535")
                .timeout(Duration::from_secs(4))
                .send()
                .await
                .ok()?;
            if !(resp.status() == StatusCode::PARTIAL_CONTENT || resp.status().is_success()) {
                return None;
            }
            let bytes = resp.bytes().await.ok()?;
            let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
            let score_bps = (bytes.len() as u64).saturating_mul(1000) / elapsed_ms;
            Some((idx, url, score_bps))
        });
    }
    let mut ranked = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        if let Ok(Some(item)) = joined {
            ranked.push(item);
        }
    }
    ranked.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    if ranked.is_empty() {
        return urls
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
    }
    ranked.into_iter().map(|(_, url, _)| url).collect()
}

fn should_switch_channel(delta_bytes: u64, elapsed: Duration, strikes: &mut u8) -> bool {
    let ms = elapsed.as_millis().max(1) as u64;
    let bps = delta_bytes.saturating_mul(1000) / ms;
    if bps < MIN_SPEED_BYTES_PER_SEC {
        *strikes = strikes.saturating_add(1);
        *strikes >= SLOW_CHANNEL_STRIKES
    } else {
        *strikes = 0;
        false
    }
}

async fn download_resumable_concurrent(
    client: &Client,
    url: &str,
    out_file: &Path,
    concurrency: usize,
) -> Result<()> {
    let head = client.head(url).send().await?;
    ensure!(head.status().is_success(), "HEAD status {}", head.status());
    let total_bytes = head
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let accept_ranges = head
        .headers()
        .get_all(header::ACCEPT_RANGES)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.eq_ignore_ascii_case("bytes"));

    let progress = Arc::new(AtomicU64::new(0));

    if accept_ranges && let Some(total) = total_bytes.filter(|&n| n > 4 * 1024 * 1024) {
        let ranges = plan_chunks(total, concurrency);
        let mut tasks = JoinSet::new();
        for (idx, (start, end)) in ranges.iter().copied().enumerate() {
            let client = client.clone();
            let url = url.to_owned();
            let part = PathBuf::from(format!("{}.part.{idx}", out_file.display()));
            let progress = Arc::clone(&progress);
            tasks.spawn(async move {
                let existing = tokio::fs::metadata(&part)
                    .await
                    .map(|m| m.len())
                    .unwrap_or(0);
                let target_len = end - start + 1;
                if existing >= target_len {
                    return Ok::<_, anyhow::Error>(());
                }
                let req_start = start + existing;
                let mut resp = client
                    .get(&url)
                    .header(header::RANGE, format!("bytes={req_start}-{end}"))
                    .send()
                    .await?;
                ensure!(
                    resp.status() == StatusCode::PARTIAL_CONTENT || resp.status().is_success(),
                    "chunk status {}",
                    resp.status()
                );
                let mut file = if existing > 0 && resp.status() == StatusCode::PARTIAL_CONTENT {
                    let mut f = OpenOptions::new()
                        .create(true)
                        .write(true)
                        .open(&part)
                        .await?;
                    f.seek(SeekFrom::End(0)).await?;
                    f
                } else {
                    File::create(&part).await?
                };
                while let Some(chunk) = resp.chunk().await? {
                    progress.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                    file.write_all(&chunk).await?;
                }
                file.flush().await?;
                Ok(())
            });
        }
        let mut last_bytes = 0u64;
        let mut last_check = Instant::now();
        let mut strikes = 0u8;
        let mut ticker = tokio::time::interval(SPEED_CHECK_INTERVAL);
        ticker.tick().await;
        loop {
            tokio::select! {
                joined = tasks.join_next() => {
                    let Some(res) = joined else { break; };
                    res??;
                }
                _ = ticker.tick() => {
                    let cur = progress.load(Ordering::Relaxed);
                    let delta = cur.saturating_sub(last_bytes);
                    if should_switch_channel(delta, last_check.elapsed(), &mut strikes) {
                        tasks.abort_all();
                        anyhow::bail!("channel_too_slow");
                    }
                    last_bytes = cur;
                    last_check = Instant::now();
                }
            }
        }
        let merging = PathBuf::from(format!("{}.merging", out_file.display()));
        let mut out = File::create(&merging).await?;
        for idx in 0..ranges.len() {
            let part = PathBuf::from(format!("{}.part.{idx}", out_file.display()));
            let mut src = File::open(&part).await?;
            tokio::io::copy(&mut src, &mut out).await?;
        }
        out.flush().await?;
        drop(out);
        tokio::fs::rename(&merging, out_file).await?;
        for idx in 0..ranges.len() {
            let part = PathBuf::from(format!("{}.part.{idx}", out_file.display()));
            let _ = tokio::fs::remove_file(part).await;
        }
        return Ok(());
    }

    let part = PathBuf::from(format!("{}.part", out_file.display()));
    let existing = tokio::fs::metadata(&part)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    let mut req = client.get(url);
    if existing > 0 {
        req = req.header(header::RANGE, format!("bytes={existing}-"));
    }
    let mut resp = req.send().await?;
    ensure!(resp.status().is_success(), "GET status {}", resp.status());
    let mut file = if existing > 0 && resp.status() == StatusCode::PARTIAL_CONTENT {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .open(&part)
            .await?;
        f.seek(SeekFrom::End(0)).await?;
        f
    } else {
        File::create(&part).await?
    };
    let mut last_bytes = 0u64;
    let mut last_check = Instant::now();
    let mut strikes = 0u8;
    loop {
        match tokio::time::timeout(SPEED_CHECK_INTERVAL, resp.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                progress.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                file.write_all(&chunk).await?;
                if last_check.elapsed() >= SPEED_CHECK_INTERVAL {
                    let cur = progress.load(Ordering::Relaxed);
                    let delta = cur.saturating_sub(last_bytes);
                    if should_switch_channel(delta, last_check.elapsed(), &mut strikes) {
                        let _ = file.flush().await;
                        anyhow::bail!("channel_too_slow");
                    }
                    last_bytes = cur;
                    last_check = Instant::now();
                }
            }
            Ok(Ok(None)) => break,
            Ok(Err(e)) => return Err(e.into()),
            Err(_) => {
                let cur = progress.load(Ordering::Relaxed);
                let delta = cur.saturating_sub(last_bytes);
                if should_switch_channel(delta, last_check.elapsed(), &mut strikes) {
                    let _ = file.flush().await;
                    anyhow::bail!("channel_stalled");
                }
                last_bytes = cur;
                last_check = Instant::now();
            }
        }
    }
    file.flush().await?;
    drop(file);
    tokio::fs::rename(&part, out_file).await?;
    Ok(())
}

async fn extract_archive(archive: &Path, dest: &Path) -> Result<()> {
    tokio::fs::create_dir_all(dest).await?;
    let mut cmd = tokio::process::Command::new("tar");
    cmd.arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let status = cmd.status().await?;
    ensure!(status.success(), "tar extract failed");
    Ok(())
}

async fn download_first_mirror(
    client: &Client,
    urls: &[String],
    archive: &Path,
    dest: &Path,
) -> bool {
    let ranked = probe_and_rank_channels(client, urls).await;
    for url in ranked {
        if download_resumable_concurrent(client, &url, archive, 4)
            .await
            .is_ok()
            && extract_archive(archive, dest).await.is_ok()
        {
            let _ = tokio::fs::remove_file(archive).await;
            return true;
        }
    }
    false
}

async fn install_missing(has_obscura: bool, has_chromium: bool) -> Result<()> {
    let dir = bin_dir()?;
    let cache_dir = dir.join(".cache");
    tokio::fs::create_dir_all(&cache_dir).await?;
    let client = build_client(Duration::from_secs(300))?;

    if !has_obscura {
        let mut urls = Vec::new();
        if let Ok(mirror) = std::env::var("DRJ_OBSCURA_MIRROR") {
            urls.push(mirror);
        }
        let asset_name = if cfg!(windows) {
            "obscura-windows-x86_64.zip"
        } else if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
            "obscura-macos-arm64.tar.gz"
        } else if cfg!(target_os = "macos") {
            "obscura-macos-x86_64.tar.gz"
        } else {
            "obscura-linux-x86_64.tar.gz"
        };
        if let Ok(resp) = client
            .get("https://api.github.com/repos/h4ckf0r0day/obscura/releases/latest")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            && let Ok(json) = resp.json::<Value>().await
            && let Some(assets) = json["assets"].as_array()
            && let Some(direct) = assets
                .iter()
                .find(|a| a["name"].as_str() == Some(asset_name))
                .and_then(|a| a["browser_download_url"].as_str())
        {
            urls.extend(github_mirror_candidates(direct));
        }
        let fallback_gh = format!(
            "https://github.com/h4ckf0r0day/obscura/releases/latest/download/{asset_name}"
        );
        urls.extend(github_mirror_candidates(&fallback_gh));
        urls.push(format!(
            "https://gitee.com/mirrors/obscura/releases/latest/download/{asset_name}"
        ));
        let archive = cache_dir.join(asset_name);
        let _ = download_first_mirror(&client, &urls, &archive, &dir.join("obscura")).await;
    }

    if !has_chromium {
        let plat = if cfg!(windows) {
            "win64"
        } else if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
            "mac-arm64"
        } else if cfg!(target_os = "macos") {
            "mac-x64"
        } else {
            "linux64"
        };
        let mut urls = Vec::new();
        if let Ok(mirror) = std::env::var("DRJ_CHROMIUM_MIRROR") {
            urls.push(mirror);
        }
        let mut version = None;
        for ver_url in [
            "https://registry.npmmirror.com/-/binary/chrome-for-testing/LATEST_RELEASE_STABLE",
            "https://googlechromelabs.github.io/chrome-for-testing/LATEST_RELEASE_STABLE",
        ] {
            if let Ok(resp) = client
                .get(ver_url)
                .timeout(Duration::from_secs(10))
                .send()
                .await
                && let Ok(text) = resp.text().await
            {
                let trimmed = text.trim();
                if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                    version = Some(trimmed.to_owned());
                    break;
                }
            }
        }
        if let Some(v) = version {
            urls.push(format!(
                "https://registry.npmmirror.com/-/binary/chrome-for-testing/{v}/{plat}/chrome-{plat}.zip"
            ));
            urls.push(format!(
                "https://storage.googleapis.com/chrome-for-testing-public/{v}/{plat}/chrome-{plat}.zip"
            ));
        }
        urls.push(format!(
            "https://gitee.com/mirrors/chromium-bin/releases/latest/download/chrome-{plat}.zip"
        ));
        let archive = cache_dir.join(format!("chrome-{plat}.zip"));
        let _ = download_first_mirror(&client, &urls, &archive, &dir).await;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_planner_covers_full_range_and_mirrors_include_gh_proxy() {
        assert_eq!(plan_chunks(10, 4), vec![(0, 2), (3, 5), (6, 8), (9, 9)]);
        let mirrors = github_mirror_candidates("https://github.com/a/b/releases/download/v1/x.zip");
        assert_eq!(mirrors.len(), 3);
        assert!(mirrors[1].starts_with("https://gh-proxy.com/"));
        assert!(mirrors[2].starts_with("https://ghfast.top/"));

        let mut strikes = 0;
        assert!(!should_switch_channel(1024, Duration::from_secs(3), &mut strikes));
        assert!(!should_switch_channel(1024, Duration::from_secs(3), &mut strikes));
        assert!(should_switch_channel(1024, Duration::from_secs(3), &mut strikes));
        assert!(!should_switch_channel(200_000, Duration::from_secs(3), &mut strikes));
        assert_eq!(strikes, 0);
    }
}
