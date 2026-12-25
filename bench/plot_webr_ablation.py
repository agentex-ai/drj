"""Render v0.29.8 WebR fallback & SKILL.md ablation charts in the DRJ theme."""

import argparse
from pathlib import Path

from matplotlib.colors import LinearSegmentedColormap
from matplotlib.patches import Patch

from plot import DRJ, INK, MUTED, PAPER, PEER, RULE, font_manager, plt


RED_GRADIENT = LinearSegmentedColormap.from_list("drj", DRJ)
GRAY_GRADIENT = LinearSegmentedColormap.from_list("gray", PEER)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("output", type=Path)
    cli.add_argument("--en", action="store_true")
    args = cli.parse_args()

    en = args.en
    font = "DejaVu Sans"
    if not en:
        available = {f.name for f in font_manager.fontManager.ttflist}
        font = next((n for n in ("Microsoft YaHei", "Noto Sans CJK SC", "WenQuanYi Zen Hei") if n in available), None)
        if font is None:
            cli.error("install a CJK font to render the Chinese labels")
    plt.rcParams.update({"font.family": font, "text.color": INK, "figure.facecolor": PAPER, "axes.facecolor": PAPER})

    fig, (ax_l, ax_r) = plt.subplots(1, 2, figsize=(14.4, 5.6), dpi=200)
    fig.subplots_adjust(left=0.18, right=0.97, top=0.78, bottom=0.16, wspace=0.44)

    fig.suptitle(
        "DRJ v0.29.8: WebR Fallback Runtime & SKILL.md Ablation"
        if en
        else "DRJ v0.29.8：WebR 兜底内核与 SKILL.md 消融实测",
        x=0.04,
        y=0.95,
        ha="left",
        fontsize=15.5,
        weight="bold",
        color=INK,
    )
    fig.text(
        0.04,
        0.885,
        "Left: Browser fallback footprint & latency (lower is better)  ·  Right: 5-task isolated agent ablation (6 conditions)"
        if en
        else "左：浏览器兜底体积与耗时对比（越低越好）  ·  右：5 项端到端任务 6 组隔离子代理消融",
        ha="left",
        fontsize=10.5,
        color=MUTED,
    )

    # Left panel: WebR vs Legacy Browser Fallback (normalized bar comparison via 2 grouped metrics)
    cats = (
        ["Binary Size\n(MiB)", "Warm Latency\n(s, log/scaled)"]
        if en
        else ["二进制体积\n(MiB)", "热态 P50 耗时\n(s)"]
    )
    # Show 3 bars on left: WebR vs Lightpanda vs Chromium/Crawl4AI
    webr_vals = [2.24, 0.135]
    lp_vals = [74.0, None]
    chr_vals = [300.0, 8.634]

    # Use horizontal bars for clarity across 2 sub-metrics? Even cleaner: 4 rows on ax_l
    ax_l.set_facecolor(PAPER)
    left_labels = (
        [
            "WebR SPA P50 (ms)",
            "Crawl4AI Public P50 (ms)",
            "WebR Size (MiB)",
            "Lightpanda Size (MiB)",
            "Chromium Size (MiB)",
        ]
        if en
        else [
            "WebR SPA 热态 P50 (ms)",
            "Crawl4AI 公网 P50 (ms)",
            "WebR 二进制体积 (MiB)",
            "Lightpanda 体积 (MiB)",
            "Chromium 体积 (MiB)",
        ]
    )
    left_vals = [135.14, 8634.0, 2.24, 74.0, 300.0]
    left_is_drj = [True, False, True, False, False]
    # Normalize bar length within each group (latency max=8634, size max=300) so both fit cleanly!
    norm_vals = [
        135.14 / 8634.0 * 100,
        100.0,
        2.24 / 300.0 * 100,
        74.0 / 300.0 * 100,
        100.0,
    ]
    y_pos = [4.2, 3.2, 1.8, 0.9, 0.0]
    for y, nv, raw, is_drj in zip(y_pos, norm_vals, left_vals, left_is_drj):
        c = DRJ[1] if is_drj else PEER[1]
        w = max(nv, 1.8)
        ax_l.barh(y, w, height=0.62, color=c, edgecolor="none", zorder=3)
        txt = f"{raw:,.2f}" if raw < 200 else f"{raw:,.0f}"
        ax_l.text(w + 1.8, y, txt, va="center", ha="left", fontsize=9.5, weight="bold" if is_drj else "normal", color=INK)

    ax_l.axhline(2.5, color=RULE, linewidth=1.0, linestyle="--", zorder=2)
    ax_l.set_yticks(y_pos)
    ax_l.set_yticklabels(left_labels, fontsize=9.5, color=INK)
    ax_l.set_xlim(0, 122)
    ax_l.set_xticks([])
    for s in ("top", "right", "bottom"):
        ax_l.spines[s].set_visible(False)
    ax_l.spines["left"].set_color(RULE)
    ax_l.set_title(
        "WebR Fallback vs Legacy Browsers" if en else "WebR 兜底 vs 传统浏览器内核",
        loc="left",
        fontsize=11.5,
        weight="bold",
        color=INK,
        pad=10,
    )
    ax_l.legend(
        handles=[
            Patch(facecolor=DRJ[1], label="DRJ WebR"),
            Patch(facecolor=PEER[1], label="Baseline (Lightpanda / Chromium / Crawl4AI)" if en else "基线（Lightpanda / Chromium / Crawl4AI）"),
        ],
        loc="upper left",
        bbox_to_anchor=(0.0, -0.04),
        ncol=1,
        frameon=False,
        fontsize=8.5,
    )

    # Right panel: SKILL.md 6-condition ablation (Tool calls + 4xx error rate)
    conds = (
        [
            "C1: Full SKILL.md",
            "C3: -Structured",
            "C2: -web_task",
            "C5: -crawl/mon",
            "C4: -web_evidence",
            "C0: No SKILL.md",
        ]
        if en
        else [
            "C1: 完整 SKILL.md",
            "C3: 消融结构化与交接",
            "C2: 消融 web_task",
            "C5: 消融 crawl/monitor",
            "C4: 消融 web_evidence",
            "C0: 无 SKILL.md",
        ]
    )
    calls = [12, 14, 15, 15, 17, 26]
    err_rates = ["0.0%", "7.1%", "20.0%", "20.0%", "29.4%", "50.0%"]
    ry = list(range(len(conds) - 1, -1, -1))
    for i, (y, cnt, er) in enumerate(zip(ry, calls, err_rates)):
        c = DRJ[1] if i == 0 else (DRJ[2] if i < 5 else PEER[1])
        ax_r.barh(y, cnt, height=0.62, color=c, edgecolor="none", zorder=3)
        suffix = f"{cnt} calls · {er} 4xx" if en else f"{cnt} 次调用 · {er} 4xx"
        ax_r.text(cnt + 0.5, y, suffix, va="center", ha="left", fontsize=9.2, weight="bold" if i == 0 else "normal", color=INK)

    ax_r.set_yticks(ry)
    ax_r.set_yticklabels(conds, fontsize=9.5, color=INK)
    ax_r.set_xlim(0, 38)
    ax_r.set_xlabel("Total Tool Calls (lower is better)" if en else "总工具调用次数（越少越好）", fontsize=9.5, color=MUTED)
    ax_r.grid(axis="x", color=RULE, linewidth=0.7, zorder=1)
    for s in ("top", "right"):
        ax_r.spines[s].set_visible(False)
    ax_r.spines["left"].set_color(RULE)
    ax_r.spines["bottom"].set_color(RULE)
    ax_r.set_title(
        "skills/drj/SKILL.md Empirical Ablation" if en else "skills/drj/SKILL.md 消融实验",
        loc="left",
        fontsize=11.5,
        weight="bold",
        color=INK,
        pad=10,
    )

    args.output.parent.mkdir(parents=True, exist_ok=True)
    fig.savefig(args.output, dpi=200, bbox_inches="tight", pad_inches=0.35, facecolor=PAPER)
    plt.close(fig)


if __name__ == "__main__":
    main()
