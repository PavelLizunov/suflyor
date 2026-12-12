"""Exercise the debug client only, with synthetic replies on the fixed QA loopback."""

from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import threading
import time

PREFIX = "/api/v1/suflyor/"
MODEL = "Qwen4-35B-A3B-Q8_0-BF16"
BUNDLE = "synthetic_loopback_bundle_qa"
SCOPES = ("deepseek", "hy")
BASE = "p100_v1_" + secrets.token_urlsafe(32)
KEYS = {alias: "suflyor_v1_" + secrets.token_urlsafe(32) for alias in SCOPES}
EXPECTED = ["catalogue", "p100-connect", "p100", "deepseek-connect", "deepseek", "hy-connect", "hy"]


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        try:
            size = int(self.headers["Content-Length"])
            assert 0 < size < 4096
            stage, reply = self.exchange(json.loads(self.rfile.read(size)))
            assert stage == EXPECTED[len(self.server.seen)]
        except (AssertionError, KeyError, IndexError, ValueError, TypeError):
            self.server.failed = True
            self.send_error(400)
            return
        self.server.seen.append(stage)
        response = json.dumps(reply).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)

    def exchange(self, body):
        auth = self.headers["Authorization"]
        identity = self.headers.get("x-vpnctl-identity")
        if self.path == PREFIX + "p100/v1/chat/completions":
            assert auth == "Bearer " + BASE and identity is None
            assert body["model"] == MODEL
            assert body["chat_template_kwargs"]["enable_thinking"] is False
            assert body["reasoning_budget_tokens"] == 0
            return "p100", {"model": MODEL, "choices": [{"message": {"role": "assistant", "content": "OK"}}]}
        if self.path == PREFIX + "subscription/answers":
            assert identity is None
            assert body == {"version": 1, "prompt": "Name a primary color in one word.", "thinking": "disabled"}
            for alias, key in KEYS.items():
                if auth == "Bearer " + key:
                    return alias, {"version": 1, "text": "Blue"}
            raise AssertionError
        assert identity == "subscription" and auth == "Bearer " + BUNDLE
        if self.path == PREFIX + "subscription/capabilities":
            assert body == {}
            models = [{"id": alias, "name": alias.upper()} for alias in ("p100", *SCOPES)]
            return "catalogue", {"version": 1, "answers": models, "stt": [], "tts": []}
        if self.path == PREFIX + "p100/connect":
            assert body == {}
            return "p100-connect", {"model": MODEL, "access_token": BASE}
        assert self.path == PREFIX + "subscription/connect"
        alias = body["id"]
        assert body == {"version": 1, "operation": "answers", "id": alias}
        return alias + "-connect", dict(body, access_token=KEYS[alias], expires_at=int(time.time()) + 90)


def main(exe):
    if not __debug__:
        raise SystemExit("Run with Python assertions enabled")
    with tempfile.TemporaryDirectory() as tmp, HTTPServer(("127.0.0.1", 19404), Fixture) as server:
        server.seen, server.failed = [], False
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            env = {"HOME": tmp, "XDG_CONFIG_HOME": tmp, "NO_PROXY": "*", "PATH": os.defpath}
            proc = subprocess.run([str(Path(exe).resolve()), "staged_bundle_answers_through_p100_and_both_scoped_aliases",
                                   "--ignored", "--test-threads=1"], cwd=tmp, capture_output=True, env=env, timeout=45)
        finally:
            server.shutdown()
            thread.join()
        if server.failed or server.seen != EXPECTED or proc.returncode or b"1 passed; 0 failed" not in proc.stdout:
            raise RuntimeError(f"Subscription client test failed after {len(server.seen)} verified calls")
        print("Subscription client: 7 synthetic loopback calls, P100 and both scoped aliases requested thinking off")


if __name__ == "__main__":
    main(sys.argv[1])
