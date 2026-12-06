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
   executable permissions. Register a stdio MCP server named drj using the executable's
   absolute path (drj.exe on Windows, drj on macOS and Linux). Pass no startup arguments
   and preserve the existing MCP configuration.
3. Reload the config and call web_task with {"request":"show runtime status"}. Report the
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

The Linux packages require glibc 2.35 or later and Fontconfig (`libfontconfig1` on Debian or Ubuntu).

### Use it in Mocon

1. Extract the package for your platform. On macOS and Linux, `tar -xzf <package-path>` preserves executable permissions.
2. In Mocon, go to **Plugins → Installed** (插件 → 已安装) and click **Copy plugin directory** (复制插件目录). Place the entire extracted `drj` folder in that directory.
3. Click **Reload** (重新加载), select **DiRenJie／狄仁杰** in the task composer, and enter the RFC question above.

### Use it in a terminal or with another agent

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

Research uses local rules to match exact technical terms such as `v-for` and `Retry-After`. Relevant excerpts from official documentation appear first. Supplementary sources are ranked by the parts of the query they help cover, and independent evidence can fill gaps in official sources. In Chinese queries, DiRenJie checks the wording around question terms such as 「哪些」 and 「哪个」 before deciding whether the official evidence is sufficient. Specify URLs or ask it to “check every candidate” to collect more excerpts.

Hosts can also grant access to independent search, browser, content extraction, remote crawling, and model tools. DiRenJie discovers and calls the tools the host authorizes. Service accounts and credentials stay with the host or plugin that uses them. You can set spending and token limits for host calls made through DiRenJie. [Plugin architecture (中文)](docs/DESIGN.md#插件如何协作) · [Mocon permissions (中文)](docs/HOST-CAPABILITIES.md#在-mocon-授权)

## Public benchmarks

v0.29.4 recorded 520 results on Windows x64. Bold marks the stronger value within each comparison. Equal values use regular type. The baselines are DDGS 9.16.1 (Yahoo), Crawl4AI 0.9.6 and pypdf 7.2.0. [Datasets, benchmark reports and reproduction](bench/README.md)

[![DRJ v0.29.4 headline scores in a three-column vermilion and gray bar chart](bench/reports/windows-x64-v0.29.4/benchmark-scores.png)](bench/reports/windows-x64-v0.29.4/benchmark-scores.png)

### Search

| Metric | Main DRJ (48 queries) | Main DDGS | Official docs DRJ (12 queries) | Official docs DDGS |
|---|---:|---:|---:|---:|
| Availability | **100.0%** | 60.4% | **100.0%** | 50.0% |
| nDCG@10 | **76.8%** | 47.3% | **93.7%** | 46.8% |
| Recall@10 | **78.6%** | 48.9% | **95.8%** | 45.8% |
| Judgment coverage | 30.4% | 9.8% | 10.0% | 7.1% |
| P50 ms | **494** | 1,738 | **1,104** | 1,632 |
| P95 ms | **2,105** | 2,260 | 2,166 | **1,785** |

[Main benchmark report](bench/reports/windows-x64-v0.29.4/report.md) · [Official-documentation report](bench/reports/windows-x64-v0.29.4-reference/report.md)

### Live reading and context size

| Metric | Main DRJ (24 pages) | Main Crawl4AI | Expanded DRJ (24 pages) | Expanded Crawl4AI |
|---|---:|---:|---:|---:|
| Availability | 100.0% | 100.0% | 95.8% | 95.8% |
| Passage recall | 100.0% | 100.0% | **91.7%** | 72.9% |
| Noise rate | **4.2%** | 58.3% | **15.0%** | 85.0% |
| P50 ms | **558** | 13,773 | **730** | 12,347 |
| P95 ms | **1,644** | 21,771 | **2,073** | 16,674 |
| Paired pages for context measurement | 24 | 24 | 23 | 23 |
| Markdown P50 bytes | **19,240** | 20,000 | 20,000 | 20,000 |
| Markdown P50 tokens | **4,463** | 5,658 | **4,776** | 5,498 |
| Markdown P95 tokens | **6,457** | 6,562 | **6,296** | 7,590 |

The expanded suite covers nine languages. Default benchmark runs make zero model calls from the tools. Context tokens are estimated with `o200k_base` on paired pages with Markdown from both tools. The host model records total Agent session usage.

[Expanded reading report](bench/reports/windows-x64-v0.29.4-reading/report.md) · [Main context-token samples](bench/reports/windows-x64-v0.29.4/read-cost.csv) · [Expanded context-token samples](bench/reports/windows-x64-v0.29.4-reading/read-cost.csv)

### Fixed HTML extraction (130 pages)

| Metric | DRJ | Crawl4AI |
|---|---:|---:|
| Availability | 98.5% | **100.0%** |
| Main-text precision | **84.8%** | 70.5% |
| Main-text recall | 97.5% | **98.7%** |
| Main-text F1 | **89.1%** | 78.3% |
| P50 ms | **22.74** | 48.53 |
| P95 ms | 288.86 | **211.29** |

[Mozilla Readability report](bench/reports/windows-x64-v0.29.4-readability/report.md)

### Crawling (3 sites)

| Metric | DRJ | Crawl4AI |
|---|---:|---:|
| Availability | 100.0% | 100.0% |
| Target-page coverage | **77.8%** | 66.7% |
| Duplicate page rate | **0.0%** | 8.3% |
| Mean pages over budget | **0.00** | 0.67 |
| P50 ms | **16,312** | 19,449 |
| P95 ms | **16,341** | 20,557 |

[Crawling report](bench/reports/windows-x64-v0.29.4/report.md)

### PDF extraction (5 files)

| Metric | DRJ | pypdf |
|---|---:|---:|
| Availability | 100.0% | 100.0% |
| Passage recall | 100.0% | 100.0% |
| Noise rate | — | — |
| P50 ms | **149** | 834 |
| P95 ms | **427** | 9,519 |

Both extractors receive identical file bytes. Latency runs from extractor startup to text output.

[PDF benchmark report](bench/reports/windows-x64-v0.29.4-pdf/report.md)

### DRJ research self-tests

| Metric | Live automatic (12 questions) | Live with sources | PDF automatic (2 questions) | PDF with sources |
|---|---:|---:|---:|---:|
| Availability | 100.0% | 100.0% | 100.0% | 100.0% |
| Research quality | 87.1% | **89.3%** | 93.6% | **97.0%** |
| Evidence F1 | 66.8% | **83.9%** | 78.6% | **90.0%** |
| Evidence precision | 56.8% | **79.2%** | 70.0% | **83.3%** |
| Evidence recall | 91.7% | 91.7% | 100.0% | 100.0% |
| Exact quote verification | 100.0% | 100.0% | 100.0% | 100.0% |
| Reference passage hit rate | **95.8%** | 91.7% | 100.0% | 100.0% |
| Fully grounded results | 25.0% | **58.3%** | 50.0% | 50.0% |
| Verified PDF page recall | — | — | 0.0% | **100.0%** |
| P50 ms | 2,038 | **432** | 2,364 | **1,048** |
| P95 ms | 3,368 | **1,549** | 2,648 | **1,624** |

Automatic runs receive the question. Runs with specified sources also receive reference URLs. Verified PDF page recall is scored in the PDF suite.

[Live research scores](bench/reports/windows-x64-v0.29.4/scored.jsonl) · [PDF research scores](bench/reports/windows-x64-v0.29.4-pdf/scored.jsonl)

[MIT License](LICENSE)

<sub>The banner uses a cropped and recolored image of <em>Portraits of Famous Men: Di Renjie</em> from the Philadelphia Museum of Art collection. <a href="https://commons.wikimedia.org/wiki/File:Portraits_of_Famous_Men_-_Di_Renjie.jpg">Original public-domain image</a></sub>
