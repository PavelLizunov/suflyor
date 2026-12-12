#!/usr/bin/env python3
"""Open and verify four overlay windows with Slint MCP on macOS.

Use a fresh, isolated QA profile with no private data. Build with
SLINT_EMIT_DEBUG_INFO=1 and --features ui-mcp, then launch the QA host with
SLINT_MCP_PORT=9124. Run this script with an optional positional port.
It takes five screenshots in a private temporary directory and never submits
the question. Missing controls, missing windows and empty captures fail the run.
"""

import argparse
from pathlib import Path
import tempfile
import time

import slint_mcp as mcp

# The first pair identifies a chip on the bar. The second identifies the window.
SURFACES = (
    ("settings", ("Settings", "Настройки"), ("Interface", "Интерфейс")),
    ("archive", ("Session archive", "Архив сессий"), ("Session archive", "Архив сессий")),
    ("help", ("Help", "Справка"), ("How it works", "Как это работает")),
    ("ask", ("Write a question", "Написать вопрос"), ("Send", "Отправить")),
)


def wait_for(probe, label):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        try:
            value = probe()
            if value:
                return value
        except (RuntimeError, OSError):
            # A window handle can disappear between listing windows and reading its tree.
            pass
        time.sleep(0.1)
    raise RuntimeError(f"Timed out waiting for {label}")


def controls(window):
    return [e for e in mcp.tree(window)
            if e["opacity"] and e["width"] > 0 and e["height"] > 0]


def visible_windows():
    return [w for w in mcp.windows() if w["visible"]]


def find_bar():
    for window in visible_windows():
        labels = {e["label"] for e in controls(window)}
        if all(labels.intersection(chip) for _, chip, _ in SURFACES):
            return window
    return None


def opened_window(previous, labels):
    for window in visible_windows():
        if window["handle"] in previous:
            continue
        if any(e["label"] in labels or e["label"].startswith(tuple(s + " (" for s in labels))
               for e in controls(window)):
            return window
    return None


def capture(window, path):
    image = mcp.screenshot(window)
    if not image.startswith(b"\x89PNG\r\n\x1a\n") or len(image) < 33:
        raise RuntimeError(f"Invalid Slint capture for {path.stem}")
    path.write_bytes(image)
    print(f"{path.stem} captured ({window['width']}x{window['height']})", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("port", type=int, nargs="?", default=9124)
    args = parser.parse_args()
    mcp.connect(f"http://127.0.0.1:{args.port}/mcp")
    bar = wait_for(find_bar, "the overlay bar with four accessible buttons")
    out = Path(tempfile.mkdtemp(prefix="suflyor-mcp-"))
    print(f"Captures in {out}", flush=True)
    capture(bar, out / "01_overlay_bar.png")
    for index, (name, chip, marker) in enumerate(SURFACES, 2):
        previous = {w["handle"] for w in visible_windows()}
        matches = [e for e in controls(bar) if e["label"] in chip]
        if len(matches) != 1:
            raise RuntimeError(f"Expected one {name} button, found {len(matches)}")
        mcp.click(matches[0])
        window = wait_for(lambda: opened_window(previous, marker), name)
        capture(window, out / f"{index:02d}_{name}.png")
    print("Overlay bar, settings, archive, help and question window passed")


if __name__ == "__main__":
    main()
