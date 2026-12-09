# 宿主能力协作

狄仁杰通过 Mocon 或其他支持此协议的 MCP 宿主，发现并调用已授权的搜索、浏览器、远程正文采集、远程爬取和模型工具。宿主管理授权，插件或宿主管理各自的账号与凭据。基础搜索、阅读和本地爬取可直接通过 MCP stdio 使用。 [插件如何协作](DESIGN.md#插件如何协作)

## 在 Mocon 授权

使用包含宿主能力扩展的 Mocon 构建。先分别安装 DRJ 和对应能力。在 Mocon 数据目录（`plugins` 的父目录）创建 `mcp-grants.toml`，按实际安装的目录 ID 和工具名填写，再重新加载插件。

```toml
version = 1

[[grants]]
caller = "drj"
peer = "my-search"
tool = "search_web"
kind = "search"

[[grants]]
caller = "drj"
peer = "mocon-web-render"
tool = "render"
kind = "browser"

[[grants]]
caller = "drj"
peer = "my-reader"
tool = "read_page"
kind = "reader"

[[grants]]
caller = "drj"
peer = "mocon-model"
tool = "openai-responses/mini"
kind = "model"
```

`my-search` 和 `my-reader` 是示例工作流 ID。普通同级 MCP 工具需出现在对应工作流的工具清单中，并实现下列参数和结果格式。浏览器示例使用已安装的 Mocon 公开网页渲染插件。DRJ 按授权顺序调用可用能力，并跳过冷却中的提供方。搜索和浏览器各类最多尝试两项。超时的提供方冷却 30 秒。模型只有在上一次调用被明确拒绝时才尝试下一项。

- 要使用 Mocon 已安装的模型插件，设置 `peer = "mocon-model"`，并把 `tool` 填为 Mocon 显示的完整路由别名，例如 `openai-responses/mini` 或 `gemini/flash`。也可授权 `models.toml` 中用于工作流的文本路由。路由使用 Mocon 的认证、请求协议和用量日志，DRJ 可以看到模型响应中报告的 Token 数。
- 要使用 Mocon 的 Brave 搜索能力，先安装网页检索工作流，并在 Mocon 进程中配置 `MOCON_BRAVE_SEARCH_API_KEY`。授权项填写 `peer = "mocon-web-search"`、`tool = "search"` 及 `kind = "search"`。账户密钥由 Mocon 用于 Brave 请求。

- `search` 接收 `query`、`locale` 和 `limit`。`results` 中的每项包含 `url`、`title` 与可选 `snippet`。响应和结果项可各自带 `public_metadata` 对象，供供应商传回公开的索引、排名和来源字段。DRJ 验证地址、合并排序并保留能力 ID。原文另行读取。
- `search` 可附带 `grounded_answer`，含 `text` 和 `citations`。引用项包含公开 `url`，可附同一答案文本的 UTF-8 字节区间 `start_offset`、`end_offset`。供应商原生坐标可通过引用项的 `public_metadata` 原样提供。DRJ 检查地址和字节边界，并在 `host_search.grounded_answer` 中标记 `provider_reported`。需要逐字核验时使用读取网页获得的证据快照。
- `browser` 接收一个公开页面的 `url`。返回同源的最终 `url`、`title`、正文 `text` 和布尔值 `truncated`。直接读取返回 `render_required` 时才会请求浏览器。由提供方执行公网 DNS 固定、逐跳重定向和子资源校验。DRJ 保存正文、引文偏移和能力出处。
- `browser-session` 提供 `list`、`get`、`create`、`navigate`、`snapshot`、`screenshot`、`monitor`、`execute`、`close` 和 `handoff`。`takeover`、`transfer` 可作为 `handoff` 的兼容别名。参数中的 `session_id`、`browser_target_id`、`profile_id`、`target_node_id` 和 `engine` 都是不透明引用，宿主负责会话生命周期、Profile 加密、Cookie/Header/Storage 与凭据隔离、引擎路由、挑战处理和家庭节点接管。接管默认采用宿主持有状态的 Relay，浏览器凭据和存储不会离开宿主。宿主也负责授权站点清单的保存、审批和每次导航校验。DRJ 不接触 Profile 内容，不修改既有会话的 Profile，也不会把已提交的交互动作重放到另一个引擎。
- `browser-session` 的 `create` 返回 `id` 或 `session_id`，`get` 返回会话引用和 `active` 或 `idle` 状态，`navigate` 返回同源 `url` 与会话引用。`snapshot`、`monitor` 和 `screenshot` 可返回正文、树结构、监控对象或截图字符串。宿主只有在动作尚未提交且响应明确包含 `retryable: true` 时才应允许 DRJ 尝试下一个引擎提供方。带已有会话引用的导航、执行、关闭和接管只发送一次。
- 执行节点接管任务后，宿主可以把 `browser-session` 请求通过家庭节点租约转发，Profile、Cookie、Storage 和站点授权继续由家庭节点持有。
- `reader` 使用同样的 URL 和正文格式。授权后，DRJ 可在 HTTP 200 响应未提供可读正文时调用，包括找不到正文的网页、未取得浏览器正文的动态页面、没有可用文本层的 PDF 或本地 PDF 提取器不可用。每次工具请求最多一次远程正文采集。远程服务及其凭据由独立插件管理。采集结果的 `method` 为 `host_reader`，能力 ID 保存在 `host_read` 和快照元数据中。配置此授权需要支持 `reader` 的 Mocon 构建。
- `model` 接收 `query` 及最多八条 `evidence`，每条带 `index`、`citation_url` 和 `text`。结果为 `claims`，每项包含 `statement` 和所引用的编号数组 `sources`，证据不足时可返回空数组。用 `web_research` 的同步参数 `synthesize: true` 请求综合。DRJ 检查引文编号，模型陈述保存在独立的 `synthesis` 字段。
- 启动后台研究和爬取仍可独立运行。宿主授权调用只在当前同步工具请求期间有效。

## 远程爬取

独立 MCP 爬取插件可通过 `kind = "crawl"` 授权。`peer` 和 `tool` 使用实际安装的工作流 ID 和对应的异步爬取工具名。Agent 用 `web_crawl(action=remote_providers)` 获取能力 ID，传入 `remote_start` 的 `capability`，并提供公开 `url`。每任务最多十页、深度至多四层。后续 `remote_status` 和 `remote_cancel` 使用 DRJ 返回的本地 `job_id`，并沿用最初选择的能力。

宿主传给远程工具的 `action` 为 `start`、`status` 或 `cancel`，均携带 `url` 和 32 位十六进制 `request_id`。`start` 另带 `max_pages`、`max_depth`。后续查询和取消在供应商已报告 ID 时附带 `provider_job_id`。远程工具应能用 `request_id` 查找已启动任务，并将相同 ID 的启动请求关联到同一任务。DRJ 在发起调用前持久化 ID。启动结果未知时，可以用该 ID 查询结果。Agent 可以预先传入自己的本地 `job_id`，以便在进程退出后继续定位任务。

响应以 `state` 返回 `running`、`completed`、`failed` 或 `cancelled`，可附 `provider_job_id` 及本批 `pages`。每页携带 `url`、`depth`、`text`、`truncated` 和可选 `title`。DRJ 检查同源范围、深度和页数，再提交快照与任务检查点。`status` 可重复返回已交付页面，DRJ 按 URL 去重。远程工具负责遵守 robots、域范围、访问限制与资源预算。

## MCP 扩展

宿主在 `initialize.params.capabilities.experimental` 中声明 `"io.github.agentex-ai/host-capabilities": {"version":1}`。DRJ 在收到 `tools/call` 后，通过同一条 stdio 连接发起两类 JSON-RPC 请求。

| 方法 | 参数 | 返回 |
| --- | --- | --- |
| `agentex/capabilities/list` | `{}` | `{"capabilities":[{"id":"my-search/search_web","kind":"search"}]}` |
| `agentex/capabilities/call` | `{"id":"my-search/search_web","arguments":{...}}` | 能力结果对象 |

授权以当前调用方和注册的能力 ID 为准。普通调用结果有效载荷最多 48 KiB，`browser-session` 为了容纳截图最多 4 MiB。每次活动工具请求最多八次协作请求，搜索及同级 MCP 模型限 6 秒，浏览器、远程正文采集、远程爬取与 Mocon 模型路由限 18 秒。`browser-session` 的 `timeout_ms` 由宿主校验并作为上限。模型路由的综合请求最多经过两次供应商尝试。拒绝、超时和能力不可用分别返回 JSON-RPC 错误码 `-32041`、`-32042`、`-32043`，DRJ 保留已取得的本机结果或报告原始读取限制。

通用 MCP 的 `web_status` 按能力类型和状态累计协作尝试、平均耗时及模型报告的 Token 数，并显示各宿主提供方的健康状态。授权工具可以用 `usage.cost_usd` 报告当次费用。汇总返回已报告金额和覆盖的调用次数，完整费用只在每次调用均有已知金额时返回。DRJ 接收到协作结果的通用搜索请求独立检索，任务之间共享的缓存用于内置搜索。

`web_monitor(action=trace)` 返回最近 256 次已结束的宿主调用，每页八条。使用 `next_before` 作为下一页的 `before`。记录包含授权能力 ID、状态、耗时、时间、Token 和已报告费用。使用 `web_monitor(action=runtime)` 查询累计指标。

## 宿主调用预算

在 `web_search`、`web_read`、同步 `web_research` 或远程 `web_crawl` 请求中加入 `"host_budget":{"max_cost_microusd":2500,"max_tokens":1000}`。两个上限都是可选的非负整数，至少提供一个。1,000,000 微美元等于 1 美元。并行来源、重试和回退共用本次工具请求的额度。调用前预留已授权能力声明的完整上限，超时后计入已预留额度。每次远程爬取的查询和取消各有自己的预算。

在 Mocon 的对应 `[[grants]]` 中添加 `bounds = { max_cost_microusd = 2500, max_tokens = 1000 }`。其他宿主可在能力目录的条目中提供同形状的 `bounds` 对象。配置依据供应商实际可保证的单次上限，包括适用的路由重试和远程启动所承诺的整项爬取。旧授权仍可用于未设置预算的请求。存在预算时，缺少对应上限、超出剩余额度的能力会被跳过，返回 `host_budget` 和 `budget_reason`。

结果的调用记录通过 `declared_bounds`、`reserved`、`reported_cost_usd` 和 `reported_tokens` 显示声明、预留与供应商报告值。报告值超过声明时，`web_monitor(action=trace)` 记录 `host_bound_exceeded`，该次有预算的请求停止发起新的宿主调用。实际账单仍由供应商结算。

## 验证

用 Python 3.12、构建好的 Mocon、Chromium、Node.js、Playwright Core 包和对应平台的 DRJ 安装包运行以下检查。测试使用本地独立 MCP 服务检查授权和凭据边界，用 Mocon 的实际浏览器读取公开练习站点。另一个会话检查无授权时的内置回退。

```sh
python tests/mocon_host_smoke.py <Mocon路径> <Chromium路径> <playwright-core目录> --package <DRJ安装包路径> --natural
```

`--natural` 使用安装包原样验证一句话研究和 PDF 引文。省略该选项时，测试在临时插件目录开放结构化 MCP 工具，覆盖宿主协议和授权边界。

加 `--native-model openai-responses` 或 `--native-model gemini` 可用同一检查验证相应的 Mocon 原生协议。测试安装本地模型插件，验证独立凭据、供应商请求格式、失效授权项，以及 DRJ 结果和 Mocon 用量日志中的 Token 数。
加 `--backup-search` 可验证第一个搜索能力超时后，第二个已授权能力返回结果。
加 `--remote-reader` 时用本地 MCP 服务模拟独立正文采集插件，验证 Mocon 授权、回退和引用核验。
加 `--remote-crawler` 时验证独立爬取服务的授权、启动、状态、取消、越界结果过滤和证据保存。

本地搜索服务同时验证供应商元数据、中文答案的 UTF-8 引用区间、逐次费用记录和预算拒绝。费用字段使用测试服务报告的固定值。
