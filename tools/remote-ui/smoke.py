#!/usr/bin/env python3
"""Smoke test of suflyord without a shell: connect like the plugin, check the bar
arrives, open Settings, and save every message to a log.

Usage: smoke.py <socket> <log.jsonl> [--questions]
Use --questions only with an isolated profile, as it writes detector preferences.
"""
import json
import socket
import sys
import time

PICKER = "stt-gigaam-model-index"
STT_FIELDS = {
    PICKER: (0, 1, 2),
    "stt-provider-index": (-1, 0, 1, 2),
    "stt-gigaam-active-index": (-1, 0, 1, 2),
    "stt-gigaam-installing": (False,),
}


def check_stt(props, baseline=None):
    for field, allowed in STT_FIELDS.items():
        if field not in props:
            raise SystemExit(f"Settings is missing {field}")
        value = props[field]
        if type(value) is not type(allowed[0]) or value not in allowed:
            raise SystemExit(f"Settings has invalid {field}: {value!r}")
        if baseline is not None and field != PICKER and value != baseline[field]:
            raise SystemExit(f"Browsing GigaAM changed {field}: {baseline[field]!r} -> {value!r}")


def connect(path, deadline):
    while time.time() < deadline:
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.connect(path)
            return s
        except OSError:
            time.sleep(0.5)
    raise SystemExit(f"suflyord did not open {path}")


def main(path, log_path, mode=None):
    with connect(path, time.time() + 120) as s, open(log_path, "w", encoding="utf-8") as log:
        s.settimeout(1.0)
        run(s, log, questions=mode == "--questions")


def run(s, log, questions=False):
    buf = b""
    windows = {}
    globals_ = {}
    baseline = None
    request_id = 0
    reply = None

    def pump(seconds, until=None):
        nonlocal buf, reply
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            try:
                chunk = s.recv(65536)
            except socket.timeout:
                continue
            if not chunk:
                raise SystemExit("suflyord closed the smoke socket")
            buf += chunk
            while b"\n" in buf:
                line, buf = buf.split(b"\n", 1)
                log.write(line.decode() + "\n")
                m = json.loads(line)
                if m["t"] == "open":
                    props = dict(m.get("props", {}))
                    if m["type"] == "SettingsWindow":
                        # Each open replaces the full snapshot. Prop messages only patch it.
                        check_stt(props, baseline)
                    windows[m["win"]] = {
                        "type": m["type"], "visible": m.get("visible"), "props": props
                    }
                elif m["t"] == "prop" and m["win"] in windows:
                    window = windows[m["win"]]
                    window["props"][m["name"]] = m["value"]
                    if window["type"] == "SettingsWindow" and m["name"] in STT_FIELDS:
                        check_stt(window["props"], baseline)
                elif m["t"] == "ret" and type(m.get("id")) is int and m["id"] == request_id:
                    reply = m
                elif m["t"] in ("show", "hide") and m["win"] in windows:
                    windows[m["win"]]["visible"] = m["t"] == "show"
                elif m["t"] == "global":
                    globals_[m["global"] + "." + m["name"]] = m["value"]
                elif m["t"] == "close":
                    windows.pop(m["win"], None)
            if until and until():
                return True
        return False

    def send(m):
        s.sendall((json.dumps(m) + "\n").encode())

    send({"t": "hello", "shell": "smoke", "locale": "en"})
    bar = lambda: next((k for k, w in windows.items() if w["type"] == "OverlayBarWindow"), None)
    if not pump(60, bar):
        raise SystemExit("no OverlayBarWindow after 60 s")
    pump(5)
    b = windows[bar()]
    print("bar:", bar(), "visible", b["visible"], "status", repr(b["props"].get("status-text")))

    def call(win, name, *args):
        nonlocal request_id, reply
        request_id += 1
        reply = None
        send({"t": "call", "win": win, "name": name, "args": args, "id": request_id})
        # The host sends synchronous property updates before returning from the callback.
        if not pump(30, lambda: reply is not None):
            raise SystemExit(f"no callback reply for {name}")
        if "error" in reply or "value" not in reply:
            raise SystemExit(f"callback {name} failed: {reply.get('error', 'missing return value')}")

    def settings():
        return next((k for k, w in windows.items()
                     if w["type"] == "SettingsWindow" and w["visible"]), None)

    def open_settings():
        call(bar(), "open-settings-clicked")
        if not settings() and not pump(30, settings):
            raise SystemExit("Settings did not open after open-settings-clicked")
        return windows[settings()]["props"]

    st = open_settings()
    check_stt(st)
    baseline = {field: st[field] for field in STT_FIELDS}
    print("settings:", settings(), "tab", st.get("active-tab"), "props", len(st))

    # Every call must move the picker. Leave it away from the baseline so
    # reopening can prove Settings restored the model from configuration.
    if baseline[PICKER] == 0:
        models = (1, 2, 0, 1)
    elif baseline[PICKER] == 1:
        models = (2, 1, 0)
    else:
        models = (1, 2, 0)
    for model in models:
        win = settings()
        call(win, "stt-gigaam-model-changed", model)
        if settings() != win or windows[win]["props"][PICKER] != model:
            raise SystemExit(f"GigaAM model picker did not select {model}")

    call(settings(), "close-clicked")
    if settings() and not pump(30, lambda: settings() is None):
        raise SystemExit("Settings did not close after close-clicked")
    st = open_settings()
    check_stt(st, baseline)
    if st[PICKER] != baseline[PICKER]:
        raise SystemExit("Reopening Settings did not restore the saved GigaAM model")
    print("GigaAM picker: INT8, INT4, v3, STT route unchanged after reopening")
    if questions:
        fields = ("semantic-delivery", "semantic-detector", "semantic-tier", "semantic-accelerator")
        if st.get("semantic-settings-available") is not True or st.get("semantic-job-state") != 0:
            raise SystemExit("Question detector settings missing or busy")
        original = [st.get(k) for k in fields]
        if any(type(v) is not int or v not in (0, 1) for v in original):
            raise SystemExit("Invalid question detector preferences")

        def option(index, value):
            call(settings(), "semantic-option-selected", index, value)
            props = windows[settings()]["props"]
            if (props.get(fields[index]) != value or props.get("semantic-save-failed") is not False
                    or props.get("semantic-job-state") != 0):
                raise SystemExit(f"Cannot select {fields[index]} without starting a download")

        def queue():
            return next((k for k, w in windows.items()
                         if w["type"] == "QuestionsQueueWindow" and w["visible"]), None)

        try:
            for index in range(len(fields)):
                option(index, 1)
            if not pump(5, lambda: windows[bar()]["props"].get("questions-queue-visible") is True):
                raise SystemExit("Question queue button did not appear")
            call(bar(), "questions-queue-clicked")
            if not queue() and not pump(5, queue):
                raise SystemExit("Question queue did not open")
            win = queue()
            props = windows[win]["props"]
            for name in ("ready-items", "review-items", "transcript-rows"):
                if props.get(name) != []:
                    raise SystemExit(f"Expected an empty {name} before starting a session")
            for tab in (1, 2, 0):
                send({"t": "set", "win": win, "name": "active-tab", "value": tab})
                call(win, "tab-changed")
                # set does not echo. Ask for a fresh snapshot to verify the host state.
                send({"t": "hello", "shell": "smoke", "locale": "en"})
                if not pump(5, lambda: queue() == win and windows[win]["props"].get("active-tab") == tab):
                    raise SystemExit(f"Queue tab {tab} was not selected")
            call(win, "close-requested")
            if queue() and not pump(5, lambda: not queue()):
                raise SystemExit("Question queue did not close")
        finally:
            for index, value in reversed(list(enumerate(original))):
                option(index, value)
        print("T-Decision settings, question queue and transcript tabs passed")
    print("windows:", sorted({w["type"] for w in windows.values()}))
    if globals_.get("Suflyor.locale") not in ("ru", "en"):
        raise SystemExit(f"no interface language from suflyord: {globals_.get('Suflyor.locale')!r}")
    print("locale:", globals_["Suflyor.locale"])


if __name__ == "__main__":
    main(*sys.argv[1:])
