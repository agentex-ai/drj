"""Render a DRJ scorecard from one direnjie-bench summary CSV."""

import argparse
import csv
from math import ceil
from pathlib import Path

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
from matplotlib import font_manager
from matplotlib.colors import LinearSegmentedColormap
from matplotlib.lines import Line2D
from matplotlib.patches import FancyBboxPatch, Patch


PAPER = "#faf5ed"
INK = "#38241f"
MUTED = "#65554e"
RULE = "#d9cbbd"
DRJ = ("#782421", "#ae392d", "#dc785e")
PEER = ("#707071", "#9e9e9f", "#d1d1d1")


def read_summary(path):
    with path.open(encoding="utf-8", newline="") as source:
        rows = csv.DictReader(source)
        return {(row["lane"], row["tool"], row["metric"]): float(row["value"]) for row in rows}


def panel(ax, title, subtitle, categories, series, limit, decimals, lower_is_better=False):
    ax.set(xlim=(0, 1), ylim=(0, 1))
    ax.set_axis_off()
    ax.text(0, 1.29, title, fontsize=21, fontweight="bold")
    ax.text(0, 1.18, subtitle, fontsize=10.5, color=MUTED)
    for level in (0, 0.5, 1):
        ax.axhline(level, color=RULE, alpha=1 if level == 0 else 0.55, lw=0.75, clip_on=False)
        ax.text(-0.027, level, f"{limit * level:g}", ha="right", va="center", fontsize=8.5, color=MUTED)

    group_width = 0.94 / len(categories)
    bar_width = group_width * 0.23
    centers = [0.03 + group_width * (index + 0.5) for index in range(len(categories))]
    for center, category in zip(centers, categories, strict=True):
        ax.text(center, -0.055, category, ha="center", va="top", fontsize=10)

    legends = []
    for index, (name, values, colors) in enumerate(series):
        gradient = LinearSegmentedColormap.from_list(name, colors)
        legends.append(Patch(color=gradient(0.45), label=name))
        for center, value, peer in zip(centers, values, series[1 - index][1], strict=True):
            x = center + (index - 0.5) * group_width * 0.43
            height = value / limit
            if height > 0:
                left = x - bar_width / 2
                # Extend the rounded shape below the baseline to keep the foot square.
                radius = min(0.017, height / 2)
                shape = FancyBboxPatch(
                    (left, -radius), bar_width, height + radius,
                    boxstyle=f"round,pad=0,rounding_size={radius}", transform=ax.transData,
                )
                ax.imshow(
                    [[0], [1]], extent=(left, left + bar_width, 0, height), origin="lower",
                    cmap=gradient, aspect="auto", interpolation="bicubic", clip_path=shape, zorder=2,
                )
            difference = round(value, decimals) - round(peer, decimals)
            winner = difference < 0 if lower_is_better else difference > 0
            ax.text(x, height + 0.022, f"{value:.{decimals}f}", ha="center", va="bottom",
                    fontsize=10, fontweight="bold" if winner else "normal",
                    color=INK if winner else MUTED, zorder=3)
    ax.legend(handles=legends, loc="upper left", bbox_to_anchor=(0, -0.16),
              ncols=2, frameon=False, borderaxespad=0, fontsize=9.5, handlelength=0.9)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("summary", type=Path)
    cli.add_argument("output", type=Path)
    cli.add_argument("--version", required=True, help="DRJ version shown on the chart")
    args = cli.parse_args()
    summary = read_summary(args.summary)
    available = {font.name for font in font_manager.fontManager.ttflist}
    font = next((name for name in ("Microsoft YaHei", "Noto Sans CJK SC", "WenQuanYi Zen Hei") if name in available), None)
    if font is None:
        cli.error("install Microsoft YaHei, Noto Sans CJK SC or WenQuanYi Zen Hei to render the Chinese labels")
    plt.rcParams.update({"font.family": font, "text.color": INK, "figure.facecolor": PAPER, "axes.facecolor": PAPER})

    fig, axes = plt.subplots(1, 3, figsize=(13.2, 6.6), dpi=160)
    fig.subplots_adjust(left=0.066, right=0.955, top=0.67, bottom=0.30, wspace=0.24)
    fig.text(0.065, 0.91, "狄仁杰 · 网页能力横评", fontsize=26, fontweight="bold", va="center")
    fig.text(0.955, 0.91, f"DRJ {args.version}  ·  单轮公网实测", fontsize=11, ha="right", va="center", color=MUTED)
    for y in (0.854, 0.15):
        fig.add_artist(Line2D([0.065, 0.955], [y, y], color=RULE, lw=0.8, transform=fig.transFigure))

    competing = [("search", "ddgs", "ndcg@10"), ("read", "crawl4ai", "passage_recall"),
                 ("crawl", "crawl4ai", "coverage")]
    panel(axes[0], "搜索与采集质量", "得分与覆盖率（%）", ["搜索排序", "正文召回", "爬取覆盖"], [
        ("狄仁杰", [100 * summary[lane, "drj", metric] for lane, _, metric in competing], DRJ),
        ("竞品", [100 * summary[key] for key in competing], PEER),
    ], 100, 1)

    drj_p95 = [summary[lane, "drj", "p95_ms"] / 1000 for lane, _, _ in competing]
    peer_p95 = [summary[lane, tool, "p95_ms"] / 1000 for lane, tool, _ in competing]
    panel(axes[1], "工具耗时 P95", "端到端耗时（秒）", ["搜索", "阅读", "爬取"], [
        ("狄仁杰", drj_p95, DRJ),
        ("竞品", peer_p95, PEER),
    ], max(1, ceil(max(drj_p95 + peer_p95) / 5)) * 5, 2, lower_is_better=True)

    research_metrics = ("research_quality", "evidence_recall", "evidence_f1")
    panel(axes[2], "DRJ 研究自测", "质量分满分 100，召回与 F1 按 %", ["质量分", "证据召回", "证据 F1"], [
        ("自动研究", [100 * summary["research", "drj", metric] for metric in research_metrics], DRJ),
        ("指定来源", [100 * summary["research_seeded", "drj", metric] for metric in research_metrics], PEER),
    ], 100, 1)

    fig.text(0.065, 0.095, "搜索用 nDCG@10，对照 DDGS（Yahoo，48 题）。阅读和爬取对照 Crawl4AI（Chromium，24 页和 3 站）。", fontsize=10, color=MUTED)
    fig.text(0.065, 0.057, "耗时包含竞品 CLI 启动及失败样本。研究质量分由参考片段命中率（70%）及核验证据 F1（30%）计算。", fontsize=10, color=MUTED)
    fig.savefig(args.output)


if __name__ == "__main__":
    main()
