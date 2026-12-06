"""Count the Markdown context returned by each reading tool."""

import argparse
from collections import defaultdict
import csv
from importlib.metadata import version
import json
from math import ceil
from pathlib import Path

import tiktoken


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("raw", type=Path)
    args = cli.parse_args()
    encoding = tiktoken.get_encoding("o200k_base")
    cases = defaultdict(dict)
    for line in args.raw.read_text(encoding="utf-8").splitlines():
        row = json.loads(line)
        if row["lane"] != "read":
            continue
        case = cases[row["id"]]
        if row["tool"] in case:
            cli.error(f'duplicate reading record: {row["id"]} / {row["tool"]}')
        body = row["output"].get("markdown") or ""
        case[row["tool"]] = (
            row["status"], len(body.encode("utf-8")), len(encoding.encode_ordinary(body)),
        )
    tools = {tool for records in cases.values() for tool in records}
    if len(tools) < 2:
        cli.error("the input needs reading results from at least two tools")
    paired = defaultdict(list)
    with args.raw.with_name("read-cost.csv").open("w", encoding="utf-8", newline="") as file:
        writer = csv.writer(file)
        writer.writerow(("id", "tool", "status", "markdown_bytes", "o200k_tokens", "paired"))
        for ident, records in sorted(cases.items()):
            matched = records.keys() == tools and all(
                status in ("ok", "partial") and length > 0 for status, length, _ in records.values()
            )
            for tool, (status, length, tokens) in sorted(records.items()):
                writer.writerow((ident, tool, status, length, tokens, int(matched)))
                if matched:
                    paired[tool].append((length, tokens))

    report = [
        "# 阅读返回正文的上下文体积", "",
        f"使用 tiktoken {version('tiktoken')} 的 `{encoding.name}` 对返回的 Markdown 正文离线分词。"
        "汇总只纳入所有工具均返回正文的页面。实际 Agent 会话还包含请求、工具响应封装与模型输出。", "",
        "| 工具 | 配对页面 | 正文 P50 字节 | 正文 P50 Token | 正文 P95 Token |",
        "|---|---:|---:|---:|---:|",
    ]
    for tool in sorted(tools):
        samples = paired[tool]
        n = len(samples)
        if n == 0:
            report.append(f"| {tool} | 0 | — | — | — |")
            continue
        byte_counts, token_counts = (sorted(column) for column in zip(*samples))
        report.append(
            f"| {tool} | {n} | {byte_counts[ceil(n * 0.5) - 1]} | "
            f"{token_counts[ceil(n * 0.5) - 1]} | {token_counts[ceil(n * 0.95) - 1]} |"
        )
    args.raw.with_name("read-cost.md").write_text("\n".join(report) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
