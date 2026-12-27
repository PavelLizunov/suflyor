import io
import json
import socket
import unittest
from unittest.mock import patch

import smoke


class ScriptedSocket:
    def __init__(self, fault=None):
        self.fault = fault
        self.pending = []
        self.now = 0
        self.initial = {
            smoke.PICKER: 0,
            "stt-provider-index": 0,
            "stt-gigaam-active-index": -1,
            "stt-gigaam-installing": False,
        }
        self.models = []
        self.opened = False

    def sendall(self, data):
        request = json.loads(data)
        if request["t"] == "hello":
            self.pending += [
                dict(t="open", win="bar", type="OverlayBarWindow", visible=True),
                {"t": "global", "global": "Suflyor", "name": "locale", "value": "en"},
            ]
            return
        name = request["name"]
        if name == "open-settings-clicked":
            if not self.opened:
                props = self.initial.copy()
                if self.fault == "missing":
                    del props["stt-gigaam-active-index"]
                self.pending.append(
                    dict(t="open", win="settings", type="SettingsWindow", visible=True, props=props)
                )
                self.opened = True
            else:
                if self.fault != "no restore":
                    self.prop(smoke.PICKER, self.initial[smoke.PICKER])
                self.pending.append(dict(t="show", win="settings"))
        elif name == "stt-gigaam-model-changed":
            model, = request["args"]
            self.models.append(model)
            self.prop(smoke.PICKER, model)
            if self.fault == "provider flip":
                self.prop("stt-provider-index", 1)
                self.prop("stt-provider-index", 0)
            if self.fault == "active change":
                self.prop("stt-gigaam-active-index", model)
            if self.fault == "callback error":
                self.pending.append(dict(t="ret", id=request["id"], error="rejected"))
                return
            if self.fault == "bad type":
                self.prop("stt-gigaam-installing", 0)
            if self.fault == "replacement":
                props = {smoke.PICKER: model}
                self.pending.append(
                    dict(t="open", win="settings", type="SettingsWindow", visible=True, props=props)
                )
        elif name == "close-clicked":
            self.pending.append(dict(t="hide", win="settings"))
        else:
            raise AssertionError(f"unexpected callback {name}")
        self.pending.append(dict(t="ret", id=request["id"], value=None))

    def prop(self, name, value):
        self.pending.append(dict(t="prop", win="settings", name=name, value=value))

    def recv(self, _size):
        if self.fault == "eof after settings" and self.models:
            self.now += 1
            return b""
        if not self.pending:
            self.now += 1
            raise socket.timeout
        data = "".join(json.dumps(message) + "\n" for message in self.pending)
        self.pending.clear()
        return data.encode()


class GigaamSmokeTest(unittest.TestCase):
    def run_smoke(self, stream):
        with patch.object(smoke.time, "monotonic", lambda: stream.now), patch("builtins.print"):
            smoke.run(stream, io.StringIO())

    def test_sparse_updates_and_reopen(self):
        for initial in (0, 1, 2):
            with self.subTest(initial=initial):
                stream = ScriptedSocket()
                stream.initial[smoke.PICKER] = initial
                self.run_smoke(stream)
                self.assertEqual(set(stream.models), {0, 1, 2})
                self.assertNotEqual(stream.models[-1], initial)

    def test_rejects_bad_stt_state(self):
        for fault, message in (
            ("missing", "missing stt-gigaam-active-index"),
            ("provider flip", "changed stt-provider-index"),
            ("active change", "changed stt-gigaam-active-index"),
            ("callback error", "callback stt-gigaam-model-changed failed"),
            ("bad type", "invalid stt-gigaam-installing"),
            ("replacement", "missing stt-provider-index"),
            ("no restore", "did not restore the saved GigaAM model"),
            ("eof after settings", "suflyord closed the smoke socket"),
        ):
            with self.subTest(fault=fault), self.assertRaisesRegex(SystemExit, message):
                self.run_smoke(ScriptedSocket(fault))
