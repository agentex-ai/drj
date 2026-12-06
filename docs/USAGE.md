# 狄仁杰使用指南

Mocon 工作流、命令行和 MCP 共用 `web_task`。输入一句中文或英文请求，可以保留网址、域名、时限、条数和费用上限。 [安装与快速开始](../README.md#快速开始)

## 一句话调用

在 Mocon 中选择「DiRenJie／狄仁杰」后直接输入请求。在命令行中把整句放在一个引号参数内，或把 `-` 作为参数从标准输入读取。以下命令从解压出的 `drj` 目录运行。Windows PowerShell 使用 `./drj.exe`。

```sh
./drj '搜索 Cargo workspace 的配置，只查 doc.rust-lang.org，最多三条结果，不花钱'
./drj '读取 https://www.rfc-editor.org/rfc/rfc9309.pdf'
./drj '限时二十秒爬取 https://books.toscrape.com/，最多三页，最多两层'
```

- **限来源与数量。** 「只查 example.org」把通用搜索结果或研究证据限制在该域名及其子域。「最多三个来源」限制返回的研究来源数。技术问题可直接要求官方原文，例如 HTTP 字段的 RFC 原文会通过 IANA 登记定位规范，研究证据限定在 RFC Editor 域。
- **限耗时。** 研究支持 1 至 34 秒，本地爬取支持 1 至 90 秒。可写「限时二十秒」或 `within 20 seconds`。
- **限费用或 Token。** 可写「不花钱」「最多 0.01 美元」或「最多 500 tokens」。限额约束本次由狄仁杰转发的宿主调用，调用狄仁杰的 Agent 自身费用独立计算。 [宿主调用预算](HOST-CAPABILITIES.md#宿主调用预算)
- **跟进爬取。** 用「限时三十秒继续爬取 <任务编号>」续跑，用「查看爬取失败 <任务编号>」查失败原因，或用「增量爬取 <网址>，基线任务 <任务编号>」与同站点的已完成任务比较。
- **回查引文。** 用「在证据中查找“关键词” <快照编号>」定位长文中的段落，或用「核对引文“原句” <快照编号>」做逐字验证。用「查看运行状态」「查看宿主调用」查询本地记录。

## 通过 MCP 调用

把可执行文件的绝对路径填入宿主的 stdio 服务器配置，启动参数留空。Windows 使用 `drj.exe`，macOS 和 Linux 使用 `drj`。用 `tools/list` 查看工具和参数。Mocon 默认开放 `web_task`，通用 MCP 提供完整目录。

用 `web_task` 时，将请求放入 `request` 字段。

```json
{
  "request": "用十秒查一下 Retry-After 有哪些合法格式，给我 RFC 原文"
}
```

| 工具 | 常用参数 |
| --- | --- |
| `web_search` | `query` 为搜索词。可加 `locale`、`limit` 和 `category`。通用搜索支持 `source_domain`。 |
| `web_fetch` | `url` 为目标地址。加 `download: true` 保存完整响应，返回路径、字节数和 SHA-256。 |
| `web_read` | `url` 为网页或带文本层的 PDF。可加 `extract` 提取结构化字段。 |
| `web_discover` | `url` 为网页、RSS、Atom 或 Sitemap。把响应里的 `next_offset` 传为 `offset` 继续浏览。 |
| `web_crawl` | 用 `action: start` 和 `url` 启动。`mode` 可选 `recursive`、`sitemap` 或 `feed`。凭 `job_id` 查询状态、失败项，或暂停、续跑、取消。 |
| `web_research` | 传 `query`，可加 `urls` 指定来源。同步调用可选 `exhaustive`、`trace`、`timeout_ms` 和 `synthesize`。用 `action: start` 创建可续跑任务，后续操作带 `job_id`。 |
| `web_evidence` | 用 `source_id` 和 `offset` 续读；用 `find`、`verify`、`compare` 或 `check` 定位、核验、比较或核对主张。 |
| `web_monitor` | 传 `url` 建立基线或检查变更。`status` 看基线，`runtime` 看累计运行指标，`trace` 分页看最近的宿主调用。 |
| `web_status` | 查询本机提供方健康、请求数、正文流量、缓存命中、HTTP 304 和操作耗时。 |
| `web_extract`、`web_verify`、`web_compare` | 对应结构化字段提取、引文核验或主张核对、来源比较。 |

## 搜索、阅读与研究

- `web_search` 默认查通用网页。`category` 可选 `news`（BBC RSS、维基新闻）、`academic`（Crossref）、`images`（Wikimedia Commons 位图）、`videos`（PeerTube 公开视频）或 `social`（Hacker News 公开讨论）。结果里的来源和范围说明本次查到了哪些目录，`search_cutoff` 表示提前结束了对某个来源的等待。
- `web_read` 返回正文、`citation_url` 和 `source_id`。`next_offset` 表示有后续正文，可通过 `web_evidence` 续读。`timing.fetch_ms` 和 `timing.extract_ms` 记录抓取与正文提取耗时。原站在条件请求中返回有效的 HTTP 304 时，阅读会复用快照并附上 `cache_hit: true` 和 `validated_at`。
- PDF 支持前 128 页的文本层，文件与正文上限分别为 8 MiB 和 512 KiB。原文件指纹在 `pdf.file_sha256`，引文位置和跳转链接在 `pdf_location`，没有可用文本的页面列在 `pdf.missing_pages`。PDF 无文本层或本地提取器不可用时，可尝试已授权的正文服务。
- `web_fetch` 的完整下载上限为 8 MiB。文件位于数据目录的 `downloads` 子目录，使用 SHA-256 命名，同一内容复用路径。
- `web_research` 会返回原文摘录、出处和证据缺口。`max_sources` 限制返回来源数，`search_query` 显示实际检索词，`trace: true` 显示逐来源状态及耗时。`collection.official_source_rank` 指向覆盖问题的官方来源，`research_official_evidence_ready` 表示收集因此提前结束。`collection.supplemental_excerpts_omitted` 记录省略的补充摘录数。`exhaustive: true` 在预算内尝试全部候选。同步调用加 `synthesize: true` 可请求已授权的模型综合原文。 [研究流程](DESIGN.md#从搜索到原文)

内置官方来源包括 MDN、IETF RFC、Python、Vue、Rust 标准库与 Cargo、Git、SQLite、Kubernetes、GitHub Actions、Docker Compose、WHATWG HTML 和 URL、PostgreSQL、W3C WCAG。各次搜索会按问题选择相关目录。

## 提取与复核原文

- **提取字段。** `web_read` 的 `extract: {}` 返回页面元数据和 JSON-LD。`extract.fields` 的每项包含 `name` 和一个 `selector` 或 `pointer`。CSS 选择器可加 `attribute`，例如 `href`。JSON 字段用 RFC 6901 Pointer，例如 `/offers/0/price`。返回的 `source_id` 指向解码后的 HTTP 源文本。
- **定位或核验引文。** 用 `web_evidence(action=find)` 传 `source_id` 和 `topic`，返回全文中的相关段落及其 UTF-8 字节偏移。用 `action: verify` 传 `source_ids` 和 `quote` 逐份核验，也可用单个 `source_id`、`quote` 和 `offset` 检查指定快照。
- **比较来源。** 用 `action: compare` 传至少两个正文 `source_ids` 和 `topic`。可加 `values` 指定候选写法，用 `normalization` 比较时长、存储量、日期、带时区的时间戳或 SemVer，用 `normalization.context` 限定版本、平台或适用日期。
- **核对主张。** 用 `action: check` 传 `source_ids`、`topic`、`expected` 和 `normalization`，可加 `alternatives` 列出其他写法或互斥值。结果附支持、相反或证据不足的来源及位置。 [比较与核对示例](DESIGN.md#证据比较)

## 爬取、续跑与网页变更

本地爬取默认同源、20 页、深度 2。Sitemap 模式支持 URL 列表、索引及 `.xml.gz`，深度限制控制索引层数。Feed 模式读取 RSS 或 Atom 的同源条目。每个主机同时运行一个爬取任务，请求至少间隔一秒，最多尝试三次并遵守 `Retry-After`。按状态中的 `retry_until_unix` 判断何时可继续。失败列表支持分页。

每次本地爬取默认限时 90 秒。`start` 或 `resume` 的 `timeout_ms` 可设为 1,000 至 90,000 毫秒，达到时限时以 `time_budget` 暂停，任务保留已采集页和待采集队列。单任务通过 `max_body_bytes` 限制 HTTP 正文流量，默认 64 MiB、最高 256 MiB，覆盖 robots.txt、Sitemap、Feed 和页面。剩余预算随任务保存，耗尽时返回 `body_budget`。`action: profile` 查询主机的流量、尝试次数、失败和冷却情况，可用 `interval_ms` 将请求间隔设为 1,000 至 5,000 毫秒。

增量爬取通过 `baseline_job_id` 指定同种子 URL、同模式的已完成任务。站点支持条件请求时可复用未变页面的证据与链接。无旧快照的页面会重新获取，并标记为 `uncompared`。要用授权的远程服务，先用 `remote_providers` 查看能力 ID，再用 `remote_start` 启动；凭本地 `job_id` 查询或取消。 [远程爬取协议](HOST-CAPABILITIES.md#远程爬取)

后台研究和爬取在狄仁杰进程中运行。Mocon 关闭进程后，下次工作流可用原 `job_id` 执行 `resume`。`status` 返回已提交进度，`worker_stopping` 表示当前请求还在退出，待它结束后再恢复。任务和证据保存在本机数据目录的 `drj/web.sqlite3`。Windows 使用 `%LOCALAPPDATA%`，macOS 使用 `~/Library/Application Support`，Linux 使用 `$XDG_DATA_HOME`（默认为 `~/.local/share`）。

### 定时检测网页变更

首次 `web_monitor` 调用保存基线，后续比较完整正文、标题、来源地址和网页声明的发布时间。如果检测到变化，可分别打开新旧快照。

在 Mocon 启用「计划任务」，选择「DiRenJie／狄仁杰」工作流和重复频率，填写「监控 https://doc.rust-lang.org/cargo/reference/workspaces.html，有变化时给我新旧快照编号」。其他 MCP 宿主可用自己的调度器定期调用 `web_monitor`。

## 本地验证

```powershell
cargo test --release --locked
```

`direnjie-bench` 提供公开语料、逐样本结果与自动评分。 [评测与复现](../bench/README.md)
