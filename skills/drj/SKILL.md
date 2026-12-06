---
name: drj
description: Search, read, research, monitor, or crawl public websites with the DRJ MCP tools. Use when the user needs original web sources, verifiable excerpts, or changes to a specific public page.
---

Use `web_task` when the installed DRJ server exposes it. Pass one natural-language `request` with the user's time limit, URLs, quoted text, or saved job ID included in the sentence. For example, `用十秒研究“robots.txt User-Agent” https://www.rfc-editor.org/rfc/rfc9309.pdf`. Check the reported operation, inspect any gaps, and cite `pdf_location.url` for an exact PDF excerpt.

With structured MCP tools, use `web_search` to find candidates and `web_read` to obtain original text and a `source_id`. Use `web_research` for several sources, including `urls` when the user supplies references. Treat snippets and `host_search.grounded_answer` as provider reports. Read the cited source before relying on either.

Use `web_evidence(action=find)` to locate a topic beyond the first page of a snapshot. Cite the returned `citation_url` and preserve the `source_id` and offsets when exact verification matters. Use `verify` for an exact quote or `check` for a typed statement with explicit context and candidate values. Report missing, incomplete, or conflicting evidence when it affects the answer.

Use `web_crawl(action=start)` for site traversal. Keep its `job_id` for status, pause, resume, or cancellation. For a remote crawl the user directs you to use, discover granted providers with `remote_providers`, then select one for `remote_start`. Keep the local `job_id` for `remote_status` and `remote_cancel`. Use `web_monitor` to check recurring changes and preserve both snapshot IDs when a page changes.
