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


def score_tables(readme, benchmark_heading):
    tokens = MarkdownIt("commonmark").enable("table").parse(readme)
    tables = {}
    active = False
    section = None
    table = None
    for index, token in enumerate(tokens):
        if token.type == "heading_open":
            heading = tokens[index + 1].content
            if token.tag == "h2":
                active = heading == benchmark_heading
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
    seconds = unit in ("秒", "Seconds")
    scale = Decimal(1000) if seconds else Decimal(1)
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
            label = f"{number:,.2f}" if seconds else cell.strip("*")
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
    # ponytail: Match the two published README layouts directly. Use a shared data file if their tables diverge.
    english = "## Public benchmarks\n" in readme

    def local(chinese_text, english_text):
        return english_text if english else chinese_text

    heading = local("公开评测", "Public benchmarks")
    benchmark_section = readme.partition(f"## {heading}\n")[2]
    if not benchmark_section.lstrip().startswith(args.version + " "):
        cli.error("the README benchmark section must match --version")
    scores = score_tables(readme, heading)
    font = "DejaVu Sans"
    if not english:
        available = {font.name for font in font_manager.fontManager.ttflist}
        font = next((name for name in ("Microsoft YaHei", "Noto Sans CJK SC", "WenQuanYi Zen Hei") if name in available), None)
        if font is None:
            cli.error("install a CJK font to render the Chinese labels")
    plt.rcParams.update({"font.family": font, "text.color": INK, "figure.facecolor": PAPER, "axes.facecolor": PAPER})

    search = local("搜索", "Search")
    reading = local("公网阅读与上下文体积", "Live reading and context size")
    replay_section = local("固定 HTML 正文复测（130 页）", "Fixed HTML extraction rerun (130 pages)")
    replayed_html = replay_section in scores
    offline = replay_section if replayed_html else local(
        "固定 HTML 正文提取（130 页）", "Fixed HTML extraction (130 pages)"
    )
    crawling = local("爬取（3 站）", "Crawling (3 sites)")
    pdf = local("PDF 正文提取（5 份文件）", "PDF extraction (5 files)")
    research = local("DRJ 研究自测", "DRJ research self-tests")
    paired_metric = local("上下文统计配对页数", "Paired pages for context measurement")
    paired = next(row for row in scores[reading] if row[0] == paired_metric)
    passage_recall = local("正文片段召回", "Passage recall")
    latency = local("P95 毫秒", "P95 ms")
    tokens = local("正文 P50 Token", "Markdown P50 tokens")
    evidence_recall = local("证据召回", "Evidence recall")
    evidence_f1 = local("证据 F1", "Evidence F1")
    main_pages = local("主集 · 24 页", "Main · 24 pages")
    expanded_pages = local("扩展 · 24 页", "Expanded · 24 pages")
    seconds = local("秒", "Seconds")
    automatic = local("自动发现", "Automatic")
    html_tools = ("DRJ", "Crawl4AI")
    panels = (
        (local("搜索排序 · nDCG@10", "Search ranking · nDCG@10"), "%", ("DRJ", "DDGS"),
         ((local("主集 · 48 题", "Main\n48 queries"), search, "nDCG@10", 1),
          (local("官方文档 · 12 题", "Official docs\n12 queries"), search, "nDCG@10", 3))),
        (local("公网阅读 · 正文片段召回", "Live reading · Passage recall"), "%", html_tools,
         ((main_pages, reading, passage_recall, 1), (expanded_pages, reading, passage_recall, 3))),
        (local("公网阅读 · P95 耗时", "Live reading · P95 latency"), seconds, html_tools,
         ((main_pages, reading, latency, 1), (expanded_pages, reading, latency, 3))),
        (local("阅读上下文 · 每页 P50 Token", "Context · P50 tokens per page"), local("Token", "Tokens"), html_tools,
         ((local(f"主集 · {paired[1]} 对", f"Main\n{paired[1]} paired pages"), reading, tokens, 1),
          (local(f"扩展 · {paired[3]} 对", f"Expanded\n{paired[3]} paired pages"), reading, tokens, 3))),
        (local("固定 HTML · 130 页", "Fixed HTML · 130 pages"), "%", html_tools,
         ((local("精确率", "Precision"), offline, local("正文精确率", "Main-text precision"), 1),
          ("F1", offline, local("正文 F1", "Main-text F1"), 1))),
        (local("站点爬取 · 目标页覆盖", "Crawling · Target-page coverage"), "%", html_tools,
         ((local("3 站", "3 sites"), crawling, local("目标页覆盖率", "Target-page coverage"), 1),)),
        (local("PDF 正文提取 · P95 耗时", "PDF extraction · P95 latency"), seconds, ("DRJ", "pypdf"),
         ((local("5 份 · 双方召回 100%", "5 files · Both at 100% recall"), pdf, latency, 1),)),
        (local("公网研究自测 · 12 题", "Live research self-test · 12 questions"), "%",
         (automatic, local("指定来源", "With sources")),
         ((evidence_recall, research, evidence_recall, 1), (evidence_f1, research, evidence_f1, 1))),
        (local("PDF 研究自测 · 2 题", "PDF research self-test · 2 questions"), "%",
         (automatic, local("指定 PDF", "With PDFs")),
         ((evidence_recall, research, evidence_recall, 3),
          (local("页码召回", "Page recall"), research, local("已核验 PDF 页码召回", "Verified PDF page recall"), 3))),
    )
    fig, axes = plt.subplots(3, 3, figsize=(15, 11.5), dpi=160)
    fig.subplots_adjust(left=.071, right=.963, top=.843, bottom=.083, wspace=.30, hspace=.82)
    fig.text(.06, .962, local("狄仁杰 · 测评重点分数", "DiRenJie · Benchmark Highlights"),
             fontsize=28, weight="bold", va="top")
    version_label = args.version + local(" · HTML 复测", " · HTML rerun") if replayed_html else args.version
    fig.text(.95, .960, version_label, fontsize=14, color=MUTED, ha="right", va="top")
    fig.text(.063, .910, local("同组较优值加粗 · 延迟和 Token 以较小值为优",
                              "Better values are bold. Lower latency and token counts are better."),
             fontsize=11, color=MUTED)
    for ax, (title, unit, names, entries) in zip(axes.flat, panels, strict=True):
        draw_panel(ax, title, unit, names, entries, scores)
    note = local("正文 Token 由 o200k_base 离线估算。", "Markdown tokens are estimated with o200k_base.")
    if replayed_html:
        note += local(
            f" 固定 HTML 采用当前代码复测，其余分项来自 {args.version} 发布评测。",
            f" The fixed HTML panel uses the current reader rerun. The other panels use the {args.version} release results.",
        )
    fig.text(.063, .030, note, fontsize=10.5, color=MUTED)
    fig.savefig(args.output)
    plt.close(fig)


if __name__ == "__main__":
    main()
