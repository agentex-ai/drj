<h1 align="center">
  <img src="docs/assets/readme-hero.webp" width="960" alt="狄仁杰 · DiRenJie。明察万象，追本溯源。">
</h1>

<p align="center"><strong>The Zero-Config Web Intelligence Engine</strong></p>
<p align="center"><strong>简体中文</strong> · <a href="README.en.md">English</a></p>
<p align="center">
  <a href="#快速开始">快速开始</a> ·
  <a href="docs/USAGE.md">使用指南</a> ·
  <a href="docs/DESIGN.md">项目设计</a> ·
  <a href="docs/HOST-CAPABILITIES.md">宿主接入</a> ·
  <a href="#公开评测">公开评测</a>
</p>

狄仁杰是给 Agent 用的**零配置网页调查引擎**。它搜索公开网络，读取网页和 PDF，返回原文摘录、出处和可复查的证据。安装后即可使用内置能力，免 API Key、免第三方账号，搜索来源由狄仁杰自动选择。

> 用十秒查一下 Retry-After 有哪些合法格式，给我 RFC 原文

狄仁杰从 RFC 9110 取回这段原文。

> The Retry-After field value can be either an HTTP-date or a number of seconds to delay after receiving the response.

返回结果还带有快照 ID（`source_id`）和摘录在快照中的字节范围，供 Agent 逐字复核。 [RFC 9110 第 10.2.3 节](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3)

## 快速开始

### 让 Agent 安装

复制下面的提示词，发给支持 MCP 的 Agent。

```text
请在当前 Agent 的宿主中安装狄仁杰（DiRenJie）。

1. 确认 MCP 服务器实际运行环境的操作系统和 CPU 架构。从下方发布页的稳定版 Assets
   下载对应的预编译包。若缺少对应附件，告诉我缺少哪个平台的包。
   https://github.com/agentex-ai/drj/releases
2. 解压到用户目录下的固定位置，保留可执行权限。在宿主中注册名为 drj 的 stdio MCP
   服务器，命令填写可执行文件的绝对路径（Windows 用 drj.exe，macOS 和 Linux 用 drj）。
   启动参数留空，保留已有的 MCP 配置。
3. 重新加载后调用 web_task，传入 {"request":"查看运行状态"}。告诉我安装路径和验证结果。
   如果无法修改或重新加载配置，给我适用于当前宿主的配置片段和剩余步骤。
```

### 下载安装包

在版本的 Assets 列表中下载与系统和处理器匹配的安装包。 [GitHub Releases](https://github.com/agentex-ai/drj/releases)

| 平台 | 安装包 |
| --- | --- |
| Windows x64 | `drj-windows-x64.zip` |
| macOS Apple Silicon（M 系列） | `drj-macos-arm64.tar.gz` |
| macOS Intel | `drj-macos-x64.tar.gz` |
| Linux x64（x86_64） | `drj-linux-x64.tar.gz` |
| Linux ARM64（aarch64） | `drj-linux-arm64.tar.gz` |

Linux 安装包需要 glibc 2.35 或更新版本和 Fontconfig（Debian 或 Ubuntu 的 `libfontconfig1`）。

### 在 Mocon 中使用

1. 解压对应平台的安装包。macOS 和 Linux 可用 `tar -xzf <安装包路径>` 解压并保留执行权限。
2. 在 Mocon 的「插件 → 已安装」点「复制插件目录」，将解压出的整个 `drj` 目录放进去。
3. 点「重新加载」，在任务输入框选择「DiRenJie／狄仁杰」，输入上面的 RFC 问题。

### 在终端或其他 Agent 中使用

在解压出的 `drj` 目录里运行程序。程序接收一句中文或英文请求并输出 JSON。

```sh
./drj '用十秒查一下 Retry-After 有哪些合法格式，给我 RFC 原文'
```

在 Windows PowerShell 中使用 `./drj.exe`。

MCP 宿主以 stdio 启动安装包里的可执行文件（Windows 为 `drj.exe`，macOS 和 Linux 为 `drj`），启动参数留空。`web_task` 接收一个 `request` 字符串，其他工具可传入结构化参数。支持 Skills 的 Agent 可加载仓库提供的工具说明。 [MCP 调用](docs/USAGE.md#通过-mcp-调用) · [DRJ Skill](skills/drj/SKILL.md)

## 可以怎么用

| 任务 | 可以直接说 |
| --- | --- |
| 找官方资料 | 搜索 Cargo workspace 的配置，只查 doc.rust-lang.org，最多三条结果，不花钱 |
| 读 PDF 原文 | 读取 https://www.rfc-editor.org/rfc/rfc9309.pdf |
| 采集站点 | 限时二十秒爬取 https://books.toscrape.com/，最多三页，最多两层 |
| 检查网页变更 | 监控 https://doc.rust-lang.org/cargo/reference/workspaces.html |

PDF 摘录带页码。爬取可凭任务编号续跑，也可与上次采集结果比较。同一个监控请求首次保存基线，之后检查变化。 [证据核对、定时检查和参数](docs/USAGE.md)

## 按需接入更多能力

狄仁杰内置公开搜索与官方目录、HTTP 采集、正文提取、同源爬取和引文核验。它会根据任务选择来源，遇到超时、限流或正文缺失时尝试可用的获取方式，并报告缺失的内容。

默认研究用本地规则匹配 `v-for`、`Retry-After` 等完整技术名称。有相关的官方原文时，官方摘录排在前面，补充来源优先展示覆盖新查询词的段落。官方原文尚未覆盖问题时，默认结果会保留独立来源的佐证。中文查找会核对「哪些」「哪个」前后的内容，再根据官方证据决定是否提前返回。指定网址或在请求里写「查完所有候选」时会保留更多摘录。

宿主还可以授权独立的搜索、浏览器、正文采集、远程爬取和模型能力。狄仁杰发现并调用已授权的工具，服务账号与密钥由各自的插件或宿主管理。可为经过狄仁杰发出的宿主调用设定费用和 Token 上限。 [插件如何协作](docs/DESIGN.md#插件如何协作) · [Mocon 授权](docs/HOST-CAPABILITIES.md#在-mocon-授权)

## 公开评测

v0.29.4 在 Windows x64 上记录 520 条结果。各组加粗显示较优的成绩，持平值保留普通字体。搜索使用 DDGS 9.16.1（Yahoo），网页使用 Crawl4AI 0.9.6，PDF 使用 pypdf 7.2.0。 [语料、评测报告与复现](bench/README.md)

[![DRJ v0.29.4 重点测评，三栏朱红与灰色纵向柱状图](bench/reports/windows-x64-v0.29.4/benchmark-scores.png)](bench/reports/windows-x64-v0.29.4/benchmark-scores.png)

### 搜索

| 指标 | 主集 DRJ（48 题） | 主集 DDGS | 官方文档 DRJ（12 题） | 官方文档 DDGS |
|---|---:|---:|---:|---:|
| 可用率 | **100.0%** | 60.4% | **100.0%** | 50.0% |
| nDCG@10 | **76.8%** | 47.3% | **93.7%** | 46.8% |
| Recall@10 | **78.6%** | 48.9% | **95.8%** | 45.8% |
| 候选判定覆盖 | 30.4% | 9.8% | 10.0% | 7.1% |
| P50 毫秒 | **494** | 1,738 | **1,104** | 1,632 |
| P95 毫秒 | **2,105** | 2,260 | 2,166 | **1,785** |

[主集报告](bench/reports/windows-x64-v0.29.4/report.md) · [官方文档报告](bench/reports/windows-x64-v0.29.4-reference/report.md)

### 公网阅读与上下文体积

| 指标 | 主集 DRJ（24 页） | 主集 Crawl4AI | 扩展集 DRJ（24 页） | 扩展集 Crawl4AI |
|---|---:|---:|---:|---:|
| 可用率 | 100.0% | 100.0% | 95.8% | 95.8% |
| 正文片段召回 | 100.0% | 100.0% | **91.7%** | 72.9% |
| 正文噪声率 | **4.2%** | 58.3% | **15.0%** | 85.0% |
| P50 毫秒 | **558** | 13,773 | **730** | 12,347 |
| P95 毫秒 | **1,644** | 21,771 | **2,073** | 16,674 |
| 上下文统计配对页数 | 24 | 24 | 23 | 23 |
| 正文 P50 字节 | **19,240** | 20,000 | 20,000 | 20,000 |
| 正文 P50 Token | **4,463** | 5,658 | **4,776** | 5,498 |
| 正文 P95 Token | **6,457** | 6,562 | **6,296** | 7,590 |

扩展集覆盖 9 种语言。默认工具端模型调用为 0。上下文 Token 使用 `o200k_base` 估算两款工具均返回正文的配对页，统计范围为 Markdown 正文。Agent 会话总用量以宿主模型记录为准。

[扩展阅读报告](bench/reports/windows-x64-v0.29.4-reading/report.md) · [主集 Token 明细](bench/reports/windows-x64-v0.29.4/read-cost.csv) · [扩展集 Token 明细](bench/reports/windows-x64-v0.29.4-reading/read-cost.csv)

### 固定 HTML 正文提取（130 页）

| 指标 | DRJ | Crawl4AI |
|---|---:|---:|
| 可用率 | 98.5% | **100.0%** |
| 正文精确率 | **84.8%** | 70.5% |
| 正文召回 | 97.5% | **98.7%** |
| 正文 F1 | **89.1%** | 78.3% |
| P50 毫秒 | **22.74** | 48.53 |
| P95 毫秒 | 288.86 | **211.29** |

[Mozilla Readability 同轮报告](bench/reports/windows-x64-v0.29.4-readability/report.md)

### 爬取（3 站）

| 指标 | DRJ | Crawl4AI |
|---|---:|---:|
| 可用率 | 100.0% | 100.0% |
| 目标页覆盖率 | **77.8%** | 66.7% |
| 重复页比例 | **0.0%** | 8.3% |
| 平均超出页数 | **0.00** | 0.67 |
| P50 毫秒 | **16,312** | 19,449 |
| P95 毫秒 | **16,341** | 20,557 |

[爬取报告](bench/reports/windows-x64-v0.29.4/report.md)

### PDF 正文提取（5 份文件）

| 指标 | DRJ | pypdf |
|---|---:|---:|
| 可用率 | 100.0% | 100.0% |
| 正文片段召回 | 100.0% | 100.0% |
| 正文噪声率 | — | — |
| P50 毫秒 | **149** | 834 |
| P95 毫秒 | **427** | 9,519 |

提取器使用相同的文件字节，耗时从提取器启动到正文返回。

[PDF 专项报告](bench/reports/windows-x64-v0.29.4-pdf/report.md)

### DRJ 研究自测

| 指标 | 公网自动（12 题） | 公网指定来源 | PDF 自动（2 题） | PDF 指定来源 |
|---|---:|---:|---:|---:|
| 可用率 | 100.0% | 100.0% | 100.0% | 100.0% |
| 研究质量分 | 87.1% | **89.3%** | 93.6% | **97.0%** |
| 证据 F1 | 66.8% | **83.9%** | 78.6% | **90.0%** |
| 证据精确率 | 56.8% | **79.2%** | 70.0% | **83.3%** |
| 证据召回 | 91.7% | 91.7% | 100.0% | 100.0% |
| 引文逐字核验率 | 100.0% | 100.0% | 100.0% | 100.0% |
| 参考片段命中率 | **95.8%** | 91.7% | 100.0% | 100.0% |
| 完整证据命中率 | 25.0% | **58.3%** | 50.0% | 50.0% |
| 已核验 PDF 页码召回 | — | — | 0.0% | **100.0%** |
| P50 毫秒 | 2,038 | **432** | 2,364 | **1,048** |
| P95 毫秒 | 3,368 | **1,549** | 2,648 | **1,624** |

自动模式只给问题，指定来源模式同时给参考 URL。PDF 页码只在 PDF 专项中评分。

[公网研究逐样本评分](bench/reports/windows-x64-v0.29.4/scored.jsonl) · [PDF 引文逐样本评分](bench/reports/windows-x64-v0.29.4-pdf/scored.jsonl)

[MIT 许可证](LICENSE)

<sub>头图人物取自费城艺术博物馆藏《名人画像册》中的狄仁杰像，经裁切与着色。 <a href="https://commons.wikimedia.org/wiki/File:Portraits_of_Famous_Men_-_Di_Renjie.jpg">原图（公有领域）</a></sub>
