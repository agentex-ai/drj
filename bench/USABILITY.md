# DRJ 可用性基准

`usability-cases.json` 覆盖新增的宿主边界行为。测试包括 Profile 变更隔离、引擎参数校验、挑战页识别、可重试与不可重试的引擎回退、既有目标不重放、家庭节点会话交接失败恢复、Relay 快照、空会话列表、会话浏览器读取、授权拒绝和能力缺失。

运行基准：

```powershell
cargo run --release --locked --bin direnjie-usability-bench -- bench/usability-cases.json target/usability-bench
```

输出包含逐次结果、每个场景的 P50/P95 和 `run.json`。基准使用进程内宿主夹具，Profile 内容、Cookie 和凭据只由夹具持有，结果只检查 DRJ 的转发、校验、回退和脱敏边界。

Mocon 的授权站点清单、Profile 加密、真实浏览器引擎和家庭节点 Relay 仍需通过 `tests/mocon_host_smoke.py` 在 Mocon 环境中验证。

Search 的第二授权能力、reader 的单次调用限制，以及远程爬取的中断恢复由 Rust 集成测试覆盖，和本套 browser-session 夹具共同构成多层回退检查。
