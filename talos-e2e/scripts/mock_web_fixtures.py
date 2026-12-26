"""Controlled local loopback HTTP fixtures for mock-mode web E2E cases."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from typing import Any
from urllib.parse import parse_qs, urlsplit

from e2e_net import JsonFixtureHandler, start_http_server


MOCK_SEARCH_KEY = "mock-web-search-key"

WEB_FETCH_HTML = (
    "<!doctype html><html><head><title>Example Domain</title></head>"
    "<body><h1>Example Domain</h1>"
    "<p>This domain is served by the local controlled WebFetch E2E fixture.</p>"
    "</body></html>"
).encode("utf-8")

MCP_NEWS_HTML = """<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Hacker News</title></head>
<body>
  <h1>Hacker News</h1>
  <ol>
    <li><a href="#upvote1">upvote</a> <a href="https://example.org/story-1">Rust 2026 compiler speedup benchmarks released</a></li>
    <li><a href="#upvote2">upvote</a> <a href="https://example.org/story-2">Local-first SQLite sync engine architecture notes</a></li>
    <li><a href="#upvote3">upvote</a> <a href="https://example.org/story-3">Deterministic E2E testing with mock LLM gateways</a></li>
    <li><a href="#upvote4">upvote</a> <a href="https://example.org/story-4">Zero-copy SSE streaming parser in async Rust</a></li>
    <li><a href="#upvote5">upvote</a> <a href="https://example.org/story-5">Playwright MCP browser automation workflow guide</a></li>
    <li><a href="#upvote6">upvote</a> <a href="https://example.org/story-6">Sandboxed command execution lessons on macOS and Linux</a></li>
  </ol>
</body>
</html>
""".encode("utf-8")


def _positive_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool) and value >= 1


class _WebFetchHandler(JsonFixtureHandler):
    def do_GET(self) -> None:
        if urlsplit(self.path).path != "/example.com":
            self.send_json(404, {"error": "not found"})
            return
        self.send_bytes(200, WEB_FETCH_HTML, "text/html; charset=utf-8")


class _McpNewsHandler(JsonFixtureHandler):
    def do_GET(self) -> None:
        if urlsplit(self.path).path != "/news":
            self.send_json(404, {"error": "not found"})
            return
        self.send_bytes(200, MCP_NEWS_HTML, "text/html; charset=utf-8")


class _WebSearchHandler(JsonFixtureHandler):
    def _read_json(self) -> dict[str, Any] | None:
        length = int(self.headers.get("Content-Length") or "0")
        if length <= 0:
            return None
        try:
            parsed = json.loads(self.rfile.read(length).decode("utf-8"))
        except (ValueError, UnicodeDecodeError):
            return None
        return parsed if isinstance(parsed, dict) else None

    def do_POST(self) -> None:
        path = urlsplit(self.path).path
        body = self._read_json()
        if body is None:
            self.send_json(400, {"error": "invalid json body"})
            return

        if path == "/firecrawl/v2/search":
            if self.headers.get("Authorization") != f"Bearer {MOCK_SEARCH_KEY}":
                self.send_json(401, {"success": False, "error": "unauthorized"})
                return
            query = body.get("query")
            limit = body.get("limit")
            domains = body.get("include_domains") or body.get("includeDomains")
            if not isinstance(query, str) or not query.strip() or not _positive_int(limit):
                self.send_json(400, {"success": False, "error": "invalid query or limit"})
                return
            if not isinstance(domains, list) or "firecrawl.dev" not in domains:
                self.send_json(400, {"success": False, "error": "missing or invalid include_domains"})
                return
            self.send_json(
                200,
                {
                    "success": True,
                    "data": {
                        "web": [
                            {
                                "url": "https://firecrawl.dev/docs/features/search",
                                "title": "Firecrawl Search API",
                                "description": "Local controlled fixture result for Firecrawl Search API.",
                            },
                            {
                                "url": "https://firecrawl.dev/api-reference/endpoint/search",
                                "title": "Firecrawl Search Endpoint Reference",
                                "description": "Secondary controlled fixture result for Firecrawl.",
                            },
                        ]
                    },
                },
            )
            return

        if path == "/tavily/search":
            query = body.get("query")
            max_results = body.get("max_results")
            domains = body.get("include_domains")
            if body.get("api_key") != MOCK_SEARCH_KEY:
                self.send_json(401, {"error": "unauthorized"})
                return
            if not isinstance(query, str) or not query.strip() or not _positive_int(max_results):
                self.send_json(400, {"error": "invalid query or max_results"})
                return
            if not isinstance(domains, list) or "tavily.com" not in domains:
                self.send_json(400, {"error": "missing or invalid include_domains"})
                return
            self.send_json(
                200,
                {
                    "query": query,
                    "response_time": 0.05,
                    "results": [
                        {
                            "title": "Tavily Search API",
                            "url": "https://tavily.com/docs/search-api",
                            "content": "Local controlled fixture result for Tavily Search API.",
                            "score": 0.99,
                        },
                        {
                            "title": "Tavily Search Parameters",
                            "url": "https://tavily.com/docs/parameters",
                            "content": "Secondary controlled fixture result for Tavily.",
                            "score": 0.95,
                        },
                    ],
                },
            )
            return

        self.send_json(404, {"error": "not found"})

    def do_GET(self) -> None:
        parsed = urlsplit(self.path)
        if parsed.path != "/brave/res/v1/web/search":
            self.send_json(404, {"error": "not found"})
            return
        if self.headers.get("X-Subscription-Token") != MOCK_SEARCH_KEY:
            self.send_json(401, {"error": "unauthorized"})
            return
        params = parse_qs(parsed.query)
        q_vals = params.get("q") or []
        count_vals = params.get("count") or []
        if not q_vals or not q_vals[0].strip() or not count_vals or not count_vals[0].isdigit() or int(count_vals[0]) < 1:
            self.send_json(400, {"error": "invalid q or count parameter"})
            return
        self.send_json(
            200,
            {
                "web": {
                    "results": [
                        {
                            "title": "Brave Search API",
                            "url": "https://brave.com/search/api/",
                            "description": "Local controlled fixture result for Brave Search API.",
                        },
                        {
                            "title": "Brave Search Documentation",
                            "url": "https://brave.com/search/api/docs",
                            "description": "Secondary controlled fixture result for Brave.",
                        },
                    ]
                }
            },
        )


MODES: dict[str, tuple[type[JsonFixtureHandler], str]] = {
    "web_fetch": (_WebFetchHandler, "/example.com"),
    "web_search": (_WebSearchHandler, ""),
    "mcp": (_McpNewsHandler, "/news"),
}


def start_fixture(mode: str) -> tuple[Any, str, int]:
    if mode not in MODES:
        raise ValueError(f"unsupported web fixture mode: {mode!r}")
    handler_cls, suffix = MODES[mode]
    server, _thread, port = start_http_server(handler_cls)
    return server, f"http://127.0.0.1:{port}{suffix}", port


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Run a command with a controlled local web fixture.")
    parser.add_argument("--mode", required=True, choices=sorted(MODES))
    target_env = parser.add_mutually_exclusive_group(required=True)
    target_env.add_argument("--url-env")
    target_env.add_argument("--port-env")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args(argv)
    cmd = list(args.command)
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        parser.error("a command after -- is required")

    server, url, port = start_fixture(args.mode)
    try:
        env = dict(os.environ)
        if args.url_env:
            env[args.url_env] = url
        else:
            env[args.port_env] = str(port)
        return subprocess.run(cmd, env=env, check=False).returncode
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    raise SystemExit(main())
