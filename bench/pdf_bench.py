"""Run the same PDF bytes through DRJ and pypdf, then score PDF research."""

import argparse
from hashlib import sha256
from importlib.metadata import version
from io import BytesIO
from itertools import islice
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from time import perf_counter_ns

MAX_FILE = 8 * 1024 * 1024
MAX_TEXT = 512 * 1024
MAX_PAGES = 128
EXTRACTOR_TIMEOUT = 24


def pypdf_worker():
    from pypdf import PdfReader

    pdf = sys.stdin.buffer.read(MAX_FILE + 1)
    if len(pdf) > MAX_FILE:
        raise ValueError("PDF exceeds the input limit")
    reader = PdfReader(BytesIO(pdf))
    if reader.is_encrypted:
        print(json.dumps({"Err": "Encrypted"}))
        return
    remaining = MAX_TEXT
    body = []
    for page in islice(reader.pages, MAX_PAGES):
        text = (page.extract_text() or "").strip().encode("utf-8")[:remaining]
        if text:
            body.append(text.decode("utf-8", errors="ignore"))
            remaining -= len(text) + 2
        if remaining <= 0:
            break
    print(json.dumps({"Ok": {"body": "\n\n".join(body)}}))


def extract(command, pdf):
    start = perf_counter_ns()
    try:
        process = subprocess.run(command, input=pdf, capture_output=True, timeout=EXTRACTOR_TIMEOUT)
        if process.returncode:
            output = {"status": "error", "reason": "extractor_exit", "exit_code": process.returncode}
        else:
            result = json.loads(process.stdout)
            body = result.get("Ok", {}).get("body", "")
            output = {"status": "ok" if body else "unavailable", "reason": result.get("Err"),
                      "markdown": body.encode("utf-8")[:20_000].decode("utf-8", errors="ignore")}
    except subprocess.TimeoutExpired:
        output = {"status": "timeout", "reason": "pdf_extractor_deadline"}
    return output, (perf_counter_ns() - start) // 1_000_000


def label_report(path):
    _, body = path.read_text(encoding="utf-8").split("\n\n", 1)
    path.write_text(
        "# PDF 正文与证据横评\n\n"
        "DRJ 和 pypdf 读取同一份已下载的 PDF。阅读耗时从提取器启动到返回正文。"
        "研究耗时包含公网搜索和取证。证据召回接受题库指定的官方 HTML 等价来源，"
        "PDF 页码召回须由原 PDF 的快照核验引文与页码。\n\n" + body,
        encoding="utf-8",
    )


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("cases", type=Path)
    cli.add_argument("drj", type=lambda path: Path(path).resolve())
    cli.add_argument("bench", type=lambda path: Path(path).resolve())
    cli.add_argument("output", type=Path)
    args = cli.parse_args()
    pypdf_version = version("pypdf")
    corpus_raw = args.cases.read_bytes()
    corpus = json.loads(corpus_raw)
    args.output.mkdir(parents=True, exist_ok=False)
    raw = args.output / "raw.jsonl"
    commands = {
        "drj": [args.bench, "--pdf-worker"],
        "pypdf": [sys.executable, Path(__file__).resolve(), "--pypdf-worker"],
    }

    with tempfile.TemporaryDirectory() as directory:
        env = dict(os.environ, LOCALAPPDATA=directory, XDG_DATA_HOME=directory)
        with raw.open("w", encoding="utf-8", newline="\n") as output:
            for case in corpus["read"]:
                response = subprocess.run([args.drj, f'Download {case["url"]}'], env=env,
                                          capture_output=True, check=True, timeout=25)
                download = json.loads(response.stdout)
                file = download.get("download")
                pdf = Path(file["path"]).read_bytes() if file else b""
                digest = sha256(pdf).hexdigest()
                if file and digest != file["sha256"]:
                    cli.error(f'PDF fingerprint mismatch: {case["id"]}')
                for tool, command in commands.items():
                    if b"%PDF-" in pdf[:1024]:
                        result, elapsed_ms = extract(command, pdf)
                        result.update(citation_url=download["url"], file_sha256=digest, file_bytes=len(pdf))
                    else:
                        result = {"status": "skipped", "reason": download.get("reason") or "pdf_input_unavailable"}
                        elapsed_ms = 0
                    row = dict(lane="read", id=case["id"], tool=tool, elapsed_ms=elapsed_ms,
                               status=result["status"], output=result)
                    output.write(json.dumps(row) + "\n")
                    print(row["id"], tool, row["status"], f"{elapsed_ms} ms", flush=True)

        research = Path(directory) / "research.json"
        research.write_text(json.dumps({"version": corpus["version"], "search": [], "read": [],
                                        "crawl": [], "research": corpus["research"]}), encoding="utf-8")
        results = Path(directory) / "research"
        subprocess.run([args.bench, "run", research, results, "--seeded-research"], check=True)
        with raw.open("ab") as output:
            output.write((results / "raw.jsonl").read_bytes())
        research_run = json.loads((results / "run.json").read_bytes())

    subprocess.run([args.bench, "score", args.cases, raw, args.output], check=True)
    label_report(args.output / "report.md")
    (args.output / "run.json").write_text(json.dumps({
        "candidate_version": research_run["candidate_version"],
        "download_binary_sha256": sha256(args.drj.read_bytes()).hexdigest(),
        "corpus_sha256": sha256(corpus_raw).hexdigest(),
        "pypdf": pypdf_version, "max_pages": MAX_PAGES, "max_text_bytes": MAX_TEXT,
        "extractor_timeout_seconds": EXTRACTOR_TIMEOUT,
        "read_timing": "extractor subprocess, including startup and excluding download",
        "sample_count": raw.read_bytes().count(b"\n"),
        "research": research_run,
    }, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    if sys.argv[1:] == ["--pypdf-worker"]:
        pypdf_worker()
    else:
        main()
