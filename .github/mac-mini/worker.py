"""Installed outside the checkout on the Mac. One JSON request, reservation, then GO."""
import fcntl
import json
import os
from pathlib import Path
import platform
import re
import select
import shutil
import signal
import subprocess
import sys
import time

HOME = Path.home()
ROOT = HOME / "suflyor-gates" / "mac-mini-ci"
SRC = ROOT / "src"
TARGET = ROOT / "target"  # provisioned symlink, never create on a missing volume
SWIFT = HOME / "suflyor-toolchains" / "swift-6.3.3" / "usr" / "bin"
RUST = "1.97.1"
REMOTE = "https://github.com/PavelLizunov/suflyor.git"
BUSY = set("""cargo rustc swift swiftc swift-build swift-test swift-frontend
overlay-host suflyor-mlx suflyor-tts suflyor-teratts llama-server whisper-server
strata-server ollama""".split())


def check(*cmd, cwd=None):
    return subprocess.check_output(cmd, cwd=cwd, text=True, stderr=subprocess.DEVNULL,
                                   stdin=subprocess.DEVNULL, timeout=30).strip()


def ready():
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        return False
    # A native gate or DMG build can be between compiler invocations. Only
    # pgrep's explicit "no matches" means that the Mac is free to reserve.
    wrappers = r"(^|[[:space:]/])(git-gate-macos|build-macos-dmg)[.]sh([[:space:]]|$)"
    if subprocess.run(["pgrep", "-f", wrappers], stdout=subprocess.DEVNULL,
                      stderr=subprocess.DEVNULL, timeout=5).returncode != 1:
        return False
    processes = check("ps", "-Aco", "comm=").splitlines()
    free = re.search(r"System-wide memory free percentage:\s*(\d+)%", check("memory_pressure"))
    return (not BUSY.intersection(Path(p.strip()).name for p in processes)
            and free is not None and int(free[1]) >= 40
            and TARGET.is_dir() and shutil.disk_usage(TARGET).free >= 8 * 2**30
            and shutil.disk_usage(ROOT).free >= 5 * 2**30
            and (SWIFT / "swift").is_file()
            and check("rustc", "--version").startswith(f"rustc {RUST} "))


def git(*args):
    return check("git", *args, cwd=SRC)


def checkout(sha, parents):
    SRC.mkdir(exist_ok=True)
    if not (SRC / ".git").exists():
        git("init", "-q")
    if git("status", "--porcelain"):
        raise RuntimeError("dirty worker checkout")
    # Only fetch a commit, never a URL, branch or command from a request.
    subprocess.run(["git", "fetch", "--no-tags", "--depth=2", REMOTE, sha],
                   check=True, cwd=SRC, timeout=180, stdin=subprocess.DEVNULL,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if git("rev-parse", "FETCH_HEAD") != sha:
        raise RuntimeError("wrong fetch")
    if parents and git("show", "-s", "--format=%P", sha).split() != parents:
        raise RuntimeError("wrong merge parents")
    git("checkout", "--quiet", "--detach", sha)
    if git("rev-parse", "HEAD") != sha or git("status", "--porcelain"):
        raise RuntimeError("wrong checkout")
    return git("rev-parse", "HEAD^{tree}")


def stop(process):
    # Bash may exit before its children. Keep the reservation until the
    # whole group exits, even when the shell has already been reaped.
    try:
        os.killpg(process.pid, signal.SIGTERM)
        for _ in range(40):
            process.poll()
            os.killpg(process.pid, 0)
            time.sleep(0.25)
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait()


def gate(full, output):
    args = ["bash", "scripts/git-gate-macos.sh"] + (["--full"] if full else [])
    cancelled = False

    def cancel(*_):
        nonlocal cancelled
        cancelled = True

    signals = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)
    original = {sig: signal.signal(sig, cancel) for sig in signals}
    process = None
    try:
        process = subprocess.Popen(args, cwd=SRC, stdin=subprocess.DEVNULL,
                                   stdout=output, stderr=subprocess.STDOUT, start_new_session=True)
        deadline = time.monotonic() + 55 * 60
        while process.poll() is None:
            if cancelled or time.monotonic() >= deadline or select.select([sys.stdin], [], [], 3)[0]:
                raise TimeoutError("controller disconnected or time limit reached")
            if subprocess.run(["memory_pressure", "-Q"], stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL, timeout=10).returncode != 0:
                raise RuntimeError("memory pressure")
        if cancelled:
            raise RuntimeError("worker cancelled")
        return process.returncode
    finally:
        if process is not None and (process.poll() is None or cancelled):
            stop(process)
        for sig, handler in original.items():
            signal.signal(sig, handler)


def run(job):
    sha, parents, full, name = (job[k] for k in ("sha", "parents", "full", "name"))
    if (not re.fullmatch(r"[0-9]+\.[0-9]+", name) or type(full) is not bool
            or len(parents) not in (0, 2)
            or not all(re.fullmatch("[0-9a-f]{40}", s) for s in [sha] + parents)):
        raise ValueError("invalid request")
    try:
        with (ROOT / "lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            log = ROOT / (name + ".log")
            if log.exists() or not ready():
                return
            print("ready", flush=True)
            if not select.select([sys.stdin], [], [], 100)[0] or sys.stdin.readline() != "go\n":
                return
            result = {**job, "exit": None, "stage": "checkout"}
            start = time.monotonic()
            try:
                with log.open("xb") as out:
                    result["tree"] = checkout(sha, parents)
                    result["stage"] = "preflight"
                    if not ready():
                        raise RuntimeError("worker no longer free")
                    result["stage"] = "gate"
                    code = gate(full, out)
                    if git("rev-parse", "HEAD") != sha or git("status", "--porcelain"):
                        raise RuntimeError("worker source changed during the gate")
                result.update(exit=code, stage="complete")
            finally:
                result["seconds"] = round(time.monotonic() - start, 2)
                (ROOT / (name + ".json")).write_text(json.dumps(result) + "\n")
            print(json.dumps(result), flush=True)
    except BlockingIOError:
        return


def main():
    os.umask(0o077)
    os.environ.clear()
    os.environ.update(
        PATH=f"{SWIFT}:/opt/homebrew/bin:{HOME}/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        HOME=str(HOME), LANG="en_US.UTF-8", GIT_TERMINAL_PROMPT="0",
        CARGO_TARGET_DIR=str(TARGET.resolve()), CARGO_INCREMENTAL="0",
        CARGO_BUILD_JOBS="2", RUST_TEST_THREADS="2", RUSTUP_TOOLCHAIN=RUST,
        CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_TEST_DEBUG="0",
    )
    if sys.argv[1:] == ["--check"]:
        return 0 if ready() else 2
    run(json.loads(sys.stdin.readline(1024)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
