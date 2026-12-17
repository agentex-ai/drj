"""Render the README's High Availability & Relay table in the red-gradient and gray theme."""

import argparse
from math import ceil
from pathlib import Path

from matplotlib.colors import LinearSegmentedColormap
from matplotlib.patches import Patch
from matplotlib.ticker import StrMethodFormatter

from plot import DRJ, INK, MUTED, PAPER, PEER, RULE, font_manager, plt
from plot_scores import score_tables


RED_GRADIENT = LinearSegmentedColormap.from_list("drj", DRJ)
GRAY_GRADIENT = LinearSegmentedColormap.from_list("gray", PEER)


def parse_ms(cell):
    return float(cell.strip("*").replace("ms", "").replace(",", "").strip())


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
    section = local("高可用与 Relay", "High availability and Relay")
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

    labels = [row[0] for row in rows]
    p50s = [parse_ms(row[1]) for row in rows]
    p95s = [parse_ms(row[2]) for row in rows]
    passes = [row[3].strip("*") for row in rows]

    n = len(rows)
    sub_ms = max(p95s) < 10.0
    xmax = max(1.25, ceil(max(p95s) * 4.0) / 4.0) if sub_ms else max(280, int(ceil(max(p95s) / 50.0) * 50))

    fig, ax = plt.subplots(figsize=(15, 8.2), dpi=160)
    fig.subplots_adjust(left=0.225, right=0.865, top=0.79, bottom=0.115)

    fig.text(0.06, 0.948, local("狄仁杰 · 高可用与 Relay 评测", "DiRenJie · High Availability & Relay"),
             fontsize=28, weight="bold", va="top")
    fig.text(0.95, 0.945, args.version, fontsize=14, color=MUTED, ha="right", va="top")
    fig.text(0.063, 0.876, local(
        "14 个场景 × 5 次运行 = 70 次全部通过（100%） · 延迟以较小值为优",
        "14 scenarios × 5 runs = 70/70 passed (100%) · Lower latency is better.",
    ), fontsize=11, color=MUTED)

    y_positions = list(range(n - 1, -1, -1))
    bar_h = 0.30
    gap = 0.04

    ax.set(xlim=(0, xmax * 1.15), ylim=(-0.7, n - 0.3))
    ax.set_yticks(y_positions, labels, fontsize=10.5)
    if sub_ms:
        ax.xaxis.set_major_formatter(StrMethodFormatter("{x:.2f} ms"))
        ax.set_xticks([i * 0.25 for i in range(int(round(xmax / 0.25)) + 1)])
    else:
        ax.xaxis.set_major_formatter(StrMethodFormatter("{x:,.0f} ms"))
        ax.set_xticks(range(0, xmax + 1, 50))
    ax.spines[["top", "right", "bottom"]].set_visible(False)
    ax.spines["left"].set_color(RULE)
    ax.tick_params(axis="x", length=0, pad=6, colors=MUTED, labelsize=9.5)
    ax.tick_params(axis="y", length=0, pad=10, colors=INK)
    ax.set_axisbelow(True)
    ax.grid(axis="x", color=RULE, alpha=0.65)

    for y, p50, p95, pass_rate in zip(y_positions, p50s, p95s, passes, strict=True):
        # P95 (top bar, red gradient)
        y_p95_bottom = y + gap / 2
        y_p95_top = y_p95_bottom + bar_h
        ax.imshow([[0, 1]], extent=(0, p95, y_p95_bottom, y_p95_top),
                  origin="lower", aspect="auto", interpolation="bicubic",
                  cmap=RED_GRADIENT, zorder=3)
        ax.annotate(f"{p95:.2f}" if sub_ms else f"{p95:.1f}", (p95, (y_p95_bottom + y_p95_top) / 2),
                    xytext=(6, 0), textcoords="offset points",
                    ha="left", va="center", fontsize=9.5, weight="bold", color=INK)

        # P50 (bottom bar, gray gradient)
        y_p50_top = y - gap / 2
        y_p50_bottom = y_p50_top - bar_h
        ax.imshow([[0, 1]], extent=(0, p50, y_p50_bottom, y_p50_top),
                  origin="lower", aspect="auto", interpolation="bicubic",
                  cmap=GRAY_GRADIENT, zorder=3)
        ax.annotate(f"{p50:.2f}" if sub_ms else f"{p50:.1f}", (p50, (y_p50_bottom + y_p50_top) / 2),
                    xytext=(6, 0), textcoords="offset points",
                    ha="left", va="center", fontsize=9, color=MUTED)

        # Pass rate badge column on the right
        ax.text(xmax * 1.205, y, pass_rate, ha="center", va="center",
                fontsize=10, weight="bold", color=DRJ[1], clip_on=False)

    # Column header for pass rate
    ax.text(xmax * 1.205, n - 0.12, local("通过率", "Pass rate"),
            ha="center", va="bottom", fontsize=10, weight="bold", color=MUTED, clip_on=False)

    ax.legend(
        handles=[
            Patch(color=RED_GRADIENT(0.55), label=local("P95 延迟（ms）", "P95 latency (ms)")),
            Patch(color=GRAY_GRADIENT(0.55), label=local("P50 延迟（ms）", "P50 latency (ms)")),
        ],
        loc="lower left", bbox_to_anchor=(0, 1.01), ncols=2, frameon=False,
        borderaxespad=0, fontsize=10, handlelength=1.0,
    )

    fig.text(0.062, 0.032, local(
        "进程内宿主夹具实测（Windows x64）。逐次数据与 Mermaid 图表见 bench/USABILITY-RESULTS-20261209.md。",
        "Measured with the in-process host fixture on Windows x64. Raw data and Mermaid charts in bench/USABILITY-RESULTS-20261209.md.",
    ), fontsize=10, color=MUTED)

    fig.savefig(args.output)
    plt.close(fig)


if __name__ == "__main__":
    main()
