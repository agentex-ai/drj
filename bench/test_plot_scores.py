"""Smoke-test English benchmark chart generation without image comparison."""

import csv
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def test_english_chart():
    root = Path(__file__).resolve().parents[1]
    with TemporaryDirectory() as temp:
        chart = Path(temp) / "scores.svg"
        subprocess.run(
            [sys.executable, "bench/plot_scores.py", "README.en.md", str(chart), "--version", "v0.29.4"],
            cwd=root, check=True,
        )
        svg = chart.read_text(encoding="utf-8")
        with (root / "bench/data/readability/summary.csv").open(encoding="utf-8", newline="") as data:
            html_scores = {
                f"{float(row[metric]):.1%}"
                for row in csv.DictReader(data)
                for metric in ("precision", "f1")
            }
        assert all(f"<!-- {label} -->" in svg for label in (
            "DiRenJie · Benchmark Highlights", "PDF extraction · P95 latency", "Seconds", "0.43", "9.52",
            "v0.29.4 · HTML rerun", "Fixed HTML · 130 pages", "Precision", *sorted(html_scores),
        ))


if __name__ == "__main__":
    test_english_chart()
