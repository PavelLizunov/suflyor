"""Exercise all managed v4 choices on a disposable Windows runner."""

import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))
import slint_mcp as mcp


def verify(models):
    if os.name != "nt" or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        raise RuntimeError("Windows UI smoke requires a disposable hosted runner")
    profile = Path(os.environ["APPDATA"]) / "suflyor"
    config = profile / "config.json"
    if config.exists() or (profile / "models-dir").exists():
        raise RuntimeError("Refusing to overwrite existing application state")
    profile.mkdir(exist_ok=True)
    config.write_text(json.dumps({"ui_language": "en", "stt_provider": "cloud"}))
    (profile / "models-dir").write_text(str(models), encoding="utf-8")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    env = dict(os.environ, SLINT_EMIT_DEBUG_INFO="1", SLINT_MCP_PORT=str(port),
               SLINT_BACKEND="winit-software")
    host = subprocess.Popen(["slint-experiment/target/debug/overlay-host.exe"], env=env,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def wait(probe, state):
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            if host.poll() is not None:
                raise RuntimeError(f"QA host exited with {host.returncode}")
            try:
                match = probe()
                if match:
                    return match
            except (OSError, RuntimeError, SystemExit):
                pass
            time.sleep(0.2)
        raise RuntimeError(f"Timed out waiting for {state}")

    def control(window, label, key="label"):
        return wait(lambda: next((e for e in mcp.tree(window)
                                  if e["width"] > 0 and e["height"] > 0 and e["opacity"]
                                  and str(e[key]).startswith(label)), None), label)

    def open_stt(window):
        # Windows starts on the basic pane, where the STT navigation item
        # doesn't exist yet. A reused window can already be in advanced mode.
        def navigation(labels):
            return next((e for e in mcp.tree(window)
                         if e["role"] == "Button" and e["label"] in labels
                         and e["width"] > 0 and e["height"] > 0 and e["opacity"]), None)

        entry = wait(lambda: navigation({"Advanced settings", "STT"}), "Settings navigation")
        if entry["label"] == "Advanced settings":
            mcp.click(entry)
            print("Opened advanced Windows settings", flush=True)
            entry = wait(lambda: navigation({"STT"}), "advanced STT tab")
        mcp.click(entry)

    def connect():
        mcp.connect(f"http://127.0.0.1:{port}/mcp")
        return True

    try:
        wait(connect, "embedded Slint MCP")
        bar = wait(lambda: next((w for w in mcp.windows() if w["visible"]
                                 and any(e["label"] == "Settings" for e in mcp.tree(w))),
                                None), "bar")
        mcp.click(control(bar, "Settings"))
        win = wait(lambda: mcp.find_window("settings"), "settings")
        open_stt(win)
        mcp.click(control(win, "Cloud (Groq Whisper)", "value"))
        mcp.click(control(win, "Local GigaAM"))
        previous = None
        for model, folder in (("v4 RNN-T Q8", "gigaam-v4-rnnt-q8"),
                              ("v4 INT8", "gigaam-v4-int8"), ("v4 INT4", "gigaam-v4-int4")):
            if previous:
                mcp.click(control(win, f"GigaAM {previous[0]} (", "value"))
                mcp.click(control(win, f"GigaAM {model} ("))
            else:
                control(win, f"GigaAM {model} (", "value")
            use = control(win, "Use this model")
            saved = json.loads(config.read_text(encoding="utf-8"))
            if not previous:
                assert saved["stt_provider"] == "cloud"
            else:
                assert saved["stt_gigaam_dir"].endswith(previous[1])
            mcp.click(use)
            control(win, f"Selected: GigaAM {model}")
            saved = json.loads(config.read_text(encoding="utf-8"))
            assert saved["stt_provider"] == "gigaam"
            assert saved["stt_gigaam_dir"].endswith(folder)
            print(f"Windows Settings activated GigaAM {model}")
            if model == "v4 RNN-T Q8":
                mcp.click(control(win, "Test STT connection"))
                control(win, "The model loaded; recognition is ready")
                print("Windows Settings confirmed RNN-T speech readiness")
            previous = (model, folder)
    finally:
        host.terminate()
        try:
            host.wait(timeout=10)
        except subprocess.TimeoutExpired:
            host.kill()
            host.wait()
