# direnjie-bench

语料覆盖 48 条中英文搜索、24 个阅读 URL、3 个允许练习采集的站点和 12 道证据题。搜索以可核对的官方链接为种子真值，阅读以正文片段和干扰片段为真值。爬取覆盖率以事先选定的目标页面为分母。样本和真值位于 [cases.json](cases.json)。

[v0.29.4 三栏重点评分柱状图](reports/windows-x64-v0.29.4/benchmark-scores.png)

v0.29.4 的主表汇总了公网主集、官方文档搜索、扩展阅读、固定 HTML 和 PDF 的 520 条记录。主集搜索 nDCG@10 为 76.8%，DDGS 为 47.3%。主集阅读的片段召回均为 100%，DRJ 与 Crawl4AI 的噪声率分别为 4.2% 和 58.3%。官方文档集 Recall@10 分别为 95.8% 和 45.8%。 [首页评分对照](../README.md#公开评测) · [主集报告](reports/windows-x64-v0.29.4/report.md) · [官方文档搜索](reports/windows-x64-v0.29.4-reference/report.md)

正文选择引入了 ZimaOS-Blue `webfetch.go` 的文本量、标点、链接密度和 DOM 线索打分。DRJ 优先采用可靠的 `main`、`article` 等容器，并用正文覆盖率约束密度候选，保留长文档的完整章节。阅读时去掉语言和栏目菜单，把维基百科的浮动资料框放在导语之后，保留表格内容。21 页相同 HTML 的回放中，DRJ 的片段召回从 88.1% 升到 97.6%，噪声率从 57.9% 降到 15.8%。 [回放报告](reports/windows-x64-v0.29.4-reading/replay/report.md)

24 页扩展阅读复测中，DRJ 的片段召回为 91.7%，Crawl4AI 为 72.9%。噪声率分别为 15.0% 和 85.0%。两篇维基百科的四个参考片段均由 DRJ 找回。双方均返回正文的 23 页中，Markdown 估算 P50 Token 分别为 4,776 和 5,498，P95 为 6,296 和 7,590。GNU GPL 页在两款工具上均超时。首轮发生 DNS 和浏览器连接失败，表格使用连接恢复后的全量复测结果。 [扩展阅读报告](reports/windows-x64-v0.29.4-reading/report.md) · [上下文 Token 对照](reports/windows-x64-v0.29.4-reading/read-cost.md) · [首轮记录](reports/windows-x64-v0.29.4-reading/initial-run/report.md)

130 页固定 HTML 上，DRJ 与 Crawl4AI 的正文 F1 分别为 89.1% 和 78.3%，正文召回分别为 97.5% 和 98.7%。5 份 PDF 的正文片段召回均为 100%，DRJ 与 pypdf 的 P95 分别为 427 毫秒和 9,519 毫秒。两道 PDF 研究题的页码召回在自动与指定 PDF 模式下分别为 0% 和 100%。 [固定 HTML 报告](reports/windows-x64-v0.29.4-readability/report.md) · [PDF 报告](reports/windows-x64-v0.29.4-pdf/report.md)

Mocon 安装包通过单句请求、PDF 页码与引文核验、授权浏览器回退。

<details>
<summary>历史评测报告</summary>

[v0.29.3 三栏重点评分柱状图](reports/windows-x64-v0.29.3/benchmark-scores.png)

v0.29.3 的 520 条记录涵盖公网主集、官方文档搜索、扩展阅读、固定 HTML 和 PDF。主集搜索 nDCG@10 为 74.8%，DDGS 为 36.5%。本轮有一道中文 Git 查询在 Bing DNS 失败后的冷却期和 Brave 限流时返回空结果，DRJ 的搜索 P95 为 3.682 秒。主集阅读片段召回为 100%，自动研究证据 F1 为 68.0%。独立的 12 题官方文档集上，DRJ 的 Recall@10 为 95.8%，DDGS 为 25.0%。 [首页评分对照](../README.md#公开评测) · [主集报告](reports/windows-x64-v0.29.3/report.md) · [官方文档搜索](reports/windows-x64-v0.29.3-reference/report.md)

v0.29.3 使用 HTML 序列化器保留正确的标签闭合和转义。130 页 Mozilla Readability 语料上，DRJ 的正文召回为 97.5%，F1 为 89.1%。两个 Lifehacker 样本的召回均为 100%，Seattle Times 为 98.9%。两页返回付费墙状态。 [离线报告](reports/windows-x64-v0.29.3-readability/report.md) · [逐样本数据](reports/windows-x64-v0.29.3-readability/samples.jsonl)

扩展阅读增加 24 页、9 种语言和 48 条对照记录。DRJ 的正文片段召回为 87.5%，Crawl4AI 为 72.9%。双方均返回正文的 23 页中，Markdown 正文的估算 Token 中位数分别为 4,776 和 5,498，P95 为 7,528 和 7,522。阿拉伯语和西班牙语维基百科样本的语言导航挤满了首段，两款工具都漏掉了参考片段。 [扩展阅读报告](reports/windows-x64-v0.29.3-reading/report.md) · [上下文 Token 对照](reports/windows-x64-v0.29.3-reading/read-cost.md)

5 份 PDF 在 DRJ 和 pypdf 上的正文片段召回均为 100%。两道自动研究题的证据召回为 100%，页码召回为 0%，指定 PDF 后两项均为 100%。Mocon 单字段实测及授权浏览器回退通过。 [PDF 报告](reports/windows-x64-v0.29.3-pdf/report.md)

![DRJ v0.29.2 同轮竞品对照，展示搜索排序、正文召回、爬取覆盖率和 P95 耗时，另含 DRJ 研究自测](reports/windows-x64-v0.29.2/scorecard.png)

v0.29.2 完成 174 条公网实测。DRJ 搜索 nDCG@10 为 77.1%，DDGS 为 31.3%，同轮有 30 道搜索题的 DDGS 返回为空。DRJ 与 Crawl4AI 的阅读片段召回均为 100%，P95 分别为 1.628 秒和 21.842 秒。 [公网报告](reports/windows-x64-v0.29.2/report.md)

v0.29.2 修复了静态渲染子进程把解析诊断混入正文的问题。使用同一批 130 页离线语料，DRJ 的正文召回从 82.1% 升到 94.1%，F1 从 74.2% 升到 83.4%，同轮 Crawl4AI 分别为 98.7% 和 78.3%。`ietf-1` 的正文召回从 0% 升到 99.4%。仍有 6 页的正文召回低于一半，其中 `lifehacker-working` 和 `seattletimes-1` 的渲染后 DOM 保留了逾 99% 的参考词组，后续正文提取只返回了小部分内容。 [离线报告](reports/windows-x64-v0.29.2-readability/report.md) · [逐样本数据](reports/windows-x64-v0.29.2-readability/samples.jsonl)

公网自动研究的证据 F1 为 67.0%，精确率为 56.7%，召回率为 91.7%。Rust OnceLock 的 `get_or_init` 和 SQLite WAL 的 `concurrency` 都能在阅读工具输出中找到，两题在指定来源时的对应术语仍未进入引文。PDF 专项两款工具均读通 5 份 PDF、正文片段召回均为 100%，自动研究的证据召回为 100%，PDF 页码召回为 0%，指定 PDF 后两项均为 100%。 [研究逐样本评分](reports/windows-x64-v0.29.2/scored.jsonl) · [PDF 报告](reports/windows-x64-v0.29.2-pdf/report.md)

![DRJ v0.29.1 重评分的同轮竞品对照，展示搜索排序、正文召回、爬取覆盖率和 P95 耗时，另含 DRJ 研究自测](reports/windows-x64-v0.29.1-rescored/scorecard.png)

v0.29.1 主评测记录 174 次公网调用。阅读用更新后的题库重评同批原始结果，DRJ 与 Crawl4AI 均读通 24 页，正文片段召回均为 100%，P95 分别为 1.73 秒和 10.56 秒。`read06` 的第二条参考文本改为 Python 3.13 和当前文档都保留的 `accumulate` 描述。 [重评分报告](reports/windows-x64-v0.29.1-rescored/report.md) · [原报告](reports/windows-x64-v0.29.1/report.md)

Mozilla Readability 离线集包含 130 组固定的原始 HTML 和参考正文。DRJ 读通 127 页，Crawl4AI 读通 130 页。DRJ 的正文召回和 F1 为 82.1% 和 74.2%，Crawl4AI 分别为 98.7% 和 78.3%。 [离线报告](reports/windows-x64-v0.29.1-readability/report.md) · [逐样本数据](reports/windows-x64-v0.29.1-readability/samples.jsonl)

PDF 专项用同一份文件对比 DRJ 和 pypdf 7.2.0。两边均读通 5 份 PDF，正文片段召回均为 100%，提取 P95 分别为 321 毫秒和 9.109 秒。IRS 表单使用当前仍可核验的原文措辞。两道研究题接受官方 RFC 的 HTML 等价引文，自动和指定来源的证据召回均为 100%，PDF 页码召回分别为 0% 和 100%。 [PDF 题库](pdf-cases.json) · [最新 PDF 报告](reports/windows-x64-v0.29.1-pdf-pypdf/report.md) · [原 Crawl4AI 对照](reports/windows-x64-v0.29.1-pdf/report.md)

与 v0.29 相比，DRJ 搜索 nDCG@10 从 77.2% 降到 76.7%，同轮 DDGS 从 37.4% 升到 49.5%。自动研究自测的 P95 从 3.19 秒升到 4.95 秒，证据 F1 从 71.6% 降到 68.4%。指定来源研究的 P95 为 1.38 秒，证据 F1 为 83.9%。两组证据召回均为 91.7%，返回引文的逐字核验率均为 100%。

![DRJ v0.29 同轮竞品对照，展示搜索排序、正文召回、爬取覆盖率和 P95 耗时，另含 DRJ 研究自测](reports/windows-x64-v0.29/scorecard.png)

v0.29 的 174 条公网记录包括 48 道题与 DDGS 的搜索对照、24 页与 Crawl4AI 的阅读对照、3 站与 Crawl4AI 的爬取对照，以及 DRJ 的两组研究自测。可用率包括有可用结果的 `partial`，搜索评分按已判正例计算。 [完整报告](reports/windows-x64-v0.29/report.md) · [指标 CSV](reports/windows-x64-v0.29/summary.csv)

与 v0.28 相比，指定来源研究的 P95 从 2.36 秒降到 1.46 秒，自动研究从 4.92 秒降到 3.19 秒。两组证据召回率均为 91.7%，返回引文的逐字核验率均为 100%。搜索 nDCG@10 从 78.9% 降到 77.2%，其中中文 Python asyncio 题的首条结果从任务文档变成了模块总览。

定点对照中，指定 Vue 列表页的端到端耗时从 1.13 秒降到 0.36 秒，Python `venv` 从 0.50 秒降到 0.17 秒。两版的六道定点题在自动和指定来源模式下分别达到相同的证据召回率。每轮使用新的评测状态目录，v0.29 的同进程请求可复用已校验地址的 HTTP 连接。Mocon 单字段调用、PDF 引文核验和授权浏览器回退均通过。

![DRJ v0.28 同轮横评，展示搜索与采集、研究质量和工具耗时](reports/windows-x64-v0.28/scorecard.png)

v0.28 生成 174 条公网记录。12 道自动研究题的 P50 为 2.45 秒，P95 为 4.92 秒，证据 F1 为 66.7%，召回率为 91.7%，返回引文的逐字核验率为 100%。指定来源组的证据 F1 为 83.9%，P95 为 2.36 秒。 [报告](reports/windows-x64-v0.28/report.md) · [指标 CSV](reports/windows-x64-v0.28/summary.csv)

两版定点对照中，Vue 计算属性题从 4.86 秒降到 3.85 秒，Retry-After 题从 3.32 秒降到 2.94 秒。新版这两题由 `research_evidence_ready` 结束，参考证据召回率均为 100%。Mocon 单字段调用、PDF 引文核验和授权浏览器回退均通过。

![DRJ v0.27 同轮横评，展示搜索与采集、研究质量和工具耗时](reports/windows-x64-v0.27/scorecard.png)

v0.27 生成 174 条公网记录。12 道自动研究题返回 70 段摘录，精确率为 53.6%，证据 F1 为 65.0%，召回率为 91.7%，逐字核验率为 100%，P95 为 5.55 秒。指定来源组的证据 F1 为 83.9%。24 页阅读题的 P95 为 1.80 秒，正文召回率为 93.8%。 [报告](reports/windows-x64-v0.27/report.md) · [指标 CSV](reports/windows-x64-v0.27/summary.csv)

两版定点对照中，Retry-After 题从 8 段摘录减到 4 段，ConfigMap 题从 6 段减到 3 段，两题的参考证据召回率均为 100%。Fetch API 题保留了三段官方摘录，同时省略了旁支页面的三段摘录。Mocon 单字段调用、PDF 引文核验和授权浏览器回退均通过。

![DRJ v0.26 同轮横评，展示搜索与采集、研究质量和工具耗时](reports/windows-x64-v0.26/scorecard.png)

v0.26 生成 174 条公网记录。24 页阅读题的 P50 为 0.62 秒，P95 为 2.08 秒，正文召回率为 93.8%。自动研究的证据 F1 为 54.1%，召回率为 91.7%，返回引文的逐字核验率为 100%，P95 为 5.66 秒。Retry-After 和 Fetch API 两题返回的补充摘录较上一轮多，降低了本轮证据精确率。 [报告](reports/windows-x64-v0.26/report.md) · [指标 CSV](reports/windows-x64-v0.26/summary.csv)

Vue 计算属性和列表渲染两页的定点提取耗时分别从 156、239 毫秒降到 10、13 毫秒，保留了代码闭合标签和 `<template>` 相关章节。新版两页在这次定点运行中的 HTTP 抓取分别耗时 13.13 和 7.05 秒。Mocon 单字段调用、PDF 引文核验和授权浏览器回退均通过。

![DRJ v0.25 同轮横评，展示搜索与采集、研究质量和工具耗时](reports/windows-x64-v0.25/scorecard.png)

v0.25 生成 174 条公网记录。24 页阅读题的 P50 为 0.83 秒，P95 为 2.15 秒，正文召回率为 93.8%。自动研究的证据 F1 为 61.5%，召回率为 91.7%，返回引文的逐字核验率为 100%，P95 为 4.55 秒。 [报告](reports/windows-x64-v0.25/report.md) · [指标 CSV](reports/windows-x64-v0.25/summary.csv)

Fetch API、Retry-After 和 AbortController 三张 MDN 页面从尝试静态渲染改为直接提取，定点实测提取耗时为 7–11 毫秒，均命中全部所需正文片段。全量测试中，最慢的 Vue 页面耗时 4.18 秒，其中 HTTP 抓取占 2.24 秒，正文提取占 1.41 秒。Mocon 单字段调用、PDF 引文核验和授权浏览器回退均通过。

![DRJ v0.24 竞品与上一版本指标对比](reports/windows-x64-v0.24/scorecard.png)

v0.24 沿用同一语料和判定表，生成 174 条公网记录。自动研究 P95 从 8.57 秒降至 4.25 秒，证据召回率为 91.7%，逐字核验率为 100%。证据 F1 从 55.5% 降至 52.2%，RFC 9309 和 MDN Fetch API 两题在官方摘录之外返回了更多补充段落。本轮指定来源的 P95 为 2.11 秒，证据 F1 为 83.9%。 [报告](reports/windows-x64-v0.24/report.md) · [指标 CSV](reports/windows-x64-v0.24/summary.csv)

两版定点对照中，ConfigMap 题耗时 2.51 秒和 2.32 秒，v0.24 由官方原文触发提前返回。全量测试中同题耗时 2.30 秒，返回了关于非机密数据和键值对的原文。Mocon 单字段调用和 PDF 第 4 页引文核验通过。

![DRJ v0.23 竞品与上一版本指标对比](reports/windows-x64-v0.23/scorecard.png)

v0.23 沿用同一语料和判定表，生成 174 条公网记录。12 道自动研究题的摘录从 149 段减至 87 段，证据精确率从 26.6% 升至 42.9%，召回率从 83.3% 升至 91.7%，F1 从 37.7% 升至 55.5%。所有返回的研究引文均通过逐字核验。RFC 9110 提供了 `Retry-After` 的 ABNF，Vue 官方文档提供了同时提及 `v-for` 和 `key` 的段落。 [报告](reports/windows-x64-v0.23/report.md) · [指标 CSV](reports/windows-x64-v0.23/summary.csv)

自动研究 P50 从 3.42 秒降至 3.15 秒，P95 从 4.77 秒升至 8.57 秒。ConfigMap 题有一个来源读取耗时 6.60 秒。指定来源的 P95 从 1.58 秒升至 10.30 秒，其中 RFC 9309 的一个来源读取耗时 10.03 秒。Mocon 单字段调用和 PDF 第 4 页引文核验通过。

![DRJ v0.22 竞品与上一版本指标对比](reports/windows-x64-v0.22/scorecard.png)

v0.22 用同一语料和判定表生成 174 条公网记录。搜索 P95 从 2.77 秒降到 2.11 秒，nDCG@10 从 69.6% 升至 77.2%，Recall@10 从 70.6% 升至 80.0%。同轮 DDGS 的 nDCG@10 为 37.3%。自动研究 P95 从 5.88 秒降到 4.77 秒，证据召回为 83.3%，逐字核验率为 100%。 [报告](reports/windows-x64-v0.22/report.md) · [指标 CSV](reports/windows-x64-v0.22/summary.csv)

GitHub Actions 中英文文档、Docker Compose、WHATWG HTML 与 URL、PostgreSQL 和 WCAG 对应 7 条目标查询，本轮均将官方目标排在第一，均未启用 Brave 备用。七条的中位耗时从 2.35 秒降到 0.60 秒。预览运行中主来源启动等待曾达到 6.96 秒，改为随调用并发轮询后，最终运行记录的最大启动等待为 35 毫秒。公网延迟随供应商与运行环境变化。

离线测试核对了本地爬取超时暂停、队列和未读字节额度、按新限时续跑，以及旧任务的默认兼容。Mocon 通过本地模型替身验证了单字段调用、PDF 引文核验与全文定位。

![DRJ v0.21 竞品与上一版本指标对比](reports/windows-x64-v0.21/scorecard.png)

v0.21 沿用相同语料和判定表，生成 174 条公网记录。自动研究 P95 从 6.21 秒降至 5.88 秒，质量分从 72.9 升至 77.2，证据召回为 83.3%，逐字核验率为 100%。12 道自动研究题中有 3 道由官方原文触发提前结束。Cargo 工作区与共享锁文件一题从 6.21 秒降至 2.12 秒。 [报告](reports/windows-x64-v0.21/report.md) · [指标 CSV](reports/windows-x64-v0.21/summary.csv)

搜索 P50 从 1.28 秒降至 0.66 秒，P95 从 2.55 秒增至 2.77 秒。搜索 nDCG@10 为 69.6%，同轮 DDGS 为 42.3%。官方目录直接命中 12 次、通过 HTTP 304 重验证 14 次。最慢搜索题 `en16` 总耗时 6.59 秒，其中备用来源 Brave 的 HTTP 抓取为 5.32 秒。公网结果受供应商响应影响。

可控测试让备用来源一直挂起，逐字核验提前返回的官方引文，同时检查完整采集模式会处理全部候选。运行 `cargo test --release --locked official_lookup_requires_original_evidence_for_each_clause` 可复现。真实命令行验证了 Cargo 题的官方引文，Mocon 通过本地模型替身验证了单字段调用、PDF 引文和明确授权的宿主能力。

![DRJ v0.20 竞品与上一版本指标对比](reports/windows-x64-v0.20/scorecard.png)

v0.20 沿用同一语料和判定表，生成 174 条公网记录。DRJ 搜索 P95 从 4.76 秒降至 2.55 秒，P50 从 1.00 秒升至 1.28 秒。搜索 nDCG@10 从 69.6% 升至 70.2%，Recall@10 从 72.0% 降至 70.6%。本轮 DDGS 的 nDCG@10 为 37.5%，P95 为 7.28 秒。自动研究的证据召回仍为 83.3%，质量分从 73.2 降至 72.9，P95 从 5.78 秒增至 6.21 秒。 [报告](reports/windows-x64-v0.20/report.md) · [指标 CSV](reports/windows-x64-v0.20/summary.csv)

两轮公网横评均关闭宿主能力。v0.19 的中文搜索 `zh14` 耗时 10.38 秒，Bing 和 Kubernetes 目录分别在 8.74 秒和 8.72 秒时超时。v0.20 的同题耗时 0.89 秒，两次运行的供应商响应条件有差异。v0.20 主语料的 `search_cutoff` 触发次数为 0。可控测试用三个合格结果和一个挂起来源验证提前返回，运行 `cargo test --release --locked returns_strong_in_scope_hits_without_waiting_for_the_slow_source` 可复现。

命令行实测在 3.94 秒内返回两条限定在 Cargo 官方域名的链接，在 1.92 秒内找到 RFC 9110 的 `Retry-After` 定义。Mocon 通过本地模型替身验证单字段调用和 RFC 9309 第 4 页的逐字引文。

![DRJ v0.19 竞品、研究质量、证据和耗时对比](reports/windows-x64-v0.19/scorecard.png)

v0.19 完成 174 条主语料实测。DRJ 搜索 nDCG@10 为 69.6%，DDGS 为 41.4%。DRJ 正文召回为 93.8%，Crawl4AI 为 97.9%。自动研究质量分为 73.2，证据召回为 83.3%，P95 为 5.8 秒。DRJ 搜索 P95 从上一轮的 2.5 秒变为 4.8 秒。 [报告](reports/windows-x64-v0.19/report.md) · [指标 CSV](reports/windows-x64-v0.19/summary.csv)

PDF 专项包含 5 个公开文件和 2 道证据题，共 14 条记录。DRJ 读到了 5 个文件，正文片段召回为 90.0%。给定 PDF 来源时，两道研究题的证据召回均为 100%，返回的引文均带已核验的页码。这轮对照使用 Crawl4AI 通用网页 CLI，PDF 样本均返回 `unavailable`。 [PDF 语料](pdf-cases.json) · [专项报告](reports/windows-x64-v0.19-pdf/report.md)

自然语言命令行验证使用一句中文请求查找 `Retry-After` 的 RFC 原文，并通过 stdin 读取另一份公开 PDF。Mocon 测试将一句研究要求直接传给唯一的 `web_task` 字段，随后核对 RFC 9309 第 4 页的引文。测试模型由本地服务模拟，验证的是调用接口、任务解释和证据链。

v0.18 在同一语料上生成 174 条记录。自动研究质量分为 73.1，证据召回为 83.3%，与 v0.17 持平。P95 实测从 10.0 秒变为 5.1 秒。本轮 12 道自动研究题均处理完候选，未触发提前结束。DRJ 搜索 nDCG@10 为 70.4%，DDGS 为 44.1%。两种工具的正文召回分别为 DRJ 93.8% 和 Crawl4AI 97.9%。 [报告](reports/windows-x64-v0.18/report.md) · [指标 CSV](reports/windows-x64-v0.18/summary.csv)

独立慢源测试通过宿主搜索注入约 8 秒响应的公开测试地址。默认研究在 5.3 秒返回六个来源，完整采集在 9.8 秒返回同一组六个证据来源并报告慢源缺少相关片段。公网 MCP 另验证了 1 秒发现预算、完整采集和后台来源追踪。

v0.17 沿用同一公开语料和评分器，共 174 条记录。DRJ 搜索 nDCG@10 为 69.1%，DDGS 为 49.3%。DRJ 正文召回为 93.8%，Crawl4AI 为 97.9%。自动研究证据召回从 70.8% 升至 83.3%，质量分从 68.5 升至 73.1。自动研究 P50 从 3.6 秒变为 3.5 秒，P95 从 5.3 秒增至 10.0 秒。指定来源的研究质量分从 73.2 升至 85.3。 [报告](reports/windows-x64-v0.17/report.md) · [指标 CSV](reports/windows-x64-v0.17/summary.csv)

公网定点检查使用最终构建，在 `OnceLock`、Cargo workspace、RFC 9110 与 Python `venv` 的官方文档中定位所需证据，并逐字验证引用与 UTF-8 字节区间。Mocon 安装测试覆盖公开网页渲染、授权预算、搜索回退、远程爬取和 OpenAI Responses 测试服务。

v0.16 使用同一公开语料运行 174 条记录，以同一评分器复算 v0.15。DRJ 搜索 nDCG@10 为 68.6%，DDGS 为 39.0%。DRJ 正文召回为 93.8%，Crawl4AI 为 97.9%。自动研究质量分从 65.7 升至 68.5，P95 从 6.0 秒降至 5.3 秒，证据召回均为 70.8%。指定来源的研究质量分为 73.2。 [报告](reports/windows-x64-v0.16/report.md) · [指标 CSV](reports/windows-x64-v0.16/summary.csv)

两次跨进程的公网阅读重验证分别省去 39,294 和 502,941 字节的正文传输。站点返回 304 后，DRJ 复用原始抓取时间、证据 ID 和正文 SHA-256。Mocon 安装验证覆盖预算不足、上限未知以及限额内放行。搜索、远程采集和模型使用本地测试服务，浏览器使用 Chromium。

v0.15 同语料生成 174 条实测记录。DRJ 搜索 nDCG@10 为 68.5%，DDGS 为 28.6%。DRJ 正文召回为 93.8%，Crawl4AI 为 97.9%。相较 v0.13，自动研究证据召回均为 70.8%，质量分从 68.9 变为 65.7，P95 从 9.7 秒变为 6.0 秒。指定来源的研究质量分为 73.2。 [报告](reports/windows-x64-v0.15/report.md) · [指标 CSV](reports/windows-x64-v0.15/summary.csv)

Mocon 安装测试验证远程爬取授权、范围过滤、证据快照和取消。独立远程服务与模型端使用本地测试服务，浏览器使用真实 Chromium。定时监控实测先创建公开网页基线，再检查同一地址。五类定向搜索、BBC RSS 和 Kubernetes Sitemap 单独进行公网验证。

v0.14 共 174 条记录。自动研究 P95 为 5.8 秒，v0.13 为 9.7 秒，证据召回均为 70.8%。自动研究质量分由 68.9 变为 68.6。搜索 nDCG@10 为 68.2%，DDGS 为 36.1%。本轮语料的备用并行路径没有被触发。单元测试单独验证慢主来源的延迟并行及快主来源的备用请求抑制。Mocon 安装测试使用独立本地 MCP 服务核对中文引用偏移、供应商字段及逐次费用。 [评分图](reports/windows-x64-v0.14/scorecard.png) · [报告](reports/windows-x64-v0.14/report.md) · [指标 CSV](reports/windows-x64-v0.14/summary.csv)

v0.13 复跑同一语料，共 174 条记录。自动研究质量分从 v0.11 的 68.3 升至 68.9，证据召回为 70.8%，逐字核验率为 100%。自动研究 P95 为 9.7 秒，v0.11 为 12.8 秒，v0.12 为 5.8 秒。搜索 nDCG@10 为 68.6%，DDGS 为 35.3%。DRJ 搜索可用率为 97.9%，一题在三个通用搜索来源均冷却时缺少结果。正文召回为 93.8%，Crawl4AI 为 97.9%。 [报告](reports/windows-x64-v0.13/report.md) · [指标 CSV](reports/windows-x64-v0.13/summary.csv)

Mocon 验证工作流内读取运行状态，公开练习站点验证持久化主机画像。画像结果记录 HTTP 尝试，含 robots.txt 探测的 HTTP 状态和正文。

v0.12 的 174 条记录使用同一语料和 FiLens-Bench 的 70/30 权重。自动研究质量分从 68.3 升至 68.5，证据召回为 70.8%。自动研究 P95 从 12.8 秒降至 5.8 秒，P50 从 3.55 秒升至 3.93 秒。本轮有一题取得六个来源后提前返回，引文逐字核验率为 100%。搜索 nDCG@10 为 68.3%，DDGS 为 38.1%。正文召回为 93.8%，Crawl4AI 为 97.9%。 [评分图](reports/windows-x64-v0.12/scorecard.png) · [报告](reports/windows-x64-v0.12/report.md) · [指标 CSV](reports/windows-x64-v0.12/summary.csv) · [v0.11 复算](reports/windows-x64-v0.12/v0.11-rescored.csv)

Windows 安装包通过 Mocon 授权检索、浏览器和引文核验。公开 RFC PDF 下载的文件头、大小及磁盘 SHA-256 与工具输出一致。

v0.11 共 174 条 Windows x64 实测记录，独立引擎横评关闭宿主能力。搜索 nDCG@10 为 68.3%，DDGS 为 49.9%。DRJ 正文召回为 93.8%，P50 为 650 毫秒，Crawl4AI 分别为 97.9% 和 8,345 毫秒。 [报告](reports/windows-x64-v0.11/report.md) · [指标 CSV](reports/windows-x64-v0.11/summary.csv)

用 v0.11 的评分规则复算 v0.10 原始结果后，自动研究证据召回从 62.5% 升至 70.8%，指定来源时从 70.8% 升至 75.0%。实际返回引文的逐字核验率为 100%。自动研究 P50 从 3,545 毫秒变为 3,553 毫秒，P95 从 5,590 毫秒变为 12,794 毫秒。 [v0.10 复算数据](reports/windows-x64-v0.11/v0.10-rescored.csv)

全文定位从 WHATWG URL 标准快照的第 91,649 字节找到首屏之后的段落。本次返回的五段均通过逐字核验。Mocon 测试也通过浏览器和本地远程采集服务的快照定位核验。

v0.10 共 174 条 Windows x64 独立引擎记录。DRJ 搜索可用率为 100.0%，nDCG@10 为 68.3%，DDGS 分别为 54.2% 和 36.4%。DRJ 正文召回为 91.7%，P50 为 646 毫秒，Crawl4AI 分别为 97.9% 和 8,418 毫秒。三个练习站点上的爬取平均覆盖率分别为 77.8% 和 66.7%。[v0.10 报告](reports/windows-x64-v0.10/report.md) · [指标 CSV](reports/windows-x64-v0.10/summary.csv)

同版 Mocon 测试验证搜索授权和超时切换、Chromium 实页读取、独立 MCP 正文采集及引文核验。搜索、模型和远程采集的协作端使用本地测试服务。正文预算另用公开练习站点验证，并在重启 MCP 进程后核对剩余值。

v0.9 共 174 条 Windows x64 独立引擎记录。DRJ 搜索可用率为 100.0%，nDCG@10 为 68.8%，DDGS 分别为 27.1% 和 16.6%。DRJ 正文召回为 91.7%，P50 为 678 毫秒，Crawl4AI 分别为 97.9% 和 8,745 毫秒。Mocon 实测确认首个搜索源超时后转入第二个授权源，浏览器引文逐字核验通过，OpenAI Responses 测试服务报告的 53 个 Token 与 Mocon 用量日志一致。 [v0.9 报告](reports/windows-x64-v0.9/report.md) · [指标 CSV](reports/windows-x64-v0.9/summary.csv)

v0.8 共 174 条独立引擎横评记录，宿主能力关闭。DRJ 搜索可用率为 100.0%，nDCG@10 为 68.8%，DDGS 分别为 33.3% 和 26.0%。自动研究的参考证据召回为 50.0%，指定来源时为 58.3%，实际返回的引文全部通过逐字核验。 [v0.8 报告](reports/windows-x64-v0.8/report.md) · [指标 CSV](reports/windows-x64-v0.8/summary.csv)

Mocon 协作检查使用本地服务验证独立 MCP 模型、OpenAI Responses 和 Gemini 协议。两种原生模型的测试响应分别报告 53 个 Token，DRJ 输出和 Mocon 用量日志一致。浏览器使用真实 Chromium 和公开练习页面。

v0.7 共 174 条独立引擎横评记录，宿主能力关闭。DRJ 搜索可用率为 97.9%，nDCG@10 为 68.8%，DDGS 分别为 45.8% 和 34.9%。自动研究的参考证据召回为 50.0%，指定来源时为 58.3%，已返回引文全部通过逐字核验。 [v0.7 报告](reports/windows-x64-v0.7/report.md) · [指标 CSV](reports/windows-x64-v0.7/summary.csv)

同版 Mocon 协作实测覆盖授权发现、无授权回退、搜索超时回退及模型综合。搜索和模型使用本地 MCP 测试服务，浏览器使用 Chromium 读取公开练习站点。该页面在无授权时返回 `render_required`，授权后得到正文，引文逐字核验通过。 [复现方式](../docs/HOST-CAPABILITIES.md#验证)

v0.6 共 174 条横评记录。DRJ 在 48 条搜索题上的可用率为 97.9%，nDCG@10 为 61.6%，DDGS 分别为 43.8% 和 30.3%。两组研究的参考证据召回均为 58.3%，实际返回的引文均通过逐字核验。官方目录覆盖了主语料中的多类技术项目，这批结果反映文档查找任务的表现。 [v0.6 报告](reports/windows-x64-v0.6/report.md) · [指标 CSV](reports/windows-x64-v0.6/summary.csv)

v0.6 新增 12 道独立的官方文档检索题，覆盖本版接入的官方目录。DRJ 的 Recall@10 为 95.8%，DDGS 为 62.5%。评分按题内列出的官方页面计算。 [专项语料](reference-cases.json) · [专项报告](reports/windows-x64-v0.6-reference/report.md)

v0.5.1 共 174 条横评记录。DRJ 搜索可用率为 83.3%，nDCG@10 为 4.7%，DDGS 分别为 52.1% 和 37.2%。DRJ 读取正文召回 91.7%、P50 590 毫秒，Crawl4AI 分别为 97.9% 和 8,501 毫秒。12 道研究题中，搜索发现的参考证据召回为 0.0%，指定来源时为 58.3%，已返回引文均通过逐字核验。定向发现另有五个公开查询，覆盖新闻、论文、图片、视频和讨论。 [v0.5.1 报告](reports/windows-x64-v0.5.1/report.md) · [指标 CSV](reports/windows-x64-v0.5.1/summary.csv) · [v0.5 报告](reports/windows-x64-v0.5/report.md)

Windows x64 实测使用 DDGS 9.16.1 的 Yahoo 后端和 Crawl4AI 0.9.6，后者通过 Playwright 1.65.3 驱动 Chromium。v0.2 共 162 条记录。搜索报告纳入 [judgments.tsv](judgments.tsv) 中对 12 道搜索题合并候选的补充判定，判定覆盖率随报告列出。 [v0.2 报告](reports/windows-x64-v0.2/report.md) · [指标 CSV](reports/windows-x64-v0.2/summary.csv) · [v0.1 报告](reports/windows-x64/report.md)

v0.2 的 48 条搜索样本中，Brave 公开入口返回两次限流，另有 43 次因冷却而跳过。搜索可用率为 85.4%，nDCG@10 为 0.063。v0.1 对应结果为 93.8% 和 0.189，两次运行中的实际端点响应和供应商状态也有变化。

v0.3 共 174 条记录。搜索发现模式下的证据召回为 25.0%，指定参考来源时为 58.3%。两种模式中返回的引文均通过逐字核对。指定来源组直接传入语料中的参考 URL，用于测量读到指定来源后的摘录能力。 [v0.3 报告](reports/windows-x64-v0.3/report.md) · [指标 CSV](reports/windows-x64-v0.3/summary.csv)

v0.4 共 174 条记录，使用 3 个并行样本。DRJ 搜索可用率为 89.6%，nDCG@10 为 13.7%，本轮 DDGS 分别为 54.2% 和 38.5%。DRJ 搜索发现的证据召回为 12.5%，指定参考来源为 58.3%，实际返回的引文均通过逐字核对。 [v0.4 报告](reports/windows-x64-v0.4/report.md) · [指标 CSV](reports/windows-x64-v0.4/summary.csv)

</details>

## 复现

```powershell
python -m venv target/bench-venv
& ./target/bench-venv/Scripts/python.exe -m pip install ddgs==9.16.1 crawl4ai==0.9.6 playwright==1.65.3
$env:PLAYWRIGHT_BROWSERS_PATH = Join-Path (Get-Location) 'target/bench-browsers'
& ./target/bench-venv/Scripts/python.exe -m playwright install chromium
cargo build --release --locked --bins
& ./target/release/direnjie-bench.exe run bench/cases.json target/bench-run --ddgs ./target/bench-venv/Scripts/ddgs.exe --ddgs-backend yahoo --crawl4ai ./target/bench-venv/Scripts/crwl.exe --seeded-research
& ./target/release/direnjie-bench.exe run bench/reference-cases.json target/bench-reference --ddgs ./target/bench-venv/Scripts/ddgs.exe --ddgs-backend yahoo
```

搜索双方每题请求最多 10 条结果，阅读双方各取首段 20,000 UTF-8 字节，爬取使用相同页面上限与深度。DDGS 默认可用 `auto`，上例固定 `yahoo` 以复现首轮基线。Crawl4AI 通过本地 Chromium 读取并以 BFS 爬取。DRJ 通过与 MCP 相同的 Rust 引擎运行。每题冷启查询结果缓存，搜索和研究在同一次运行内共享供应商健康记录和固定官方目录缓存。计时包括竞品 CLI 启动。结果随地区、时间、端点可用性和浏览器运行条件变化。

如要实测商业服务，可在独立评测进程中提供 `BRAVE_SEARCH_API_KEY` 或 `FIRECRAWL_API_KEY`，并在命令末尾显式加 `--commercial`。缺少凭据的条目记为跳过。

### 扩展阅读与上下文 Token

[扩展阅读语料](reading-cases.json)包含 24 个独立于主阅读集的 URL，覆盖 9 种语言以及技术长文、纯文本 RFC、表格和右到左正文。召回沿用首 20,000 UTF-8 字节中的参考片段命中率。

默认横评的搜索、阅读、爬取和证据核验均未启用大模型调用，工具层模型 Token 为 0。上下文对照以同一批两款工具均返回正文的页面为样本，使用 `o200k_base` 离线统计返回 Markdown 的字节数和 Token。实际 Agent 会话的模型用量还包括会话输入、工具响应封装和模型输出，需从宿主调用记录读取。请求模型综合时也按该记录计量。

```powershell
& ./target/bench-venv/Scripts/python.exe -m pip install tiktoken==0.14.0
& ./target/release/direnjie-bench.exe run bench/reading-cases.json target/bench-reading --crawl4ai ./target/bench-venv/Scripts/crwl.exe
& ./target/bench-venv/Scripts/python.exe bench/read_cost.py target/bench-reading/raw.jsonl
```

### 离线正文与 PDF

离线比较使用固定的 Mozilla 归档。DRJ 使用发布版相同的 HTML 读取路径，Crawl4AI 使用 LXML 解析和 Markdown 生成。两边的 Markdown 转为可见文本，按连续三个词的出现次数计算每页精确率、召回率和 F1，再取各页均值。耗时从解析 HTML 计到 Markdown 生成，DRJ 的计时包含需要时启动 Blitz 的开销。

```powershell
& ./target/bench-venv/Scripts/python.exe -m pip install lxml==6.2.1 markdown-it-py==4.3.0 pypdf==7.2.0
curl.exe -fL https://codeload.github.com/mozilla/readability/zip/ab4027a8b37669745016869a37a504727992b2ba -o target/readability-ab4027a.zip
& ./target/bench-venv/Scripts/python.exe bench/readability.py target/readability-ab4027a.zip target/release/direnjie-bench.exe target/bench-readability
& ./target/bench-venv/Scripts/python.exe bench/pdf_bench.py bench/pdf-cases.json target/release/drj.exe target/release/direnjie-bench.exe target/bench-pdf
```

## 数据与评分

公开报告、图表和评分数据见 [reports/](reports/)。本地评测输出目录（如 `bench/results/` 和下例中的 `target/bench-run/`）用于保存抓取原文、运行配置和诊断记录。

- `run.json` 记录环境、预算和语料指纹。新运行应使用新的输出目录。
- `raw.jsonl` 保存归一化的逐样本结果、延迟和失败原因。`scored.jsonl`、`summary.csv` 和 `report.md` 由原始结果生成。
- `search-pool.tsv` 合并候选 URL，去掉工具和名次。补充人工判定时，直接回答查询的来源标 2，部分相关标 1，无关标 0。可保留空白。用下面的命令离线重新评分。

```powershell
& ./target/release/direnjie-bench.exe score bench/cases.json target/bench-run/raw.jsonl target/bench-rescored bench/judgments.tsv
```

可用率统计 `ok` 和有部分可用结果的 `partial`。阅读失败的正文召回计零，噪声率使用有干扰片段标注且返回正文的样本。没有可评分样本的条件指标显示为 `— (n=0)`。爬取评分使用不超过预算的前缀，额外访问保留在原始记录中。精确引文率以实际返回的摘录为分母，评分侧再次用 `web_evidence` 核对正文、出处和偏移。v0.11 起，每个研究参考片段须完整出现在同一条核验通过的引文中。PDF 页码召回进一步要求引文来自题库指定的 PDF，且返回的页码和快照核验一致。Vue 官网指南的重定向地址与相应的 `.html` 地址按同一页计分。搜索采用已判正例计算召回，并报告已判 URL 占比。

## 质量分和出图

研究质量分沿用 FiLens-Bench 的 70/30 权重。DRJ 的研究工具返回原文摘录，准确度按参考片段命中率计算。证据精确率以全部摘录为分母，命中至少一个参考片段且来源与引文核验通过的摘录计入分子。证据召回率以全部参考片段为分母。每题质量分为 `100 × (0.70 × 片段命中率 + 0.30 × 证据 F1)`，汇总取各题平均。 [FiLens-Bench 评分方法](https://github.com/orca-zhang/filens/blob/main/benchmarks/filens-bench/README.zh-CN.md#指标与评分)

比较版本时先用同一版评分器复算旧 `raw.jsonl`。出图需要 Matplotlib 3.10.8 和系统上的微软雅黑或 Noto Sans CJK SC。用单轮评测的 `summary.csv` 生成图表，搜索、阅读和爬取对照取自同轮记录。

```powershell
& ./target/bench-venv/Scripts/python.exe -m pip install matplotlib==3.10.8
& ./target/bench-venv/Scripts/python.exe bench/plot_scores.py README.md target/bench-run/benchmark-scores.png --version v0.29.4
& ./target/bench-venv/Scripts/python.exe bench/plot.py target/bench-run/summary.csv target/bench-run/scorecard.png --version v0.29.4
```
