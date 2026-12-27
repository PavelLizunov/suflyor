"""Exercise Hermes handlers without an installed agent, live bridge or network."""

import io
import json
import sys
import unittest
import urllib.error
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import suflyor  # noqa: E402


@mock.patch.dict("os.environ", {"SUFLYOR_BRIDGE_TOKEN": "fixture", "SUFLYOR_BRIDGE_URL": "http://bridge.invalid"})
@mock.patch("urllib.request.build_opener")
class RequestTests(unittest.TestCase):
    def test_invalid_address_does_not_start_request(self, opener):
        for url in ("bridge", "http://", "https://bridge.invalid:bad", "file:///tmp", "http://["):
            with self.subTest(url=url), mock.patch.dict("os.environ", {"SUFLYOR_BRIDGE_URL": url}):
                self.assertIn("SUFLYOR_BRIDGE_URL", suflyor._cmd_suflyor(""))
        opener.return_value.open.assert_not_called()

    def test_status_requires_suflyor_health(self, opener):
        health = {"app": "suflyor", "ok": True, "version": "0.42.0"}
        for data in ([], {}, {**health, "app": "other"}, {**health, "ok": 1},
                     {**health, "version": " "}, {**health, "version": None}):
            with self.subTest(data=data):
                opener.return_value.open.return_value = io.BytesIO(json.dumps(data).encode())
                self.assertIn("НЕДОСТУПЕН", suflyor._h_status({}))
        opener.return_value.open.return_value = io.BytesIO(json.dumps(health).encode())
        self.assertIn("подключён (версия 0.42.0)", suflyor._cmd_suflyor(""))

    def test_only_summary_specific_404_means_no_summary(self, opener):
        args = {"session_id": "fixture"}
        for handler, code, body, expected in (
            (suflyor._h_summary, 404, b'{"error":"no summary"}', "нет саммери"),
            (suflyor._h_summary, 404, b'{"error":"not found"}', "HTTP 404"),
            (suflyor._h_summary, 404, b"no data", "HTTP 404"),
            (suflyor._h_transcript, 404, b'{"error":"no summary"}', "HTTP 404"),
            (suflyor._h_summary, 500, b'{"error":"no summary"}', "HTTP 500"),
            (suflyor._h_summary, 401, b"", "401"),
        ):
            with self.subTest(handler=handler, code=code, body=body):
                opener.return_value.open.side_effect = urllib.error.HTTPError(
                    "http://bridge.invalid", code, "", {}, io.BytesIO(body)
                )
                self.assertIn(expected, handler(args))


@mock.patch.object(suflyor, "_request")
class HandlerTests(unittest.TestCase):
    def test_transcript_limit(self, request):
        args = {"session_id": "fixture"}
        request.return_value = {"transcript": []}
        for value in ("many", None, -1, 0, True, 1.5, [], {}):
            with self.subTest(value=value):
                self.assertIn("max_chars", suflyor._h_transcript({**args, "max_chars": value}))
        request.assert_not_called()
        suflyor._h_transcript(args)
        request.assert_called_once_with("GET", "/sessions/fixture", params=None)
        for value, limit in (("12", 12), (1, 1), (500001, 500000)):
            suflyor._h_transcript({**args, "max_chars": value})
            request.assert_called_with("GET", "/sessions/fixture", params={"max_chars": limit})

    def test_no_complete_line_is_distinct_from_no_lines(self, request):
        args = {"session_id": "fixture", "max_chars": 1}
        request.return_value = {"transcript": [], "truncated": True}
        self.assertIn("max_chars", suflyor._h_transcript(args))
        request.return_value = {"transcript": [], "truncated": False}
        self.assertIn("транскрипт пуст", suflyor._h_transcript(args))

    def test_invalid_activation_never_writes_profile(self, request):
        profile = {"name": "fixture", "context": "test"}
        request.return_value = {"created": True}
        for value in ("false", "yes", None, 0, 1, []):
            with self.subTest(value=value):
                self.assertIn("set_active", suflyor._h_set_profile({**profile, "set_active": value}))
        request.assert_not_called()
        for options, active in (({}, True), ({"set_active": False}, False), ({"set_active": True}, True)):
            suflyor._h_set_profile({**profile, **options})
            request.assert_called_with("POST", "/profiles", body={**profile, "set_active": active})
