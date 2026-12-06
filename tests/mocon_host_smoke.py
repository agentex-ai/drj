"""Smoke test the installable DRJ package with Mocon, a peer MCP fixture, and Chromium."""
import argparse
import http.server
import json
import os
import pathlib
import secrets
import shutil
import socket
import subprocess
import tarfile
import tempfile
import threading
import time
import urllib.request
import zipfile

REFERENCE = "https://doc.rust-lang.org/cargo/reference/workspaces.html"
INLINE_PAGE = "https://quotes.toscrape.com/js/"
JS_PAGE = "https://quotes.toscrape.com/scroll"
QUOTE = "The world as we have created it"
TOKEN = secrets.token_hex(24)
CHECKS = {}
PEER_CALLS = []
NATIVE_CALLS = []
CRAWL_PAGE = "https://books.toscrape.com/"
CRAWL_TEXT = "Remote crawler test page contains a verifiable excerpt."
CRAWL_JOB = secrets.token_hex(16)
PDF = "https://www.rfc-editor.org/rfc/rfc9309.pdf"
NATURAL_REQUEST = f'用十秒研究“robots.txt User-Agent” {PDF}，只查 rfc-editor.org，最多一个来源，不花钱'


class Fixture(http.server.BaseHTTPRequestHandler):
    backup_search = False
    remote_reader = False
    remote_crawler = False

    def log_message(self, *_):
        pass

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        try:
            if self.path == "/mcp":
                result = self.peer(data)
            elif self.path.startswith("/native/"):
                result = self.native(data)
            else:
                result = self.model(data)
            body = json.dumps(result).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except ConnectionError:
            pass
        except Exception as error:
            CHECKS.setdefault("fixture_error", repr(error))
            self.send_error(500)

    def peer(self, data):
        assert self.headers["Authorization"] == f"Bearer {TOKEN}"
        method = data["method"]
        reply = {"jsonrpc": "2.0", "id": data.get("id")}
        if method == "initialize":
            reply["result"] = {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}}
        elif method == "tools/list":
            reply["result"] = {"tools": [
                {"name": name, "inputSchema": {"type": "object"}}
                for name in ("peer_search", "peer_backup", "peer_model", "peer_reader", "peer_crawl")
            ]}
        elif method == "tools/call":
            params = data["params"]
            arguments = params["arguments"]
            assert TOKEN not in json.dumps(arguments)
            PEER_CALLS.append(params["name"])
            if params["name"] == "peer_search":
                if "resolver" in arguments["query"]:
                    time.sleep(8)
                output = {
                    "results": [{"url": REFERENCE, "title": "Cargo workspaces reference",
                                 "public_metadata": {"ranking": 1}}],
                    "public_metadata": {"index": "fixture"},
                    "grounded_answer": {"text": "文档 links to the workspace reference.", "citations": [{
                        "url": REFERENCE + "#the-workspace-section", "start_offset": 0, "end_offset": 6,
                        "public_metadata": {"native_span": [0, 2]}
                    }]},
                    "usage": {"cost_usd": 0.0025},
                }
            elif params["name"] == "peer_backup":
                assert "resolver" in arguments["query"]
                output = {"results": [{"url": REFERENCE, "title": "Cargo workspace resolver"}]}
            elif params["name"] == "peer_reader":
                assert arguments == {"url": JS_PAGE}
                output = {"url": JS_PAGE, "title": "Fixture quote", "truncated": False,
                          "text": f"{QUOTE} is a process of our thinking. It cannot be changed without changing our thinking."}
            elif params["name"] == "peer_crawl":
                assert arguments["url"] == CRAWL_PAGE and arguments["request_id"] == CRAWL_JOB
                action = arguments["action"]
                output = {"provider_job_id": "fixture-crawl-7", "state": "running"}
                if action == "start":
                    assert arguments["max_pages"] == 1 and arguments["max_depth"] == 1
                else:
                    assert arguments["provider_job_id"] == "fixture-crawl-7"
                    if action == "status":
                        page = {"text": CRAWL_TEXT, "depth": 1, "truncated": False}
                        output["pages"] = [dict(page, url="https://example.org/outside"),
                                           dict(page, url=CRAWL_PAGE + "catalogue/page-1.html")]
                    else:
                        assert action == "cancel"
                        output["state"] = "cancelled"
            else:
                assert params["name"] == "peer_model"
                assert arguments["evidence"][0]["citation_url"] == REFERENCE
                output = {"claims": [{"statement": "Workspace packages share a lockfile.", "sources": [1]}]}
            reply["result"] = {"structuredContent": output}
        else:
            reply["result"] = {}
        return reply

    def native(self, data):
        protocol = self.path.split("/")[2]
        assert not data.get("tools")
        claims = json.dumps({"claims": [{"statement": "Workspace packages share a lockfile.", "sources": [1]}]})
        if protocol == "openai-responses":
            assert self.path.endswith("/v1/responses") and self.headers["Authorization"] == f"Bearer {TOKEN}"
            assert data["model"] == "fixture-evidence" and data["max_output_tokens"] == 1024
            assert data["store"] is False and not data["stream"]
            instruction, query = [message["content"] for message in data["input"]]
            response = {"status": "completed",
                        "output": [{"type": "message", "content": [{"type": "output_text", "text": claims}]}],
                        "usage": {"input_tokens": 42, "output_tokens": 11, "total_tokens": 53}}
        else:
            assert protocol == "gemini" and self.path.endswith("/v1/models/fixture-evidence:generateContent")
            assert self.headers["x-goog-api-key"] == TOKEN and data["generationConfig"]["maxOutputTokens"] == 1024
            instruction = data["systemInstruction"]["parts"][0]["text"]
            query = data["contents"][0]["parts"][0]["text"]
            response = {"candidates": [{"content": {"parts": [{"text": claims}]}, "finishReason": "STOP"}],
                        "usageMetadata": {"promptTokenCount": 42, "candidatesTokenCount": 11, "totalTokenCount": 53}}
        assert "numbered public excerpts" in instruction and TOKEN not in query
        evidence = json.loads(query)
        assert set(evidence) == {"query", "evidence"}
        assert evidence["evidence"][0]["citation_url"] == REFERENCE
        assert evidence["evidence"][0]["index"] == 1
        NATIVE_CALLS.append(protocol)
        return response

    def model(self, data):
        available = {tool["function"]["name"] for tool in data["tools"]}
        if any(item["role"] == "user" and NATURAL_REQUEST in item["content"] for item in data["messages"]):
            return self.natural(data, available)
        assert {"web_search", "web_read", "web_research", "web_evidence", "web_monitor"} <= available
        mode = next((item["content"].split()[-1] for item in data["messages"]
                     if item["role"] == "user" and "DRJ capability case " in item["content"]), "default")
        enabled = mode != "default"
        peer = "remote-reader-fixture" if self.remote_reader else "peer"
        reader = f"{peer}/peer_reader" if self.remote_reader else "mocon-web-render/render"
        results = {item["tool_call_id"]: json.loads(item["content"]) for item in data["messages"]
                   if item["role"] == "tool"}

        def step(identifier, name, arguments):
            return {"id": identifier, "type": "function", "function": {
                "name": name, "arguments": json.dumps(arguments)}}

        def reply(text):
            return {"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": text}}]}

        if not results:
            research = {"query": "Cargo workspace shared Cargo.lock", "urls": [REFERENCE],
                        "synthesize": True, "trace": True, "timeout_ms": 16000}
            calls = [
                step("search", "web_search", {"query": "Rust Cargo workspaces reference"}),
                step("render", "web_read", {"url": JS_PAGE}),
                step("summary", "web_research", research),
                step("runtime", "web_monitor", {"action": "runtime"}),
            ]
            if enabled:
                calls[0] = step("search", "web_search", {"query": "Rust Cargo workspaces reference",
                                                         "host_budget": {"max_cost_microusd": 2500}})
                if mode != "peer":
                    calls[2] = step("summary", "web_research", dict(research, host_budget={"max_tokens": 100}))
                calls.append(step("over_budget", "web_search", {"query": "Rust Cargo workspaces reference",
                                       "host_budget": {"max_cost_microusd": 2499}}))
                calls.append(step("unknown_bound", "web_search", {"query": "Rust Cargo workspaces reference",
                                       "host_budget": {"max_tokens": 1000}}))
                calls.append(step("slow", "web_search", {"query": "Cargo workspace resolver"}))
            if self.remote_crawler:
                calls += [step("remote_providers", "web_crawl", {"action": "remote_providers"}),
                          step("remote_start", "web_crawl", {"action": "remote_start", "url": CRAWL_PAGE,
                               "job_id": CRAWL_JOB, "capability": f"{peer}/peer_crawl", "max_pages": 1,
                               "max_depth": 1})]
        elif not enabled:
            assert results["runtime"]["status"] == "ok" and "runtime_totals" in results["runtime"]
            assert results["render"]["reason"] == "render_required", results["render"]
            assert results["summary"]["synthesis"]["status"] == "unavailable", results["summary"]
            assert results["search"]["results"] and all(
                attempt["provider"] != "host" for attempt in results["search"]["attempts"])
            if self.remote_crawler:
                assert results["remote_providers"]["capabilities"] == []
                assert results["remote_start"]["reason"] == "host_capability_missing"
            CHECKS["without_grants"] = {"search": "built_in", "browser": results["render"]["reason"],
                                         "model": results["summary"]["synthesis"]["status"]}
            return reply("Built-in fallback verified.")
        elif "proof" not in results:
            assert results["runtime"]["status"] == "ok" and "host_providers" in results["runtime"]
            CHECKS["runtime_verified"] = True
            render = results["render"]
            CHECKS["render_status"] = {field: render.get(field) for field in ("status", "method", "reason", "host_read")}
            search = results["search"]
            cost_trace = next(entry for entry in search["attempts"] if entry["provider"] == "host")
            assert cost_trace["reserved"] == {"max_cost_microusd": 2500}, cost_trace
            assert cost_trace["reported_cost_usd"] == 0.0025, cost_trace
            for identifier, reason in (("over_budget", "insufficient_budget"), ("unknown_bound", "bounds_unknown")):
                rejected = results[identifier]
                assert rejected["results"] and "host_search" not in rejected, rejected
                trace = next(entry for entry in rejected["attempts"] if entry["provider"] == "host")
                assert trace["status"] == "host_budget" and trace["budget_reason"] == reason, rejected
                CHECKS[identifier] = trace
            assert any(src.get("capability") == f"{peer}/peer_search" and src.get("public_metadata") == {"ranking": 1}
                       for hit in search["results"] if hit["url"] == REFERENCE for src in hit["sources"]), search
            grounding = search["host_search"]
            assert grounding["public_metadata"] == {"index": "fixture"}, grounding
            answer = grounding["grounded_answer"]
            citation = answer["citations"][0]
            assert citation["url"] == REFERENCE + "#the-workspace-section", citation
            assert answer["text"].encode()[citation["start_offset"]:citation["end_offset"]].decode() == "文档"
            assert citation["public_metadata"] == {"native_span": [0, 2]}, citation
            CHECKS["provider_grounding_verified"] = True
            slow = results["slow"]
            slow_trace = next(entry for entry in slow["attempts"] if entry["provider"] == "host")
            if self.backup_search:
                assert slow_trace["capability"] == f"{peer}/peer_backup", slow
                assert [attempt["status"] for attempt in slow_trace["attempts"]] == ["host_timeout", "ok"], slow
            else:
                assert slow["results"] and slow_trace["status"] == "host_timeout", slow
            summary = results["summary"]
            assert summary["evidence"] and summary["synthesis"]["claims"][0]["evidence_indices"] == [1], summary
            collection = summary["collection"]
            assert collection["timeout_ms"] == 16000 and collection["pending_sources"] == 0, collection
            source, = collection["sources"]
            assert source["url"] == REFERENCE and source["status"] == "evidence", source
            assert isinstance(source["elapsed_ms"], int) and source["source_id"] == summary["evidence"][0]["source_id"], source
            CHECKS["research_source_trace"] = source
            synthesis = summary["synthesis"]
            expected_model = f"{peer}/peer_model" if mode == "peer" else f"mocon-model/{mode}/evidence"
            assert synthesis["attempt"]["capability"] == expected_model, synthesis
            CHECKS["model_attempt"] = synthesis["attempt"]
            if mode != "peer":
                assert synthesis["usage"] == {"input_tokens": 42, "output_tokens": 11, "total_tokens": 53}, synthesis
                assert synthesis["attempt"]["reserved"] == {"max_tokens": 100}, synthesis
                CHECKS["native_model_usage"] = synthesis["usage"]
            assert render["method"] == ("host_reader" if self.remote_reader else "host_browser"), render
            assert QUOTE in render["markdown"] and render["host_read"]["capability"] == reader, render
            calls = [
                step("proof", "web_evidence", {"source_id": render["source_id"], "quote": QUOTE}),
                step("find", "web_evidence", {"action": "find", "source_id": render["source_id"],
                                              "topic": "world thinking"}),
                step("trace", "web_monitor", {"action": "trace"}),
            ]
            if self.remote_crawler:
                assert f"{peer}/peer_crawl" in results["remote_providers"]["capabilities"]
                assert results["remote_start"]["status"] == "running" and results["remote_start"]["job_id"] == CRAWL_JOB
                calls.append(step("remote_status", "web_crawl", {"action": "remote_status", "job_id": CRAWL_JOB}))
            CHECKS["authorized"] = {"search": f"{peer}/peer_search",
                                    "search_timeout": f"{peer}/peer_backup" if self.backup_search else "built_in_fallback",
                                    "reader" if self.remote_reader else "browser": reader, "model": expected_model}
            CHECKS["peer_attempts"] = [next(a for a in output["attempts"] if a["provider"] == "host")
                                       for output in (search, slow)]
        else:
            assert results["proof"]["verified"] is True, results["proof"]
            assert results["proof"]["metadata"]["host_read"]["capability"] == reader
            ledger = results["trace"]
            assert any(row["capability"] == f"{peer}/peer_search" and row["reported_cost_usd"] == 0.0025
                       for row in ledger["attempts"]), ledger
            CHECKS["provider_fee_trace_verified"] = True
            found = results["find"]
            assert any(QUOTE in passage["text_span"]
                       and passage["start_offset"] <= results["proof"]["start_offset"]
                       and passage["end_offset"] >= results["proof"]["end_offset"]
                       for passage in found["passages"]), found
            CHECKS["reader_quote_verified" if self.remote_reader else "browser_quote_verified"] = True
            CHECKS["find_passage_verified"] = True
            if self.remote_crawler:
                crawled = results["remote_status"]
                assert crawled["status"] == "running" and crawled["processed"] == 1 and crawled["rejected_pages"] == 1
                if "remote_cancel" not in results:
                    return {"choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "tool_calls": [
                        step("remote_cancel", "web_crawl", {"action": "remote_cancel", "job_id": CRAWL_JOB}),
                        step("remote_proof", "web_evidence", {"source_id": crawled["results"][0]["source_id"], "quote": CRAWL_TEXT}),
                    ]}}]}
                assert results["remote_cancel"]["status"] == "cancelled" and results["remote_cancel"]["processed"] == 1
                assert results["remote_proof"]["verified"] is True
                assert results["remote_proof"]["metadata"]["host_crawl"]["capability"] == f"{peer}/peer_crawl"
                CHECKS["remote_crawler_verified"] = True
            return reply("Authorized capabilities and evidence verified.")
        return {"choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "tool_calls": calls}}]}

    def natural(self, data, available):
        assert "web_task" in available and {name for name in available if name.startswith("web_")} == {"web_task"}
        schema = next(tool["function"]["parameters"] for tool in data["tools"] if tool["function"]["name"] == "web_task")
        assert list(schema["properties"]) == ["request"] and schema["required"] == ["request"], schema
        done = {item["tool_call_id"]: json.loads(item["content"]) for item in data["messages"] if item["role"] == "tool"}
        if "inline_read" in done:
            read = done["inline_read"]
            assert read["status"] == "ok" and read["method"] == "http_inline_data", read
            assert read["citation_url"] == INLINE_PAGE and read["host_read"] is None, read
            assert QUOTE in read["markdown"] and "Albert Einstein" in read["markdown"], read
            CHECKS["natural_inline_read_verified"] = {
                "url": read["citation_url"], "method": read["method"], "timing": read["timing"],
            }
            return {"choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": "Verified PDF citations and inline quote reading."}}]}
        if "located" in done:
            located = done["located"]
            assert located["operation"] == "web_evidence" and located["citation_url"] == PDF, located
            passage = next(p for p in located["passages"] if "pdf_location" in p)
            CHECKS["natural_pdf_passage_located"] = passage["pdf_location"]
            request = f"Read {INLINE_PAGE}"
            identifier = "inline_read"
        elif "proof" in done:
            proof = done["proof"]
            assert proof["operation"] == "web_evidence" and proof["verdict"] == "quote_found", proof
            assert proof["sources"][0]["pdf_location"]["url"].startswith(PDF + "#page="), proof
            CHECKS["natural_pdf_quote_verified"] = proof["sources"][0]["pdf_location"]
            request = f'在证据中查找“robots.txt User-Agent” {proof["sources"][0]["source_id"]}'
            identifier = "located"
        elif "research" in done:
            result = done["research"]
            assert result["operation"] == "web_research" and result["collection"]["timeout_ms"] == 10000, result
            assert result["collection"]["source_domain"] == "rfc-editor.org", result
            quote = next(q for q in result["evidence"] if q["citation_url"] == PDF and "pdf_location" in q)
            line = max(quote["text_span"].splitlines(), key=len).strip()
            request = f'核对引文“{line}” {quote["source_id"]}'
            identifier = "proof"
        else:
            request = NATURAL_REQUEST
            identifier = "research"
        call = {"id": identifier, "type": "function", "function": {"name": "web_task", "arguments": json.dumps({"request": request})}}
        return {"choices": [{"finish_reason": "tool_calls", "message": {"role": "assistant", "tool_calls": [call]}}]}


def run(options, service, directory, enabled):
    plugins = directory / "plugins"
    plugins.mkdir(parents=True)
    if options.package.suffix == ".zip":
        with zipfile.ZipFile(options.package) as archive:
            for name in ("drj/plugin.toml", "drj/drj.exe"):
                archive.extract(name, plugins)
    else:
        with tarfile.open(options.package, "r:gz") as archive:
            for name in ("drj/plugin.toml", "drj/drj"):
                archive.extract(name, plugins, filter="data")
    if not options.natural:
        # The advanced broker checks call the stable structured MCP tools directly.
        manifest = plugins / "drj" / "plugin.toml"
        legacy = ["web_search", "web_fetch", "web_read", "web_discover", "web_crawl", "web_research", "web_evidence", "web_monitor"]
        manifest.write_text(manifest.read_text(encoding="utf-8").replace('tools = ["web_task"]', "tools = " + json.dumps(legacy)), encoding="utf-8")
    peer_id = "remote-reader-fixture" if options.remote_reader else "peer"
    peer = plugins / peer_id
    peer.mkdir()
    (peer / "plugin.toml").write_text(
        f'''version=1
title="Test peer"
description="Host capability fixture"
instructions="Return fixture content."
[mcp_server]
endpoint="http://127.0.0.1:{service.server_port}/mcp"
bearer_token_env="DRJ_FIXTURE_PEER_TOKEN"
tools=["peer_search","peer_backup","peer_model","peer_reader","peer_crawl"]
''', encoding="utf-8")
    if enabled:
        grants = [(peer_id, "peer_search", "search")]
        if options.remote_crawler:
            grants.append((peer_id, "peer_crawl", "crawl"))
        if options.remote_reader:
            grants.append((peer_id, "peer_reader", "reader"))
        else:
            renderer = plugins / "web-render"
            package_dir = renderer / "node_modules" / "playwright-core"
            shutil.copytree(options.playwright_core, package_dir)
            (renderer / "web-render.toml").write_text(
                f'version=1\nkind="web-render"\nbrowser={json.dumps(options.chrome.as_posix())}\n'
                f'node={json.dumps(shutil.which("node"))}\n', encoding="utf-8")
            grants.append(("mocon-web-render", "render", "browser"))
        if options.backup_search:
            grants.append((peer_id, "peer_backup", "search"))
        if options.native_model:
            native = plugins / options.native_model
            native.mkdir()
            (native / "model.toml").write_text(
                f'version=1\ntitle="Native evidence fixture"\nprotocol="{options.native_model}"\n'
                f'base_url="http://127.0.0.1:{service.server_port}/native/{options.native_model}/v1"\n'
                'api_key_env="DRJ_FIXTURE_NATIVE_TOKEN"\n[models.evidence]\nmodel="fixture-evidence"\ntools=true\n',
                encoding="utf-8")
            usage_plugin = plugins / "model-usage"
            usage_plugin.mkdir()
            (usage_plugin / "model-usage.toml").write_text('version=1\nkind="model-usage"\n', encoding="utf-8")
            grants.extend([("mocon-model", "missing/route", "model"),
                           ("mocon-model", f"{options.native_model}/evidence", "model")])
        else:
            grants.append((peer_id, "peer_model", "model"))
        (directory / "mcp-grants.toml").write_text(
            'version=1\n' + ''.join(
                f'[[grants]]\ncaller="drj"\npeer="{peer_id}"\ntool="{tool}"\nkind="{kind}"\n'
                + ('bounds={max_cost_microusd=2500}\n' if tool == "peer_search" else '')
                + ('bounds={max_tokens=100}\n' if peer_id == "mocon-model" and tool != "missing/route" else '')
                for peer_id, tool, kind in grants
            ), encoding="utf-8")
    else:
        # A peer-supplied authorization is ignored by the host.
        (peer / "mcp-grants.toml").write_text(
            'version=1\n[[grants]]\ncaller="drj"\npeer="peer"\ntool="peer_search"\nkind="search"\n',
            encoding="utf-8")
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    key = secrets.token_hex(24)
    (directory / "edge.toml").write_text(
        f'version=1\nlisten="127.0.0.1:{port}"\nbearer_token_env="DRJ_FIXTURE_EDGE_TOKEN"\n',
        encoding="utf-8")
    (directory / "models.toml").write_text(
        f"[providers.local]\nbase_url='http://127.0.0.1:{service.server_port}/v1'\n"
        "[routes]\nfixture=[{provider='local',model='fixture',tools=true}]\n", encoding="utf-8")
    env = dict(os.environ, MOCON_HOME=str(directory), DRJ_FIXTURE_PEER_TOKEN=TOKEN,
               DRJ_FIXTURE_NATIVE_TOKEN=TOKEN, DRJ_FIXTURE_EDGE_TOKEN=key)
    with (directory / "mocon.log").open("w+b") as log:
        proc = subprocess.Popen([options.mocon, "--edge"], cwd=directory, env=env, stdout=log, stderr=log,
                                creationflags=subprocess.CREATE_NO_WINDOW)

        def api(path, data=None):
            request = urllib.request.Request(
                f"http://127.0.0.1:{port}{path}", data=json.dumps(data).encode() if data is not None else None,
                headers={"Authorization": f"Bearer {key}", "Content-Type": "application/json",
                         "Idempotency-Key": secrets.token_hex(16)})
            with urllib.request.urlopen(request, timeout=5) as response:
                return json.load(response)

        try:
            for _ in range(100):
                if proc.poll() is not None:
                    raise RuntimeError(f"Mocon exited with {proc.returncode}")
                try:
                    caps = api("/v1/capabilities")
                    break
                except OSError:
                    time.sleep(.15)
            else:
                raise RuntimeError("Mocon startup timed out")
            assert any(item["id"] == "drj" for item in caps["workflows"]), caps
            mode = (options.native_model or "peer") if enabled else "default"
            prompt = NATURAL_REQUEST if options.natural else f"DRJ capability case {mode}"
            started = time.monotonic()
            run = api("/v1/runs", {"prompt": prompt, "model": "fixture", "workflow": "drj"})
            identity = run.get("id") or run.get("run_id") or run.get("run", {}).get("id")
            assert identity, run
            for _ in range(425):
                status = api(f"/v1/runs/{identity}")
                if status["status"] in {"complete", "failed", "stopped", "interrupted"}:
                    break
                time.sleep(.2)
            assert status["status"] == "complete", (status.get("error"), CHECKS)
            wall_key = "authorized_wall_ms" if enabled else "without_grants_wall_ms"
            CHECKS[wall_key] = round((time.monotonic() - started) * 1000)
            if enabled and options.native_model:
                for _ in range(40):
                    usage = api("/v1/model-usage")
                    row = next((item for item in usage["models"] if item["model"] == "fixture-evidence"), None)
                    if row and row["with_usage"]:
                        break
                    time.sleep(.1)
                assert row and row["provider"] == f"plugin/{options.native_model}" and row["responses"] == 1, usage
                assert row["total_tokens"] == 53, row
                CHECKS["gateway_usage"] = {key: row[key] for key in ("provider", "model", "responses", "total_tokens")}
        finally:
            proc.terminate()
            proc.wait(timeout=8)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mocon", type=pathlib.Path)
    parser.add_argument("chrome", type=pathlib.Path)
    parser.add_argument("playwright_core", type=pathlib.Path)
    parser.add_argument("--package", type=pathlib.Path, default=pathlib.Path("target/dist/drj-windows-x64.zip"))
    parser.add_argument("--native-model", choices=("openai-responses", "gemini"))
    parser.add_argument("--backup-search", action="store_true")
    parser.add_argument("--remote-reader", action="store_true")
    parser.add_argument("--remote-crawler", action="store_true")
    parser.add_argument("--natural", action="store_true", help="Verify the shipped one-sentence tool and PDF citations")
    options = parser.parse_args()
    options.mocon = options.mocon.resolve()
    options.chrome = options.chrome.resolve()
    options.playwright_core = options.playwright_core.resolve()
    Fixture.backup_search = options.backup_search
    Fixture.remote_reader = options.remote_reader
    Fixture.remote_crawler = options.remote_crawler
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as service, tempfile.TemporaryDirectory() as temp:
        worker = threading.Thread(target=service.serve_forever, daemon=True)
        worker.start()
        try:
            run(options, service, pathlib.Path(temp) / "defaults", False)
            assert not PEER_CALLS and not NATIVE_CALLS
            if options.natural:
                assert CHECKS["natural_pdf_quote_verified"]
                assert CHECKS["natural_pdf_passage_located"]
                assert CHECKS["natural_inline_read_verified"]
                print(json.dumps(CHECKS, ensure_ascii=True, sort_keys=True))
                raise SystemExit(0)
            run(options, service, pathlib.Path(temp) / "enabled", True)
            assert CHECKS["reader_quote_verified" if options.remote_reader else "browser_quote_verified"]
            expected = ["peer_search", "peer_search"]
            if options.remote_crawler:
                expected += ["peer_crawl"] * 3
            if options.remote_reader:
                expected.append("peer_reader")
            if options.backup_search:
                expected.append("peer_backup")
            if not options.native_model:
                expected.append("peer_model")
            assert NATIVE_CALLS == ([options.native_model] if options.native_model else [])
            assert sorted(PEER_CALLS) == sorted(expected)
            CHECKS["observed_search_provider_calls"] = PEER_CALLS.count("peer_search")
            print(json.dumps(CHECKS, ensure_ascii=True, sort_keys=True))
        finally:
            service.shutdown()
            worker.join(timeout=5)
