# 开源能力对照

## 现有实测

DRJ v0.29.6 与 Crawl4AI 0.9.6、pypdf 7.2.0 在同一批网页、固定 HTML 和 PDF 上完成了全量回归对照（Windows x64、冷缓存，2026-12-09 运行）。

| 能力 | DRJ | 对照库 | 质量口径 |
|---|---:|---:|---|
| 网页正文 P50 | 529 ms | Crawl4AI 8,634 ms | 主集 24 页复测 |
| 网页正文 P95 | 1,557 ms | Crawl4AI 10,597 ms | 同一批页面 |
| 网页正文召回 | 100.0% | Crawl4AI 100.0% | 参考片段召回 |
| 网页噪声率 | 4.2% | Crawl4AI 58.3% | 正文之外内容占比 |
| 爬取覆盖率 | 77.8% | Crawl4AI 66.7% | 3 个站点、同页数上限 |
| 固定 HTML F1 | 90.4% | Crawl4AI 78.3% | 130 页 Mozilla 归档 |
| PDF 读取 P50 | 119 ms | pypdf 705 ms | 5 份 PDF |
| PDF 读取 P95 | 371 ms | pypdf 8,786 ms | 同一份文件字节 |

原始结果保存在 `bench/results/windows-x64-v0.29.6`、`bench/results/windows-x64-v0.29.6-readability` 和 `bench/results/windows-x64-v0.29.6-pdf`。

## 完成度证据

完成度使用证据等级，避免把不同产品的职责差异压成一个主观百分比。

| 等级 | 证据 |
|---:|---|
| 0 | 没有实现或没有纳入测试 |
| 1 | 有接口或设计说明 |
| 2 | 有单元测试或进程内宿主夹具 |
| 3 | 有真实网页、真实 PDF 或真实 Mocon 宿主运行记录 |

| 能力 | DRJ 当前证据 | Crawl4AI | pypdf | Playwright | Filens |
|---|---:|---:|---:|---:|---:|
| 搜索发现 | 3 | 不适用 | 不适用 | 不适用 | 不适用 |
| 网页正文提取 | 3 | 3 | 不适用 | 不适用 | 1 |
| 同源爬取与恢复 | 3 | 3 | 不适用 | 不适用 | 1 |
| PDF 文本层提取 | 3 | 不适用 | 3 | 不适用 | 1 |
| PDF OCR | 1 | 不适用 | 不适用 | 不适用 | 1 |
| PDF 布局坐标 | 1 | 不适用 | 不适用 | 不适用 | 1 |
| `browser-session` | 3 | 不适用 | 不适用 | 2 | 1 |
| Profile 与凭据隔离 | 宿主负责 | 不适用 | 不适用 | 1 | 1 |
| 家庭节点 Relay 与会话转移 | 2 | 不适用 | 不适用 | 1 | 1 |

这里的 `不适用` 表示产品职责不同。Mocon 的授权站点清单、Profile 加密和家庭节点 Relay 属于宿主能力，不能用 DRJ 内置库的功能数量衡量。

## Filens PDF 对照

Filens 的 PDF 路径由 PDFium WASM、`wasmi` 宿主、`lopdf` Unicode 修复、OCR 和布局坐标组成。解析和转换逻辑位于 WASM 核心，CLI 只负责薄宿主层。完整搬进 DRJ 会引入 PDFium WASM、WASI、OCR 资源和较大的内存限制面，和 DRJ 当前轻量 `lopdf` 文本层提取路径重复。

Filens 只作为外部开源对照库保留，不进入 DRJ 或 Mocon 的运行链路。DRJ 当前继续使用本地 `lopdf` 文本层提取，Filens 的 OCR、布局和 Unicode 修复能力暂不计入 DRJ 完成度。

比较配置见 [competitive-cases.json](competitive-cases.json)。
