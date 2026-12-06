"""Render the latest README's headline scores as a compact bar chart."""

import argparse
from decimal import Decimal
from pathlib import Path

from markdown_it import MarkdownIt
from matplotlib.colors import LinearSegmentedColormap
from matplotlib.patches import Patch
from matplotlib.ticker import PercentFormatter, StrMethodFormatter

from plot import DRJ, INK, MUTED, PAPER, PEER, RULE, font_manager, plt


GRADIENTS = (
    LinearSegmentedColormap.from_list("drj", DRJ),
    LinearSegmentedColormap.from_list("gray", PEER),
)


def score_tables(readme):
    tokens = MarkdownIt("commonmark").enable("table").parse(readme)
    tables = {}
    active = False
    section = None
    table = None
    for index, token in enumerate(tokens):
        if token.type == "heading_open":
            heading = tokens[index + 1].content
            if token.tag == "h2":
                active = heading == "公开评测"
                section = None
            elif active and token.tag == "h3":
                section = heading
        elif active and section and token.type == "table_open":
            table = []
        elif table is not None:
            if token.type == "tr_open":
                table.append([])
            elif token.type == "inline":
                table[-1].append(token.content.strip())
            elif token.type == "table_close":
                tables[section] = table
                table = None
    return tables


def value(cell):
    text = cell.strip("*")
    return None if text == "—" else Decimal(text.rstrip("%").replace(",", ""))


def draw_panel(ax, title, unit, names, entries, scores):
    groups = [
        next(row[first:first + 2] for row in scores[section][1:] if row[0] == metric)
        for _, section, metric, first in entries
    ]
    scale = Decimal(1000) if unit == "秒" else Decimal(1)
    values = [[value(cell) / scale for cell in pair] for pair in groups]
    ymax = 100 if unit == "%" else max(number for pair in values for number in pair)
    padding = 1.22 if len(entries) == 1 else .72
    ax.set(xlim=(-padding, len(entries) - 1 + padding), ylim=(0, float(ymax) * 1.21))
    ax.set_title(title, loc="left", fontsize=14, weight="bold", pad=24)
    ax.set_xticks(range(len(entries)), [entry[0] for entry in entries], fontsize=10)
    ax.yaxis.set_major_formatter(PercentFormatter(100, decimals=0) if unit == "%" else StrMethodFormatter("{x:,.0f}"))
    if unit != "%":
        ax.set_ylabel(unit, color=MUTED)
    ax.spines[["top", "left", "right"]].set_visible(False)
    ax.spines["bottom"].set_color(RULE)
    ax.tick_params(length=0, pad=5, colors=MUTED)
    ax.set_axisbelow(True)
    ax.grid(axis="y", color=RULE, alpha=.65)
    for index, gradient in enumerate(GRADIENTS):
        heights = [pair[index] for pair in values]
        for i, (number, cells) in enumerate(zip(heights, groups, strict=True)):
            x = i + (index - .5) * .40
            if number > 0:
                ax.imshow([[0], [1]], extent=(x - .07, x + .07, 0, float(number)),
                          origin="lower", aspect="auto", interpolation="bicubic", cmap=gradient, zorder=3)
            cell = cells[index]
            label = f"{number:,.2f}" if unit == "秒" else cell.strip("*")
            bold = cell.startswith("**") and cell.endswith("**")
            ax.annotate(label, (x, float(number)), xytext=(0, 4),
                        textcoords="offset points", ha="center", va="bottom", fontsize=10,
                        color=INK if bold else MUTED, weight="bold" if bold else "normal")
    ax.legend(handles=[Patch(color=gradient(.52), label=name)
                       for gradient, name in zip(GRADIENTS, names, strict=True)],
              loc="lower left", bbox_to_anchor=(0, 1.005), ncols=2, frameon=False,
              borderaxespad=0, fontsize=9, handlelength=.9)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("readme", type=Path)
    cli.add_argument("output", type=Path)
    cli.add_argument("--version", required=True)
    args = cli.parse_args()
    readme = args.readme.read_text(encoding="utf-8")
    scores = score_tables(readme)
    benchmark_section = readme.partition("## 公开评测\n")[2]
    if not benchmark_section.lstrip().startswith(args.version + " "):
        cli.error("the README benchmark section must match --version")
    available = {font.name for font in font_manager.fontManager.ttflist}
    font = next((name for name in ("Microsoft YaHei", "Noto Sans CJK SC", "WenQuanYi Zen Hei") if name in available), None)
    if font is None:
        cli.error("install a CJK font to render the Chinese labels")
    plt.rcParams.update({"font.family": font, "text.color": INK, "figure.facecolor": PAPER, "axes.facecolor": PAPER})

    reading = "公网阅读与上下文体积"
    offline = "固定 HTML 正文提取（130 页）"
    research = "DRJ 研究自测"
    paired = next(row for row in scores[reading] if row[0] == "上下文统计配对页数")
    html_tools = ("DRJ", "Crawl4AI")
    panels = (
        ("搜索排序 · nDCG@10", "%", ("DRJ", "DDGS"),
         (("主集 · 48 题", "搜索", "nDCG@10", 1), ("官方文档 · 12 题", "搜索", "nDCG@10", 3))),
        ("公网阅读 · 正文片段召回", "%", html_tools,
         (("主集 · 24 页", reading, "正文片段召回", 1), ("扩展 · 24 页", reading, "正文片段召回", 3))),
        ("公网阅读 · P95 耗时", "秒", html_tools,
         (("主集 · 24 页", reading, "P95 毫秒", 1), ("扩展 · 24 页", reading, "P95 毫秒", 3))),
        ("阅读上下文 · 每页 P50 Token", "Token", html_tools,
         ((f"主集 · {paired[1]} 对", reading, "正文 P50 Token", 1),
          (f"扩展 · {paired[3]} 对", reading, "正文 P50 Token", 3))),
        ("固定 HTML 正文提取 · 130 页", "%", html_tools,
         (("召回", offline, "正文召回", 1), ("F1", offline, "正文 F1", 1))),
        ("站点爬取 · 目标页覆盖", "%", html_tools,
         (("3 站", "爬取（3 站）", "目标页覆盖率", 1),)),
        ("PDF 正文提取 · P95 耗时", "秒", ("DRJ", "pypdf"),
         (("5 份 · 双方召回 100%", "PDF 正文提取（5 份文件）", "P95 毫秒", 1),)),
        ("公网研究自测 · 12 题", "%", ("自动发现", "指定来源"),
         (("证据召回", research, "证据召回", 1), ("证据 F1", research, "证据 F1", 1))),
        ("PDF 研究自测 · 2 题", "%", ("自动发现", "指定 PDF"),
         (("证据召回", research, "证据召回", 3), ("页码召回", research, "已核验 PDF 页码召回", 3))),
    )
    fig, axes = plt.subplots(3, 3, figsize=(15, 11.5), dpi=160)
    fig.subplots_adjust(left=.071, right=.963, top=.843, bottom=.083, wspace=.30, hspace=.82)
    fig.text(.06, .962, "狄仁杰 · 测评重点分数", fontsize=28, weight="bold", va="top")
    fig.text(.95, .960, args.version, fontsize=14, color=MUTED, ha="right", va="top")
    fig.text(.063, .910, "同组较优值加粗 · 延迟和 Token 以较小值为优", fontsize=11, color=MUTED)
    for ax, (title, unit, names, entries) in zip(axes.flat, panels, strict=True):
        draw_panel(ax, title, unit, names, entries, scores)
    fig.text(.063, .030, "正文 Token 为 o200k_base 对 Markdown 的离线估算。完整分数与复现数据见 README。",
             fontsize=10.5, color=MUTED)
    fig.savefig(args.output)
    plt.close(fig)


if __name__ == "__main__":
    main()
