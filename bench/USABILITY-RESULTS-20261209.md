# DRJ 可用性与 Relay 基准结果

运行版本为 DRJ v0.29.6。进程内宿主夹具运行 14 个场景，每个场景重复 5 次，共 70 次，全部通过。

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

```mermaid
xychart-beta
    title "高可用与 Relay 通过率（%）"
    x-axis [Profile, Engine, Challenge, NoReplay, Fallback, Target, NonRetry, Handoff, HandoffFail, Snapshot, Empty, Read, Denied, Missing]
    y-axis "%" 0 --> 100
    bar [100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100, 100]
```

```mermaid
xychart-beta
    title "高可用与 Relay 场景 P95（毫秒）"
    x-axis [Profile, Engine, Challenge, NoReplay, Fallback, Target, NonRetry, Handoff, HandoffFail, Snapshot, Empty, Read, Denied, Missing]
    y-axis "ms" 0 --> 280
    bar [142.1, 142.2, 163.7, 152.1, 169.7, 154.1, 163.2, 254.0, 155.0, 164.9, 160.1, 160.0, 153.1, 138.0]
```

## 开源库对照（v0.29.6 回归）

| 场景 | DRJ | Crawl4AI / pypdf |
|---|---:|---:|
| 网页正文 P50 | 529 ms | Crawl4AI 8,634 ms |
| 网页正文 P95 | 1,557 ms | Crawl4AI 10,597 ms |
| 正文召回 | 100.0% | Crawl4AI 100.0% |
| 噪声率 | 4.2% | Crawl4AI 58.3% |
| 爬取覆盖率 | 77.8% | Crawl4AI 66.7% |
| 固定 HTML F1（130 页） | 90.4% | Crawl4AI 78.3% |
| PDF P50 | 119 ms | pypdf 705 ms |
| PDF P95 | 371 ms | pypdf 8,786 ms |

逐次原始数据见 `bench/results/windows-x64-v0.29.6-usability`、`bench/results/windows-x64-v0.29.6` 与 `bench/results/windows-x64-v0.29.6-pdf`。能力矩阵见 [COMPETITIVE.md](COMPETITIVE.md)。
