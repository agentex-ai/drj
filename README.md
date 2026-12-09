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

v0.29.6 全量回归在 Windows x64 上重新运行了同一套公网主集、官方文档搜索、扩展阅读、固定 HTML 和 PDF 共 520 条记录，另含 14 个高可用与 Relay 场景共 70 次运行。各组加粗显示较优的成绩。对照基线为 DDGS 9.16.1（Yahoo）、Crawl4AI 0.9.6 和 pypdf 7.2.0。首页图表全部采用稳定的 PNG 输出，Mermaid 交互图表保留在独立结果文档中，详细表格默认折叠。 [语料、评测报告与复现](bench/README.md)

[![v0.29.6 全量回归测评重点分数](docs/assets/bench/v0.29.6-benchmark-scores.png)](docs/assets/bench/v0.29.6-benchmark-scores.png)

### 高可用与 Relay

[![v0.29.6 高可用与 Relay 场景耗时与通过率](docs/assets/bench/v0.29.6-ha-relay.png)](docs/assets/bench/v0.29.6-ha-relay.png)

14 个场景共运行 70 次，全部通过（100%）。可重试引擎回退 P95 为 169.7 ms，家庭节点会话交接 P95 为 254.0 ms，交接失败不重放 P95 为 155.0 ms。

<details>
<summary>展开高可用与 Relay 详细表格（14 个场景 · 70 次运行）</summary>

| 场景 | P50 ms | P95 ms | 通过率 |
|---|---:|---:|---:|
| Profile 隔离 | 137.7 | 142.1 | 100% |
| 引擎参数校验 | 139.9 | 142.2 | 100% |
| 挑战页识别 | 155.1 | 163.7 | 100% |
| 挑战页不重放引擎 | 150.8 | 152.1 | 100% |
| 可重试引擎回退 | 160.1 | 169.7 | 100% |
| 已有目标不重放 | 148.9 | 154.1 | 100% |
| 不可重试错误不回退 | 147.8 | 163.2 | 100% |
| 家庭节点会话交接 | 149.0 | 254.0 | 100% |
| 交接失败不重放 | 151.6 | 155.0 | 100% |
| Relay 会话快照 | 148.8 | 164.9 | 100% |
| 空会话列表 | 147.8 | 160.1 | 100% |
| 会话浏览器读取 | 148.9 | 160.0 | 100% |
| 授权站点拒绝 | 142.2 | 153.1 | 100% |
| 缺失浏览器能力 | 135.0 | 138.0 | 100% |

</details>

### 搜索

<details>
<summary>展开搜索详细表格（主集 48 题 · 官方文档 12 题）</summary>

| 指标 | 主集 DRJ（48 题） | 主集 DDGS | 官方文档 DRJ（12 题） | 官方文档 DDGS |
|---|---:|---:|---:|---:|
| 可用率 | **100.0%** | 39.6% | **100.0%** | 33.3% |
| nDCG@10 | **76.7%** | 0.0% | **96.8%** | 0.0% |
| Recall@10 | **77.5%** | 0.0% | **95.8%** | 0.0% |
| 候选判定覆盖 | 28.3% | 0.3% | 22.5% | 0.0% |
| P50 毫秒 | **452** | 1,526 | **909** | 1,580 |
| P95 毫秒 | **1,725** | 1,769 | 2,230 | **1,972** |

本轮复测中 DDGS 的 Yahoo 后端在主集 29/48 题和官方文档 8/12 题返回空结果，其余返回未命中已判正例。

</details>

### 公网阅读与上下文体积

<details>
<summary>展开公网阅读与上下文详细表格（主集 24 页 · 扩展集 24 页）</summary>

| 指标 | 主集 DRJ（24 页） | 主集 Crawl4AI | 扩展集 DRJ（24 页） | 扩展集 Crawl4AI |
|---|---:|---:|---:|---:|
| 可用率 | 100.0% | 100.0% | 95.8% | 95.8% |
| 正文片段召回 | 100.0% | 100.0% | **91.7%** | 72.9% |
| 正文噪声率 | **4.2%** | 58.3% | **10.0%** | 85.0% |
| P50 毫秒 | **529** | 8,634 | **962** | 8,838 |
| P95 毫秒 | **1,557** | 10,597 | **4,139** | 16,883 |
| 上下文统计配对页数 | 24 | 24 | 23 | 23 |
| 正文 P50 字节 | **18,911** | 20,000 | 20,000 | 20,000 |
| 正文 P50 Token | **4,463** | 5,658 | **4,776** | 5,498 |
| 正文 P95 Token | **5,514** | 6,564 | **6,296** | 7,522 |

扩展集覆盖 9 种语言。默认工具端模型调用为 0。上下文 Token 使用 `o200k_base` 估算两款工具均返回正文的配对页，统计范围为 Markdown 正文。Agent 会话总用量以宿主模型记录为准。

</details>

### 固定 HTML 正文提取（130 页）

<details>
<summary>展开固定 HTML 详细表格（130 页 Mozilla Readability 归档）</summary>

| 指标 | DRJ | Crawl4AI |
|---|---:|---:|
| 可用率 | 98.5% | **100.0%** |
| 正文精确率 | **86.6%** | 70.5% |
| 正文召回 | 97.5% | **98.7%** |
| 正文 F1 | **90.4%** | 78.3% |
| P50 毫秒 | **18.99** | 40.49 |
| P95 毫秒 | 183.57 | **166.05** |

两款工具读取同一份 Mozilla Readability HTML 归档，按页计算后对 130 页等权平均。 [运行配置](bench/data/readability/run.json) · [逐页结果](bench/data/readability/samples.jsonl)

</details>

### 爬取（3 站）

<details>
<summary>展开站点爬取详细表格（3 站）</summary>

| 指标 | DRJ | Crawl4AI |
|---|---:|---:|
| 可用率 | 100.0% | 100.0% |
| 目标页覆盖率 | **77.8%** | 66.7% |
| 重复页率 | **0.0%** | 8.3% |
| 超预算均值页数 | **0.00** | 0.67 |
| P50 毫秒 | 14,357 | **12,802** |
| P95 毫秒 | **14,358** | 14,820 |

</details>

### PDF 正文提取（5 份文件）

<details>
<summary>展开 PDF 正文提取详细表格（5 份文件）</summary>

| 指标 | DRJ | pypdf |
|---|---:|---:|
| 可用率 | 100.0% | 100.0% |
| 正文片段召回 | 100.0% | 100.0% |
| 正文噪声率 | — | — |
| P50 毫秒 | **119** | 705 |
| P95 毫秒 | **371** | 8,786 |

两款提取器输入相同的文件字节，延迟从提取器启动计到文本返回。

</details>

### DRJ 研究自测

<details>
<summary>展开研究自测详细表格（公网 12 题 · PDF 2 题）</summary>

| 指标 | 公网自动发现（12 题） | 公网指定来源 | PDF 自动发现（2 题） | PDF 指定来源 |
|---|---:|---:|---:|---:|
| 可用率 | 100.0% | 100.0% | 100.0% | 100.0% |
| 研究质量分 | 88.3% | **89.3%** | 97.0% | 97.0% |
| 证据 F1 | 70.6% | **83.9%** | 90.0% | 90.0% |
| 证据精确率 | 62.0% | **79.2%** | 83.3% | 83.3% |
| 证据召回 | 91.7% | 91.7% | 100.0% | 100.0% |
| 引文逐字核验率 | 100.0% | 100.0% | 100.0% | 100.0% |
| 参考片段命中率 | **95.8%** | 91.7% | 100.0% | 100.0% |
| 全量有据成功 | 33.3% | **58.3%** | 50.0% | 50.0% |
| 已核验 PDF 页码召回 | — | — | 0.0% | **100.0%** |
| P50 毫秒 | 1,358 | **369** | 1,534 | **1,097** |
| P95 毫秒 | 2,770 | **1,774** | 1,868 | **1,107** |

自动发现仅输入问题，指定来源同时提供参考网址。已核验 PDF 页码召回仅在 PDF 题库计分。

</details>

### 复现入口

- [高可用与 Relay 结果（含 Mermaid 图表）](bench/USABILITY-RESULTS-20261209.md)
- [开源能力对照与完成度矩阵](bench/COMPETITIVE.md)
- [benchmark 复现说明与历史归档](bench/README.md)

授权站点清单、Profile 加密、凭据隔离和家庭节点 Relay 由 Mocon 宿主管理。Filens 只作为外部对照库，未接入 DRJ 或 Mocon 运行链路。

[MIT License](LICENSE)

<sub>头图人物取自费城艺术博物馆收藏的《名人画像册》中的狄仁杰肖像，经裁切与着色。<a href="https://commons.wikimedia.org/wiki/File:Portraits_of_Famous_Men_-_Di_Renjie.jpg">原图（公有领域）</a></sub>

