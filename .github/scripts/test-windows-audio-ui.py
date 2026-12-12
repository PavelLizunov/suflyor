"""Run the interactive Slint audio fixture inside a disposable Windows runner."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))
import slint_mcp as mcp


def main():
    if os.name != "nt" or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        raise SystemExit("Requires a disposable Windows runner")
    env = dict(os.environ, SLINT_EMIT_DEBUG_INFO="1", SLINT_BACKEND="winit-software")
    build = subprocess.run(
        ["cargo", "test", "--locked", "--manifest-path", "slint-experiment/Cargo.toml",
         "--features", "ui-mcp", "--bin", "overlay-host", "--no-run", "--message-format=json"],
        env=env, check=True, stdout=subprocess.PIPE, text=True, encoding="utf-8", timeout=1200,
    )
    test, = [entry["executable"] for entry in map(json.loads, build.stdout.splitlines())
             if entry.get("executable") and entry["target"]["name"] == "overlay-host"]
    # Use the same PowerShell edition and module path as the Actions runner.
    subprocess.run(["pwsh.exe", "-NoProfile", "-File", "scripts/stage-directml.ps1",
                    "-CrateDir", "slint-experiment", "-Required"], check=True)
    for lang in ("en", "ru"):
        exercise(test, env, lang, fail_save=False)
        exercise(test, env, lang, fail_save=True)


def exercise(test, env, lang, fail_save):
    env = dict(env, AUDIO_FIXTURE_LANGUAGE=lang)
    if fail_save:
        env["AUDIO_FIXTURE_SAVE_ERROR"] = "1"
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    env["SLINT_MCP_PORT"] = str(port)
    proc = subprocess.Popen([test, "live_audio_fixture", "--ignored", "--test-threads=1"],
                            env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

    def wait(probe, label):
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                raise RuntimeError(f"Audio fixture exited before {label}")
            try:
                if value := probe():
                    return value
            except (OSError, RuntimeError, SystemExit):
                pass
            time.sleep(0.1)
        raise RuntimeError(f"Timed out waiting for {label}")

    def connect():
        mcp.connect(f"http://127.0.0.1:{port}/mcp")
        return mcp.find_window("settings")

    def control(label, field="label"):
        return wait(lambda: next((e for e in mcp.tree(win)
                                  if e[field] == label and e["opacity"]
                                  and e["width"] > 0 and e["height"] > 0), None), label)

    try:
        win = wait(connect, "audio settings")
        mcp.click(control("Disconnected microphone", "value"))
        mcp.click(control("USB microphone"))
        if fail_save:
            message = ("Не удалось сохранить устройство. Предыдущий выбор не изменён." if lang == "ru"
                       else "Could not save the device. The previous choice is unchanged.")
            selected = "Disconnected microphone"
        else:
            message = "Сохранено для следующего запуска захвата." if lang == "ru" else "Saved for the next capture."
            selected = "USB microphone"
        control(message)
        control(selected, "value")
        mcp.click(control("Обновить устройства" if lang == "ru" else "Refresh devices"))
        wait(lambda: all(e["label"] != message for e in mcp.tree(win)), "refresh callback")
        control(selected, "value")
        control("Disconnected headphones", "value")
        mcp.click(control("Закрыть" if lang == "ru" else "Close"))
        output, _ = proc.communicate(timeout=30)
        if proc.returncode or b"1 passed; 0 failed" not in output:
            raise RuntimeError("Interactive audio test did not finish successfully")
        print(f"Audio settings {lang} (save error={fail_save}) passed", flush=True)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=10)


if __name__ == "__main__":
    main()
