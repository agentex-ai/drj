"""Compare offline main-text extraction on Mozilla Readability fixtures."""

import argparse
from collections import Counter
import csv
from hashlib import sha256
from importlib.metadata import version
import json
from math import ceil
from pathlib import Path, PurePosixPath
import re
from statistics import mean
import subprocess
from time import perf_counter_ns
from unicodedata import normalize
from zipfile import ZipFile

from crawl4ai import CrawlerRunConfig
from crawl4ai.markdown_generation_strategy import DefaultMarkdownGenerator
from lxml.html import fromstring
from markdown_it import MarkdownIt


def words(html):
    if not html.strip():
        return []
    tree = fromstring(html)
    for node in tree.xpath(".//head|.//script|.//style|.//template|.//noscript"):
        node.drop_tree()
    return re.findall(r"[^\W_]+", normalize("NFKC", " ".join(tree.itertext())).casefold())


def grams(tokens, size):
    return Counter(tuple(tokens[i:i + size]) for i in range(len(tokens) - size + 1))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("archive", type=Path)
    cli.add_argument("bench", type=lambda path: Path(path).resolve())
    cli.add_argument("output", type=Path)
    args = cli.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)

    markdown = MarkdownIt("commonmark").enable("table")
    config = CrawlerRunConfig()
    crawl_options = vars(config).copy()
    crawl_options.pop("url", None)
    generator = DefaultMarkdownGenerator()
    base_url = "https://example.org/"
    rows = []
    with ZipFile(args.archive) as archive:
        fixtures = {"source.html": {}, "expected.html": {}}
        for entry in archive.infolist():
            path = PurePosixPath(entry.filename)
            if len(path.parts) != 5 or path.parts[1:3] != ("test", "test-pages") or path.name not in fixtures:
                continue
            files = fixtures[path.name]
            if path.parent.name in files or entry.file_size > 2 * 1024 * 1024:
                cli.error(f"invalid fixture {entry.filename}")
            files[path.parent.name] = entry
        sources = fixtures["source.html"]
        expected = fixtures["expected.html"]
        if not sources or sources.keys() != expected.keys():
            cli.error("archive must contain paired Readability fixtures")

        for name in sorted(sources):
            source = archive.read(sources[name])
            gold = archive.read(expected[name])
            target = words(gold.decode("utf-8"))
            if not target:
                cli.error(f"fixture has no reference text: {name}")
            size = min(3, len(target))
            reference = grams(target, size)
            # ponytail: one subprocess per fixture. The Rust timer starts after stdin is read.
            result = subprocess.run(
                [args.bench, "extract-html"], input=source, capture_output=True,
                check=True, timeout=15,
            )
            drj = json.loads(result.stdout)

            started = perf_counter_ns()
            page = config.scraping_strategy.scrap(base_url, source.decode("utf-8"), **crawl_options)
            crawl4ai_markdown = ""
            if page.success and page.cleaned_html:
                crawl4ai_markdown = generator.generate_markdown(
                    input_html=page.cleaned_html, base_url=base_url, citations=False,
                ).raw_markdown
            crawl4ai_us = (perf_counter_ns() - started) // 1000

            for tool, body, elapsed, method, reason, truncated in (
                ("drj", drj["markdown"], drj["elapsed_us"], drj["method"], drj["reason"], drj["truncated"]),
                ("crawl4ai", crawl4ai_markdown, crawl4ai_us, "lxml_markdown", None, False),
            ):
                observed = words(markdown.render(body or ""))
                found = grams(observed, size)
                hits = (found & reference).total()
                rows.append({
                    "id": name, "tool": tool, "status": "ok" if observed else "unavailable",
                    "method": method, "reason": reason, "truncated": truncated, "elapsed_us": elapsed,
                    "source_sha256": sha256(source).hexdigest(), "expected_sha256": sha256(gold).hexdigest(),
                    "reference_words": len(target), "returned_words": len(observed),
                    "precision": hits / found.total() if found else 0.0,
                    "recall": hits / reference.total(),
                    "f1": 2 * hits / (found.total() + reference.total()),
                })

        commit = archive.comment.decode("ascii")

    (args.output / "run.json").write_text(json.dumps({
        "suite": "Mozilla Readability", "archive_sha256": sha256(args.archive.read_bytes()).hexdigest(),
        "upstream_revision": commit, "samples": len(rows), "network": "disabled",
        "benchmark_binary_sha256": sha256(args.bench.read_bytes()).hexdigest(),
        "dependencies": {name: version(name) for name in ("crawl4ai", "lxml", "markdown-it-py")},
    }, indent=2) + "\n", encoding="utf-8")
    with (args.output / "samples.jsonl").open("w", encoding="utf-8", newline="\n") as output:
        for row in rows:
            output.write(json.dumps(row) + "\n")

    report = [
        "# Mozilla Readability 离线正文横评", "",
        "两个工具读取同一份 HTML。参考正文为 Mozilla 保存的 expected.html。"
        "按归一化后的连续三个词匹配，精确率、召回率与 F1 先按页计分，再等权平均。"
        "提取耗时包含生成 Markdown。", "",
        "| 工具 | 样本 | 可用率 | 正文精确率 | 正文召回 | F1 | P50 ms | P95 ms |",
        "|---|---:|---:|---:|---:|---:|---:|---:|",
    ]
    summary = []
    for tool in ("drj", "crawl4ai"):
        records = [row for row in rows if row["tool"] == tool]
        n = len(records)
        times = sorted(row["elapsed_us"] for row in records)
        p50, p95 = (times[ceil(n * p) - 1] / 1000 for p in (0.5, 0.95))
        available = mean(row["status"] == "ok" for row in records)
        precision, recall, f1 = (mean(row[key] for row in records) for key in ("precision", "recall", "f1"))
        summary.append((tool, n, available, precision, recall, f1, p50, p95))
        report.append(f"| {tool} | {n} | {available:.1%} | {precision:.1%} | {recall:.1%} | {f1:.1%} | {p50:.2f} | {p95:.2f} |")
    with (args.output / "summary.csv").open("w", encoding="utf-8", newline="") as output:
        writer = csv.writer(output)
        writer.writerow(("tool", "n", "success_rate", "precision", "recall", "f1", "p50_ms", "p95_ms"))
        writer.writerows(summary)
    (args.output / "report.md").write_text("\n".join(report) + "\n", encoding="utf-8")
    print("\n".join(report[-4:]))


if __name__ == "__main__":
    main()
