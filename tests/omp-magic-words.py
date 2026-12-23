#!/usr/bin/env python3
"""Integration tests for home/.pi/agent/extensions/magic-words against live omp.

Verifies two real boundaries using an isolated HOME / PI_CODING_AGENT_DIR:
1. Interactive TUI PTY: auto-discovery renders animated 24-bit RGB shimmer on
   `flakenosis` alongside built-in `workflowz`, exempts `flakenosis` from
   spellcheck underlines, and does not shimmer inline code `` `flakenosis` ``.
2. ACP JSON-RPC (`omp acp`, Switchboard's driver): both `session/new` and
   `session/load` deliver the hidden `flakenosis-notice` (`display: false`) to
   the model request and session JSONL on prose triggers, and omit it when
   `flakenosis` appears only in inline code.
"""

from __future__ import annotations

import glob
import http.server
import json
import os
import pty
import re
import select
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any

CUSTOM_WORDS = [
    "flakenosis",
    "perfhunt",
    "netneg",
    "prvet",
    "retroaudit",
    "repomaid",
    "grugship",
    "testrigor",
    "tokenburn",
    "prtriage",
    "personareview",
    "writingreview",
    "changeclass",
]


def rgb_word_re(word: str) -> re.Pattern[str]:
    # Matches at least 4 characters of `word` colored with 24-bit RGB escapes
    # (exact consecutive letter sequence so words cannot false-match each other).
    sample = word[: min(len(word), 6)]
    sgr = r"(?:\x1b\[[0-9;:]*m)*"
    parts = [rf"{sgr}\x1b\[[0-9;]*38;2;[0-9;]+m{re.escape(ch)}" for ch in sample]
    return re.compile("".join(parts))


WORD_RGB_RES = {w: rgb_word_re(w) for w in [*CUSTOM_WORDS, "workflowz"]}
FLAKE_RGB_RE = WORD_RGB_RES["flakenosis"]
SPELLCHECK_UNDERLINE_RE = re.compile(r"\x1b\[4:3m(?:\x1b\[[0-9;:]*m)*flakenosis")
NOTICE_SENTINEL = "The user invoked the `flakenosis` keyword"
PRVET_SENTINEL = "The user invoked the `prvet` keyword"


def make_isolated_env(home_dir: Path, agent_dir: Path) -> dict[str, str]:
    env = os.environ.copy()
    env["HOME"] = str(home_dir)
    env["PI_CODING_AGENT_DIR"] = str(agent_dir)
    env["TERM"] = "xterm-256color"
    env["COLORTERM"] = "truecolor"
    env["COLUMNS"] = "120"
    env["LINES"] = "30"
    return env


def drain_pty(master_fd: int, duration_sec: float) -> str:
    buf = bytearray()
    deadline = time.monotonic() + duration_sec
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        readable, _, _ = select.select([master_fd], [], [], min(0.05, remaining))
        if not readable:
            continue
        try:
            chunk = os.read(master_fd, 65536)
        except OSError:
            break
        if not chunk:
            break
        buf.extend(chunk)
    return buf.decode("utf-8", errors="replace")


def wait_for_pty_pattern(
    master_fd: int,
    predicate: Any,
    timeout_sec: float,
) -> tuple[bool, str]:
    buf = bytearray()
    deadline = time.monotonic() + timeout_sec
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return False, buf.decode("utf-8", errors="replace")
        readable, _, _ = select.select([master_fd], [], [], min(0.05, remaining))
        if not readable:
            continue
        try:
            chunk = os.read(master_fd, 65536)
        except OSError:
            return False, buf.decode("utf-8", errors="replace")
        if not chunk:
            return False, buf.decode("utf-8", errors="replace")
        buf.extend(chunk)
        decoded = buf.decode("utf-8", errors="replace")
        if predicate(decoded):
            return True, decoded


def test_interactive_tui_rainbow_shimmer(extension_src: Path) -> None:
    with tempfile.TemporaryDirectory(prefix="omp-magic-tui-") as tmp:
        root = Path(tmp)
        home_dir = root / "home"
        work_dir = root / "work"
        agent_dir = home_dir / ".omp" / "agent"
        work_dir.mkdir(parents=True)
        agent_dir.mkdir(parents=True)
        shutil.copytree(extension_src, agent_dir / "extensions" / "magic-words")
        (agent_dir / "config.yml").write_text("setupVersion: 3\n", encoding="utf-8")

        master_fd, slave_fd = pty.openpty()
        proc = subprocess.Popen(
            [
                "omp",
                "--no-skills",
                "--no-rules",
                "--no-context-files",
                "--no-lsp",
                "--no-session",
                "--offline",
            ],
            cwd=work_dir,
            stdin=slave_fd,
            stdout=slave_fd,
            stderr=slave_fd,
            env=make_isolated_env(home_dir, agent_dir),
            close_fds=True,
        )
        os.close(slave_fd)

        try:
            # Wait for the composer prompt glyph (`╰─ `) to render before typing.
            ready, startup = wait_for_pty_pattern(
                master_fd,
                lambda text: "╰─" in text or "›" in text or ">" in text,
                timeout_sec=10.0,
            )
            if not ready:
                raise AssertionError(
                    f"omp TUI composer did not appear within timeout; output len={len(startup)}"
                )
            # Allow deferred session_start extension initialization to finish.
            drain_pty(master_fd, 0.5)

            all_words = [*CUSTOM_WORDS, "workflowz"]
            os.write(master_fd, (" ".join(all_words) + " ").encode("utf-8"))
            shimmer_ok, prose_out = wait_for_pty_pattern(
                master_fd,
                lambda text: all(
                    len(set(WORD_RGB_RES[w].findall(text))) >= 3 for w in all_words
                ),
                timeout_sec=6.0,
            )
            if not shimmer_ok:
                counts = {w: len(set(WORD_RGB_RES[w].findall(prose_out))) for w in all_words}
                raise AssertionError(
                    f"Expected >=3 animated RGB shimmer frames for every magic word (got {counts})"
                )
            if SPELLCHECK_UNDERLINE_RE.search(prose_out):
                raise AssertionError("flakenosis received a spellcheck error underline")

            # Clear the line and verify inline code does NOT trigger rainbow shimmer.
            os.write(master_fd, b"\x15")
            drain_pty(master_fd, 0.25)
            os.write(master_fd, b"`flakenosis` ")
            code_out = drain_pty(master_fd, 0.6)
            code_rgb = FLAKE_RGB_RE.findall(code_out)
            if code_rgb:
                raise AssertionError(
                    f"Expected no rainbow shimmer inside inline code, got {len(code_rgb)} matches"
                )

            # Clear the line and run /magicwords; verify it prints the table
            # locally without calling a model.
            os.write(master_fd, b"\x15")
            drain_pty(master_fd, 0.25)
            os.write(master_fd, b"/magicwords\r")
            ansi_strip = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
            table_ok, table_out = wait_for_pty_pattern(
                master_fd,
                lambda text: all(w in ansi_strip.sub("", text) for w in CUSTOM_WORDS)
                and "What it does" in ansi_strip.sub("", text),
                timeout_sec=5.0,
            )
            if not table_ok:
                plain = ansi_strip.sub("", table_out)
                missing = [w for w in CUSTOM_WORDS if w not in plain]
                raise AssertionError(
                    f"/magicwords table did not render all custom words (missing={missing})"
                )
        finally:
            try:
                os.write(master_fd, b"\x03")
                time.sleep(0.1)
                os.write(master_fd, b"\x03")
            except OSError:
                pass
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=3)
            os.close(master_fd)


class FakeOpenAIServer:
    def __init__(self) -> None:
        self.requests: list[dict[str, Any]] = []
        captured = self.requests

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: Any) -> None:
                del format, args

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                body = json.loads(self.rfile.read(length).decode("utf-8"))
                captured.append(body)
                if body.get("stream"):
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.end_headers()
                    chunk1 = {
                        "id": "chatcmpl-magic-test",
                        "object": "chat.completion.chunk",
                        "created": 1700000000,
                        "model": "test-model",
                        "choices": [
                            {
                                "index": 0,
                                "delta": {"role": "assistant", "content": "ok"},
                                "finish_reason": None,
                            }
                        ],
                    }
                    chunk2 = {
                        "id": "chatcmpl-magic-test",
                        "object": "chat.completion.chunk",
                        "created": 1700000000,
                        "model": "test-model",
                        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 1, "total_tokens": 11},
                    }
                    self.wfile.write(f"data: {json.dumps(chunk1)}\n\n".encode("utf-8"))
                    self.wfile.write(f"data: {json.dumps(chunk2)}\n\n".encode("utf-8"))
                    self.wfile.write(b"data: [DONE]\n\n")
                    self.wfile.flush()
                    return

                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                resp = {
                    "id": "chatcmpl-magic-test",
                    "object": "chat.completion",
                    "created": 1700000000,
                    "model": "test-model",
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": "ok"},
                            "finish_reason": "stop",
                        }
                    ],
                }
                self.wfile.write(json.dumps(resp).encode("utf-8"))

        self._server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def __enter__(self) -> FakeOpenAIServer:
        self._thread.start()
        return self

    def __exit__(self, *exc: Any) -> None:
        self._server.shutdown()
        self._server.server_close()


class AcpClient:
    def __init__(self, env: dict[str, str], cwd: Path) -> None:
        self._proc = subprocess.Popen(
            ["omp", "acp"],
            cwd=cwd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            text=True,
        )
        self._next_id = 1

    def request(self, method: str, params: dict[str, Any], timeout_sec: float = 15.0) -> dict[str, Any]:
        req_id = self._next_id
        self._next_id += 1
        assert self._proc.stdin is not None
        assert self._proc.stdout is not None
        self._proc.stdin.write(
            json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n"
        )
        self._proc.stdin.flush()

        deadline = time.monotonic() + timeout_sec
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"ACP request {method} (id={req_id}) timed out")
            readable, _, _ = select.select([self._proc.stdout], [], [], remaining)
            if not readable:
                continue
            line = self._proc.stdout.readline()
            if not line:
                err = self._proc.stderr.read() if self._proc.stderr else ""
                raise RuntimeError(f"ACP EOF waiting for {method} (id={req_id}); stderr:\n{err}")
            msg = json.loads(line)
            if msg.get("id") == req_id:
                if "error" in msg:
                    raise RuntimeError(f"ACP {method} failed: {msg['error']}")
                return msg["result"]

    def close(self) -> None:
        if self._proc.stdin:
            try:
                self._proc.stdin.close()
            except OSError:
                pass
        try:
            self._proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self._proc.kill()
            self._proc.wait(timeout=3)


def count_notice_messages(request_body: dict[str, Any]) -> int:
    count = 0
    for message in request_body.get("messages", []):
        content = message.get("content", "")
        text = content if isinstance(content, str) else json.dumps(content)
        if NOTICE_SENTINEL in text:
            count += 1
    return count


def request_contains(request_body: dict[str, Any], needle: str) -> bool:
    for message in request_body.get("messages", []):
        content = message.get("content", "")
        text = content if isinstance(content, str) else json.dumps(content)
        if needle in text:
            return True
    return False


def test_acp_new_and_resumed_sessions(extension_src: Path) -> None:
    with FakeOpenAIServer() as server, tempfile.TemporaryDirectory(prefix="omp-magic-acp-") as tmp:
        root = Path(tmp)
        home_dir = root / "home"
        work_dir = root / "work"
        agent_dir = home_dir / ".omp" / "agent"
        work_dir.mkdir(parents=True)
        agent_dir.mkdir(parents=True)
        shutil.copytree(extension_src, agent_dir / "extensions" / "magic-words")

        (agent_dir / "config.yml").write_text(
            "\n".join(
                [
                    "setupVersion: 3",
                    "modelRoles:",
                    "  default: fake-local/test-model",
                    "  smol: fake-local/test-model",
                    "  slow: fake-local/test-model",
                    "advisor:",
                    "  enabled: false",
                    "",
                ]
            ),
            encoding="utf-8",
        )
        (agent_dir / "models.json").write_text(
            json.dumps(
                {
                    "providers": {
                        "fake-local": {
                            "baseUrl": f"http://127.0.0.1:{server.port}/v1",
                            "apiKey": "test-key",
                            "api": "openai-completions",
                            "models": [
                                {
                                    "id": "test-model",
                                    "name": "Test Model",
                                    "reasoning": False,
                                    "input": ["text"],
                                    "contextWindow": 32000,
                                    "maxTokens": 1024,
                                }
                            ],
                        }
                    }
                }
            ),
            encoding="utf-8",
        )
        env = make_isolated_env(home_dir, agent_dir)

        client1 = AcpClient(env, work_dir)
        try:
            client1.request("initialize", {"protocolVersion": 1, "clientCapabilities": {}})
            new_result = client1.request(
                "session/new", {"cwd": str(work_dir), "mcpServers": []}
            )
            session_id = new_result["sessionId"]

            url1 = "https://github.com/org/repo/actions/runs/1/job/2?pr=3"
            client1.request(
                "session/prompt",
                {
                    "sessionId": session_id,
                    "prompt": [{"type": "text", "text": f"flakenosis {url1}"}],
                },
            )
            req1 = next((r for r in server.requests if request_contains(r, url1)), None)
            assert req1 is not None, "Expected LLM request for first ACP prompt"
            assert count_notice_messages(req1) == 1, (
                f"Expected 1 flakenosis notice on first ACP prompt, got {count_notice_messages(req1)}"
            )
            assert request_contains(req1, "fix the flakiness")
            assert request_contains(req1, "suggest a fix")

            inline_prompt = "mentioning `flakenosis` in inline code only"
            client1.request(
                "session/prompt",
                {
                    "sessionId": session_id,
                    "prompt": [{"type": "text", "text": inline_prompt}],
                },
            )
            req2 = next((r for r in server.requests if request_contains(r, inline_prompt)), None)
            assert req2 is not None, "Expected LLM request for inline-code ACP prompt"
            # Still only the 1 notice from turn 1; turn 2 must not append another.
            assert count_notice_messages(req2) == 1, (
                f"Expected inline-code prompt not to add a notice, got {count_notice_messages(req2)}"
            )
        finally:
            client1.close()

        # Verify persisted JSONL contains hidden custom_message with display: false.
        jsonl_paths = glob.glob(str(agent_dir / "sessions" / "**" / "*.jsonl"), recursive=True)
        assert len(jsonl_paths) == 1, f"Expected 1 session JSONL file, found {jsonl_paths}"
        entries = [json.loads(line) for line in Path(jsonl_paths[0]).read_text().splitlines() if line]
        notices = [
            e
            for e in entries
            if e.get("type") == "custom_message" and e.get("customType") == "flakenosis-notice"
        ]
        assert len(notices) == 1, f"Expected 1 flakenosis-notice in JSONL, got {len(notices)}"
        assert notices[0].get("display") is False, "Expected flakenosis-notice display=false"

        # Resume the same session in a fresh `omp acp` process (Switchboard resume path).
        client2 = AcpClient(env, work_dir)
        try:
            client2.request("initialize", {"protocolVersion": 1, "clientCapabilities": {}})
            client2.request(
                "session/load",
                {"sessionId": session_id, "cwd": str(work_dir), "mcpServers": []},
            )
            url2 = "https://github.com/org/repo/actions/runs/9/job/10?pr=11"
            client2.request(
                "session/prompt",
                {
                    "sessionId": session_id,
                    "prompt": [{"type": "text", "text": f"flakenosis prvet {url2}"}],
                },
            )
            req3 = next((r for r in server.requests if request_contains(r, url2)), None)
            assert req3 is not None, "Expected LLM request on resumed ACP session"
            assert count_notice_messages(req3) == 2, (
                f"Expected resumed ACP prompt to append a 2nd flakenosis notice, got {count_notice_messages(req3)}"
            )
            assert request_contains(req3, PRVET_SENTINEL), (
                "Expected resumed ACP prompt with `prvet` to also inject prvet-notice"
            )
        finally:
            client2.close()


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: omp-magic-words.py EXTENSION_DIR", file=sys.stderr)
        return 2
    extension_src = Path(sys.argv[1]).resolve()
    if not (extension_src / "index.ts").is_file():
        print(f"error: missing index.ts under {extension_src}", file=sys.stderr)
        return 1

    test_interactive_tui_rainbow_shimmer(extension_src)
    test_acp_new_and_resumed_sessions(extension_src)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
