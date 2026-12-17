"""Render the README's New Feature Offline Benchmarks as large-icon KPI cards."""

import argparse
from pathlib import Path

from matplotlib.patches import Circle, FancyBboxPatch, Polygon, Rectangle

from plot import DRJ, INK, MUTED, PAPER, RULE, font_manager, plt
from plot_scores import score_tables


CARD_BG = "#fffdf9"


def draw_icon(ax, kind, cx, cy, size):
    """Draw a clean vector icon in the DRJ palette inside a subtle badge."""
    badge = FancyBboxPatch(
        (cx - size * 0.62, cy - size * 0.62),
        size * 1.24,
        size * 1.24,
        boxstyle="round,pad=0,rounding_size=0.04",
        facecolor="#f3e7dc",
        edgecolor="none",
        zorder=3,
    )
    ax.add_patch(badge)
    color = DRJ[1]
    accent = DRJ[0]

    if kind == "site":
        ax.text(cx, cy + 0.005, "{ }", ha="center", va="center", fontsize=22, weight="bold", color=accent, zorder=4)
    elif kind == "cn":
        # Magnifying glass
        r = size * 0.27
        ring = Circle((cx - size * 0.06, cy + size * 0.06), r, facecolor="none", edgecolor=accent, linewidth=3.2, zorder=4)
        ax.add_patch(ring)
        ax.plot([cx + size * 0.12, cx + size * 0.34], [cy - size * 0.12, cy - size * 0.34], color=color, linewidth=3.8, solid_capstyle="round", zorder=4)
    elif kind == "wav":
        heights = (0.28, 0.56, 0.84, 0.56, 0.28)
        bw = size * 0.11
        gap = size * 0.08
        start_x = cx - (len(heights) * bw + (len(heights) - 1) * gap) / 2
        for i, h in enumerate(heights):
            bh = size * 0.72 * h
            bx = start_x + i * (bw + gap)
            bar = FancyBboxPatch(
                (bx, cy - bh / 2),
                bw,
                bh,
                boxstyle=f"round,pad=0,rounding_size={bw * 0.4}",
                facecolor=accent if i == 2 else color,
                edgecolor="none",
                zorder=4,
            )
            ax.add_patch(bar)
    elif kind == "store":
        w = size * 0.78
        h = size * 0.16
        for dy, c in ((size * 0.24, accent), (0.0, color), (-size * 0.24, DRJ[2])):
            layer = FancyBboxPatch(
                (cx - w / 2, cy + dy - h / 2),
                w,
                h,
                boxstyle=f"round,pad=0,rounding_size={h * 0.35}",
                facecolor=c,
                edgecolor="none",
                zorder=4,
            )
            ax.add_patch(layer)
    elif kind == "pdf":
        w, h = size * 0.62, size * 0.78
        x0, y0 = cx - w / 2, cy - h / 2
        fold = size * 0.18
        pts = [
            (x0, y0),
            (x0 + w, y0),
            (x0 + w, y0 + h - fold),
            (x0 + w - fold, y0 + h),
            (x0, y0 + h),
        ]
        doc = Polygon(pts, closed=True, facecolor=color, edgecolor="none", zorder=4)
        ax.add_patch(doc)
        corner = Polygon(
            [(x0 + w - fold, y0 + h), (x0 + w, y0 + h - fold), (x0 + w - fold, y0 + h - fold)],
            closed=True,
            facecolor=DRJ[2],
            edgecolor="none",
            zorder=5,
        )
        ax.add_patch(corner)
        for dy in (0.14, 0.0, -0.14):
            line = Rectangle((cx - w * 0.28, cy + dy * size - 0.008), w * 0.56, 0.016, facecolor=CARD_BG, zorder=5)
            ax.add_patch(line)
    elif kind == "bin":
        # Compact binary package box
        w, h = size * 0.72, size * 0.64
        box = FancyBboxPatch(
            (cx - w / 2, cy - h / 2),
            w,
            h,
            boxstyle="round,pad=0,rounding_size=0.03",
            facecolor=color,
            edgecolor="none",
            zorder=4,
        )
        ax.add_patch(box)
        band = Rectangle((cx - w / 2, cy + h * 0.12), w, h * 0.16, facecolor=DRJ[2], zorder=5)
        ax.add_patch(band)
        tag = Rectangle((cx - w * 0.16, cy - h * 0.22), w * 0.32, h * 0.14, facecolor=CARD_BG, zorder=5)
        ax.add_patch(tag)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("readme", type=Path)
    cli.add_argument("output", type=Path)
    cli.add_argument("--version", required=True)
    args = cli.parse_args()

    readme = args.readme.read_text(encoding="utf-8")
    english = "## Public benchmarks\n" in readme

    def local(zh, en):
        return en if english else zh

    heading = local("公开评测", "Public benchmarks")
    benchmark_section = readme.partition(f"## {heading}\n")[2]
    if not benchmark_section.lstrip().startswith(args.version + " "):
        cli.error("the README benchmark section must match --version")

    tables = score_tables(readme, heading)
    section = local(f"新增特性离线基准（{args.version}）", f"New feature offline benchmarks ({args.version})")
    if section not in tables:
        cli.error(f"missing section table: {section}")
    rows = tables[section][1:]

    font = "DejaVu Sans"
    if not english:
        available = {f.name for f in font_manager.fontManager.ttflist}
        font = next((n for n in ("Microsoft YaHei", "Noto Sans CJK SC", "WenQuanYi Zen Hei") if n in available), None)
        if font is None:
            cli.error("install a CJK font to render the Chinese labels")
    plt.rcParams.update({"font.family": font, "text.color": INK, "figure.facecolor": PAPER, "axes.facecolor": PAPER})

    cards_meta = [
        ("site", local("纯 Rust 站点适配器（7 类）", "Pure-Rust SiteAdapter (7 sites)"), local("200 次 · 字幕/知乎/小红书/Reddit/HN", "200 iters · Subtitles/Zhihu/XHS/Reddit/HN")),
        ("cn", local("国内 4 引擎解析 + 排序", "CN 4-Engine Parse & Rank"), local("200 次 · 百度/搜狗/360/头条 + Top-3", "200 iters · Baidu/Sogou/360/Toutiao")),
        ("wav", local("16kHz 单声道 WAV 重采样", "16 kHz Mono WAV Resampler"), local("20 次 · 10s 48kHz 转 16kHz + 45s 分段", "20 iters · 10s 48kHz -> 16kHz + 45s")),
        ("store", local("无 SQLite JSONL 存储", "Zero-SQLite JSONL Store"), local("100 次 · 原子写入 + 内存缓存校验", "100 iters · atomic + cache reload")),
        ("pdf", local("离线 PDF 提取（1040 表单）", "Offline PDF (IRS Form 1040)"), local("5 次 · pypdf 7.2.0 为 269.49 ms", "5 runs · pypdf 7.2.0: 269.49 ms")),
        ("bin", local("Release 单二进制体积", "Release Binary Size (drj.exe)"), local("无 SQLite/blitz · 8 路分片规划 0.23 μs", "No SQLite/blitz · 8-chunk plan 0.23 μs")),
    ]

    fig, axes = plt.subplots(2, 3, figsize=(15, 7.8), dpi=160)
    fig.subplots_adjust(left=0.055, right=0.955, top=0.81, bottom=0.09, wspace=0.14, hspace=0.16)

    fig.text(0.055, 0.945, local("狄仁杰 · 新增特性离线基准", "DiRenJie · New Feature Offline Benchmarks"),
             fontsize=26, weight="bold", va="top")
    fig.text(0.955, 0.940, args.version, fontsize=14, color=MUTED, ha="right", va="top")
    fig.text(0.057, 0.870, local(
        "无内置跨工具基线的独立离线能力与体积指标 · 平均 / P50 耗时与体积（越小越优）",
        "Standalone offline capabilities & binary footprint · Mean / P50 latency & size (lower is better).",
    ), fontsize=11, color=MUTED)

    for ax, row, (icon_kind, title, sub) in zip(axes.flat, rows, cards_meta, strict=True):
        ax.set(xlim=(0, 1), ylim=(0, 1))
        ax.set_axis_off()

        card = FancyBboxPatch(
            (0.02, 0.04), 0.96, 0.92,
            boxstyle="round,pad=0,rounding_size=0.05",
            facecolor=CARD_BG, edgecolor=RULE, linewidth=1.2, zorder=1,
        )
        ax.add_patch(card)
        strip = FancyBboxPatch(
            (0.02, 0.91), 0.96, 0.05,
            boxstyle="round,pad=0,rounding_size=0.02",
            facecolor=DRJ[1], edgecolor="none", zorder=2,
        )
        ax.add_patch(strip)

        draw_icon(ax, icon_kind, 0.50, 0.70, 0.21)

        raw_val = row[2].split("（")[0].split("(")[0].replace("**", "").strip()
        ax.text(0.50, 0.42, raw_val, ha="center", va="center", fontsize=26, weight="bold", color=DRJ[0], zorder=4)
        ax.text(0.50, 0.23, title, ha="center", va="center", fontsize=11.5, weight="bold", color=INK, zorder=4)
        ax.text(0.50, 0.12, sub, ha="center", va="center", fontsize=9, color=MUTED, zorder=4)

    fig.text(0.057, 0.028, local(
        "Windows x64 Release (LTO) 实测。`direnjie-bench offline-bench` 与 `extract-pdf` 可本地离线复现。",
        "Measured on Windows x64 Release (LTO). Reproducible offline via `direnjie-bench offline-bench` and `extract-pdf`.",
    ), fontsize=10, color=MUTED)

    fig.savefig(args.output)
    plt.close(fig)


if __name__ == "__main__":
    main()
