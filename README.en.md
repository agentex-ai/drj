<h1 align="center">
  <img src="docs/assets/readme-hero.webp" width="960" alt="DiRenJie (狄仁杰). Follow the evidence to its source.">
</h1>

<p align="center"><strong>The Zero-Config Web Intelligence Engine</strong></p>
<p align="center"><a href="README.md">简体中文</a> · <strong>English</strong></p>
<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="docs/USAGE.md">Usage guide (中文)</a> ·
  <a href="docs/DESIGN.md">Design (中文)</a> ·
  <a href="docs/HOST-CAPABILITIES.md">Host integration (中文)</a> ·
  <a href="#public-benchmarks">Public benchmarks</a>
</p>

DiRenJie gives AI agents a **zero-config way to investigate the public web**. It finds sources, reads web pages and PDFs, and returns verbatim excerpts with evidence the agent can verify. The built-in tools work as soon as you install them. DiRenJie selects search sources automatically, with no API keys or third-party accounts required.

> Within 10 seconds, research “What formats does Retry-After accept?” and cite the official RFC.

DiRenJie retrieves this passage from RFC 9110.

> The Retry-After field value can be either an HTTP-date or a number of seconds to delay after receiving the response.

The result includes a snapshot ID (`source_id`) and the excerpt’s byte range in that snapshot, so the agent can verify the quote word for word. [RFC 9110, section 10.2.3](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3)

## Quick start

### Let your agent install it

Copy the prompt below and paste it into an agent that supports MCP.

```text
Install DiRenJie in the current agent's MCP host.

1. Identify the OS and CPU architecture where the MCP server will run. Download the matching
   prebuilt package from the Assets of a stable release below. Tell me if that asset is missing.
   https://github.com/agentex-ai/drj/releases
2. Extract the package to a permanent location in the user's home directory and preserve
   executable permissions. DiRenJie is zero-config: do not create drj.config or any extra
   configuration file, and no API key or environment variables are required.
3. Register a stdio MCP server named drj directly in the host's MCP config (for Antigravity,
   write mcpServers.drj in ~/.gemini/antigravity/mcp_config.json): set command to the
   executable's absolute path (drj.exe on Windows, drj on macOS and Linux), leave args as [],
   and preserve existing MCP entries.
4. Reload the config and call web_task with {"request":"show runtime status"}. Report the
   installation path and verification result. If you cannot edit or reload the config,
   give me the configuration snippet for the current host and the remaining steps.
```

### Download

Choose the package for your operating system and processor under Assets. [GitHub Releases](https://github.com/agentex-ai/drj/releases)

| Platform | Package |
| --- | --- |
| Windows x64 | `drj-windows-x64.zip` |
| macOS Apple Silicon (M series) | `drj-macos-arm64.tar.gz` |
| macOS Intel | `drj-macos-x64.tar.gz` |
| Linux x64 (x86_64) | `drj-linux-x64.tar.gz` |
| Linux ARM64 (aarch64) | `drj-linux-arm64.tar.gz` |

The Linux packages require glibc 2.35 or later (the Windows binary is ~7 MB; pass `--features blitz` when building from source if needed).

### Use it in a terminal or with an agent

Run the executable from the extracted `drj` directory. It takes one request in English or Chinese and returns JSON.

```sh
./drj 'Within 10 seconds, research “What formats does Retry-After accept?” and cite the official RFC.'
```

In Windows PowerShell, use `./drj.exe`.

For MCP, configure the host to launch the packaged executable over stdio with no arguments. Use `drj.exe` on Windows and `drj` on macOS and Linux. Pass a single `request` string to `web_task`, or use the structured tools for explicit parameters. Agents that support Skills can load the DRJ Skill. [MCP usage (中文)](docs/USAGE.md#通过-mcp-调用) · [DRJ Skill](skills/drj/SKILL.md)

## What you can do

| Task | Example request |
| --- | --- |
| Find official documentation | Search for Cargo workspace configuration only on doc.rust-lang.org, at most 3 results, zero cost |
| Read a PDF | Read https://www.rfc-editor.org/rfc/rfc9309.pdf |
| Crawl a site | Within 20 seconds, crawl https://books.toscrape.com/, at most 3 pages, at most 2 levels |
| Check a page for changes | Monitor https://doc.rust-lang.org/cargo/reference/workspaces.html |

PDF excerpts include page numbers. You can resume a crawl by job ID or compare its results with an earlier crawl. The first monitoring request saves a baseline, and later requests for the same page check for changes. [Evidence verification, scheduled checks, and tool parameters (中文)](docs/USAGE.md)

## Built-in and optional capabilities

DiRenJie includes public web search, official documentation indexes, HTTP fetching, text extraction, same-origin crawling, and quote verification. It selects sources for the task, tries available alternatives when a request times out, hits a rate limit, or returns no readable text, and reports gaps in the results.

### Full-version advantages

- **Zero-config out of the box**: **No `drj.config`, no API keys, and no environment variables required**—a single binary works via CLI or stdio MCP in any agent host.
- **Concurrent batch search & domestic CN routing**: `web_search` supports **1–8 parallel `queries`**; Chinese queries **automatically route through direct domestic engines** (`baidu_cn`, `sogou_cn`, `so360_cn`, `toutiao_cn`) with dynamic Top-3 health ranking; **follows system proxy by default with automatic `no_proxy` retry** and **4-tier raced HTTPDNS** (Cloudflare Worker + AliDNS + DNSPod + `1.1.1.1`).
- **Multi-tier local extraction ladder & auto-downloader**: Falls back across **`SiteAdapter -> WebR -> Chromium -> HttpBrowser -> Chrome Relay`**, with a built-in **speed-tested, resumable browser downloader** (`gh-proxy` / `gitee` / `npmmirror` fallbacks).
- **Pure-Rust site adapters & expanded vertical sources**: **Browser-free native structured extraction** for Zhihu, Xiaohongshu, Bilibili (video, comments, subtitles), YouTube subtitles, V2EX, Reddit, Hacker News, and `__NEXT_DATA__`, plus `36kr_rss`, `ithome_rss`, `sspai_rss`, `arstechnica_rss`, `openalex`, `arxiv`, `bilibili_video`, `v2ex_hot`, and `github_repos`.
- **Native OCR & offline ASR**: Built-in **Windows WinRT OCR / macOS Vision OCR** and **pure-Rust 16 kHz mono WAV resampling + 45 s segmentation + OS offline speech recognition** (macOS requires Siri & Dictation enabled; Linux unsupported).
- **Slim single binary & SQLite-free storage**: Uses **in-memory caches + atomic JSON / file-locked JSONL** (`DRJ_TRACE_JSONL=1` optional trace), yielding a **~7 MB** Windows release binary.

Research uses local rules to match exact technical terms such as `v-for` and `Retry-After`. Relevant excerpts from official documentation appear first. Supplementary sources are ranked by the parts of the query they help cover, and independent evidence can fill gaps in official sources. In Chinese queries, DiRenJie checks the wording around question terms such as 「哪些」 and 「哪个」 before deciding whether the official evidence is sufficient. Specify URLs or ask it to “check every candidate” to collect more excerpts.

## Public benchmarks

v0.29.8 reran High Availability & Relay (14 scenarios × 5 runs = 70 runs), the 130-page offline Mozilla Readability suite, **WebR fallback runtime benchmarks**, and a **6-condition isolated `SKILL.md` ablation study** on Windows x64, alongside the existing search/live-reading/offline-PDF/crawl/research corpora. Bold marks the stronger value within each comparison. The baselines are DDGS 9.16.1 (Yahoo), Crawl4AI 0.9.6 and pypdf 7.2.0. The README uses static PNG charts for consistent GitHub rendering, and detailed tables are collapsed by default. [Datasets, benchmark reports and reproduction](bench/README.md)

[![v0.29.8 benchmark highlights](docs/assets/bench/v0.29.8-benchmark-scores.en.png)](docs/assets/bench/v0.29.8-benchmark-scores.en.png)

### High availability and Relay

[![v0.29.8 high-availability and Relay latency and pass rate](docs/assets/bench/v0.29.8-ha-relay.en.png)](docs/assets/bench/v0.29.8-ha-relay.en.png)

All 14 scenarios passed across 70 runs (100%). Single-run P50 is **0.59–1.34 ms** and P95 is **0.62–2.32 ms**.

<details>
<summary>Show the high-availability and Relay table (14 scenarios · 70 runs)</summary>

| Scenario | P50 ms | P95 ms | Pass rate |
|---|---:|---:|---:|
| Profile isolation | 1.34 | 2.32 | 100% |
| Engine validation | 1.16 | 1.22 | 100% |
| Challenge classification | 1.24 | 1.49 | 100% |
| Challenge without engine replay | 0.81 | 0.91 | 100% |
| Retryable engine fallback | 0.79 | 0.81 | 100% |
| Existing target no replay | 0.84 | 0.93 | 100% |
| Non-retryable error no fallback | 0.87 | 0.89 | 100% |
| Family-node handoff | 0.85 | 0.88 | 100% |
| Failed handoff no replay | 0.79 | 0.83 | 100% |
| Relay session snapshot | 0.71 | 0.72 | 100% |
| Empty session list | 0.70 | 0.71 | 100% |
| Session browser read | 0.66 | 0.82 | 100% |
| Site authorization denied | 0.64 | 0.69 | 100% |
| Missing browser capability | 0.59 | 0.62 | 100% |

</details>

### Search

<details>
<summary>Show the search table (48 main queries · 12 official docs)</summary>

| Metric | Main DRJ (48 queries) | Main DDGS | Official docs DRJ (12 queries) | Official docs DDGS |
|---|---:|---:|---:|---:|
| Availability | **100.0%** | 39.6% | **100.0%** | 33.3% |
| nDCG@10 | **76.7%** | 0.0% | **96.8%** | 0.0% |
| Recall@10 | **77.5%** | 0.0% | **95.8%** | 0.0% |
| Judgment coverage | 28.3% | 0.3% | 22.5% | 0.0% |
| P50 ms | **452** | 1,526 | **909** | 1,580 |
| P95 ms | **1,725** | 1,769 | 2,230 | **1,972** |

During this rerun, the DDGS Yahoo backend returned no results on 29/48 main queries and 8/12 official-docs queries, and no judged positives on the remainder.

</details>

### Live reading and context size

<details>
<summary>Show the live reading and context table (24 main · 24 expanded)</summary>

| Metric | Main DRJ (24 pages) | Main Crawl4AI | Expanded DRJ (24 pages) | Expanded Crawl4AI |
|---|---:|---:|---:|---:|
| Availability | 100.0% | 100.0% | 95.8% | 95.8% |
| Passage recall | 100.0% | 100.0% | **91.7%** | 72.9% |
| Noise rate | **4.2%** | 58.3% | **10.0%** | 85.0% |
| P50 ms | **529** | 8,634 | **962** | 8,838 |
| P95 ms | **1,557** | 10,597 | **4,139** | 16,883 |
| Paired pages for context measurement | 24 | 24 | 23 | 23 |
| Markdown P50 bytes | **18,911** | 20,000 | 20,000 | 20,000 |
| Markdown P50 tokens | **4,463** | 5,658 | **4,776** | 5,498 |
| Markdown P95 tokens | **5,514** | 6,564 | **6,296** | 7,522 |

The expanded suite covers nine languages. Default benchmark runs make zero model calls from the tools. Context tokens are estimated with `o200k_base` on paired pages with Markdown from both tools. The host model records total Agent session usage.

</details>

### Fixed HTML extraction (130 pages)

<details>
<summary>Show the fixed HTML table (130 Mozilla Readability pages)</summary>

| Metric | DRJ | Crawl4AI |
|---|---:|---:|
| Availability | 100.0% | 100.0% |
| Main-text precision | **87.9%** | 70.5% |
| Main-text recall | **98.8%** | 98.7% |
| Main-text F1 | **91.7%** | 78.3% |
| P50 ms | **8.31** | 48.97 |
| P95 ms | **31.38** | 185.99 |

Both tools read the same Mozilla Readability HTML archive on Windows x64. Metrics are scored per page and averaged over all 130 pages. [Run configuration](bench/data/readability/run.json) · [Per-page results](bench/data/readability/samples.jsonl)

</details>

### WebR & `SKILL.md` ablation (v0.29.8)

[![v0.29.8 WebR and SKILL.md ablation benchmarks](docs/assets/bench/v0.29.8-webr-ablation.en.png)](docs/assets/bench/v0.29.8-webr-ablation.en.png)

<details>
<summary>Show WebR runtime & 6-condition isolated SKILL.md ablation table</summary>

- **WebR (`webrd.exe`)**: Portable binary **`2.24 MiB`** (`2,344,960` B vs Lightpanda ~74 MB / Chromium ~300 MB), cold start `1,181.16 ms`, warm JS SPA P50 **`135.14 ms`**, external-CSS `display: none` / `visibility: hidden` **0% leak**; `nytimes-1` (`309,181` B) compressed to `5,102` B (1.65%).

| `SKILL.md` Ablation Condition | Tool Calls | 4xx Errors | Error Rate | Est. Resp Tokens |
|---|---:|---:|---:|---:|
| **C1: Full `SKILL.md`** | **12** | **0** | **0.0%** | **473** |
| C3: − §2 Structured & Handoff | 14 | 1 | 7.1% | 535 |
| C2: − §1 `web_task` Entrypoint | 15 | 3 | 20.0% | 534 |
| C5: − §4 `web_crawl` & `web_monitor` | 15 | 3 | 20.0% | 519 |
| C4: − §3 `web_evidence` Rules | 17 | 5 | 29.4% | 567 |
| C0: No `SKILL.md` | 26 | 13 | 50.0% | 739 |

</details>

### New feature offline benchmarks (v0.29.8)

[![v0.29.8 new feature offline benchmark cards](docs/assets/bench/v0.29.8-offline-features.en.png)](docs/assets/bench/v0.29.8-offline-features.en.png)

<details>
<summary>Show new-feature offline benchmarks (SiteAdapter · audio resampling · JSONL store · offline PDF)</summary>

| Item | Samples / iters | Mean / P50 or size | Notes |
|---|---:|---:|---|
| Pure-Rust `SiteAdapter` extraction | 200 | **67.2 μs** (0.07 ms) | Bilibili/YouTube subtitles, Zhihu, XHS, Reddit, HN, `__NEXT_DATA__` |
| CN 4-engine parser + Top-3 ranking | 200 | **17.1 μs** (0.02 ms) | Baidu / Sogou / 360 / Toutiao HTML parsing & health ranking |
| 16 kHz mono WAV resampling & segmentation | 20 | **6.21 ms** | 10 s 48 kHz stereo WAV -> 16 kHz mono + 45 s segments |
| Zero-SQLite JSONL snapshot read/write | 100 | **1.53 ms** | Atomic write + in-memory cache reload check |
| Offline PDF extraction (`drj-f1040-repro.pdf`) | 5 | **121.85 ms** (pypdf 7.2.0: 269.49 ms) | Identical IRS 1040 PDF bytes |
| Release binary size (`drj.exe`) | — | **6.97 MB** (8-chunk plan: 0.23 μs) | Slim single-binary build (`opt-level="s"` + LTO) |

</details>

### Crawling (3 sites)

<details>
<summary>Show the crawling table (3 sites)</summary>

| Metric | DRJ | Crawl4AI |
|---|---:|---:|
| Availability | 100.0% | 100.0% |
| Target-page coverage | **77.8%** | 66.7% |
| Duplicate page rate | **0.0%** | 8.3% |
| Mean pages over budget | **0.00** | 0.67 |
| P50 ms | 14,357 | **12,802** |
| P95 ms | **14,358** | 14,820 |

</details>

### PDF extraction (5 files)

<details>
<summary>Show the PDF extraction table (5 files)</summary>

| Metric | DRJ | pypdf |
|---|---:|---:|
| Availability | 100.0% | 100.0% |
| Passage recall | 100.0% | 100.0% |
| Noise rate | — | — |
| P50 ms | **119** | 705 |
| P95 ms | **371** | 8,786 |

Both extractors receive identical file bytes. Latency runs from extractor startup to text output.

</details>

### DRJ research self-tests

<details>
<summary>Show the research self-test table (12 live · 2 PDF)</summary>

| Metric | Live automatic (12 questions) | Live with sources | PDF automatic (2 questions) | PDF with sources |
|---|---:|---:|---:|---:|
| Availability | 100.0% | 100.0% | 100.0% | 100.0% |
| Research quality | 88.3% | **89.3%** | 97.0% | 97.0% |
| Evidence F1 | 70.6% | **83.9%** | 90.0% | 90.0% |
| Evidence precision | 62.0% | **79.2%** | 83.3% | 83.3% |
| Evidence recall | 91.7% | 91.7% | 100.0% | 100.0% |
| Exact quote verification | 100.0% | 100.0% | 100.0% | 100.0% |
| Reference passage hit rate | **95.8%** | 91.7% | 100.0% | 100.0% |
| Fully grounded results | 33.3% | **58.3%** | 50.0% | 50.0% |
| Verified PDF page recall | — | — | 0.0% | **100.0%** |
| P50 ms | 1,358 | **369** | 1,534 | **1,097** |
| P95 ms | 2,770 | **1,774** | 1,868 | **1,107** |

Automatic runs receive the question. Runs with specified sources also receive reference URLs. Verified PDF page recall is scored in the PDF suite.

</details>

### Reproduction

- [High-availability and Relay results (with Mermaid charts)](bench/USABILITY-RESULTS-20261209.md)
- [Open-source comparison and completion matrix](bench/COMPETITIVE.md)
- [Benchmark reproduction guide and archive](bench/README.md)

[MIT License](LICENSE)

<sub>The banner uses a cropped and recolored image of <em>Portraits of Famous Men: Di Renjie</em> from the Philadelphia Museum of Art collection. <a href="https://commons.wikimedia.org/wiki/File:Portraits_of_Famous_Men_-_Di_Renjie.jpg">Original public-domain image</a></sub>

