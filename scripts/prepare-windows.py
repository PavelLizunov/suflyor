#!/usr/bin/env python3
"""Compile one committed Slint checkpoint on the running suflyor-win VM.

Use the normal suflyor-win gate for the final commit. This command never
submits a gate job or creates a successful verification receipt.
"""
import argparse
import fcntl
import hashlib
import os
from pathlib import Path
import runpy
import signal
import subprocess
import tempfile


def git(*args):
    for key in ("GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_CONFIG",
                "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"):
        if key in os.environ:
            raise SystemExit(f"Unset {key} before preparing a worker checkout")
    return subprocess.check_output(["git", *args], text=True).strip()


def commit(name):
    return git("rev-parse", "--verify", "--end-of-options", name + "^{commit}")


def run_worker(vm, remote, digest, tip, base):
    command = ["ssh", "-T", *vm["options"], vm["ALIAS"],
               f"C:/Suflyor/Tools/Python314/python.exe -IBu {remote} {digest} {tip} {base}"]
    # Keep stdin open until the controller finishes. A disconnected client
    # cannot send a follow-up cancellation command to the Windows machine.
    with subprocess.Popen(command, stdin=subprocess.PIPE, start_new_session=True) as ssh:
        try:
            return ssh.wait(timeout=1800)
        finally:
            ssh.stdin.close()
            try:
                ssh.wait(timeout=100)
            except subprocess.TimeoutExpired:
                ssh.kill()


def prepare(vm, base, tip):
    vm["available"]()
    # Only an existing native worker can own this checkout. A never-used VM
    # gets bootstrapped by the stock gate, not by a speculative invocation.
    have_base = vm["ps"](
        r"""Set-Location C:\Suflyor\repo
        $env:Path="C:\Program Files\Git\cmd;$env:Path"
        git rev-parse --verify --quiet '@base@^{commit}' >$null
        if ($LASTEXITCODE -eq 0) {'yes'} else {'no'}""".replace("@base@", base)
    )
    with tempfile.TemporaryDirectory() as scratch:
        bundle = Path(scratch) / "source.bundle"
        omit = ["^" + base] if have_base == "yes" else []
        git("bundle", "create", str(bundle), "HEAD", *omit)
        if git("bundle", "list-heads", str(bundle), "HEAD") != tip + " HEAD":
            raise SystemExit("HEAD changed while preparing the bundle")
        with bundle.open("rb") as source:
            digest = hashlib.file_digest(source, "sha256").hexdigest()
        tag = "prep-" + os.urandom(12).hex()
        worker = Path(scratch) / (tag + ".py")
        # An edit or branch switch in the controller must not change the
        # worker implementation for this checkpoint.
        worker.write_text(git("show", tip + ":scripts/prepare-windows-job.py") + "\n", encoding="utf-8")
        task = bundle.rename(worker.with_suffix(".bundle"))
        remote = "C:/Suflyor/" + worker.name
        files = f"'{remote}', 'C:/Suflyor/{task.name}'"
        print(f"Sending {task.stat().st_size + worker.stat().st_size} bytes for {tip}", flush=True)
        try:
            vm["scp"](str(worker), str(task), vm["ALIAS"] + ":C:/Suflyor/")
            actual = vm["ps"](f"(Get-FileHash -LiteralPath '{remote}' -Algorithm SHA256).Hash")
            if actual.lower() != hashlib.sha256(worker.read_bytes()).hexdigest():
                raise SystemExit("Unexpected Windows helper digest")
            return run_worker(vm, remote, digest, tip, base)
        finally:
            # The worker consumes the bundle immediately after Git fetch.
            # Removing a missing file as the last PowerShell command returns
            # exit 1 over SSH even with -ErrorAction SilentlyContinue.
            vm["ps"](
                f"foreach ($file in @({files})) {{"
                " if (Test-Path -LiteralPath $file) {"
                " Remove-Item -LiteralPath $file -Force -ErrorAction Stop }"
                " }; exit 0"
            )


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--base", required=True)
    ap.add_argument("--sha", required=True, help="committed checkpoint, must match HEAD")
    ap.add_argument("--list-only", action="store_true", help="show selected files without contacting Windows")
    args = ap.parse_args()
    os.chdir(Path(__file__).resolve().parents[1])
    if not Path.cwd().samefile(git("rev-parse", "--show-toplevel")):
        ap.error("Run the helper from its own repository")
    tip, base = commit(args.sha), commit(args.base)
    if tip != commit("HEAD"):
        ap.error("--sha must resolve to the current HEAD")
    git("merge-base", "--is-ancestor", base, tip)
    # Match the prepare-only exclusions in git-gate-native.ps1 before
    # opening an SSH connection or shipping the checkpoint.
    files = git("diff", "--no-renames", "--name-only", "-z", base, tip, "--",
                "slint-experiment", "overlay-backend/Cargo.toml", "suflyor-wsola", "vendor").split("\0")
    if any(name in ("slint-experiment/Cargo.toml", "slint-experiment/Cargo.lock",
                    "overlay-backend/Cargo.toml") or name.startswith(("suflyor-wsola/", "vendor/"))
           for name in files):
        print("Dependency inputs changed. Skipping preparation. No tests ran.")
        return 0
    selected = [name for name in files
                if name.startswith("slint-experiment/") and not name.lower().endswith((".md", ".html", ".txt"))]
    if not selected:
        print("No Slint checkpoint to prepare. No tests ran.")
        return 0
    if args.list_only:
        print(f"Slint preparation for {tip} from {base}")
        print(*selected, sep="\n")
        return 0
    helper = Path.home() / ".local/share/suflyor-win/bin/work.py"
    if not helper.is_file():
        ap.error("Use git-gate-native.ps1 prepare directly on a reserved Windows worker")
    vm = runpy.run_path(str(helper))
    with (vm["STATE"] / "control.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            ap.error("Windows worker busy")
        return prepare(vm, base, tip)


def interrupted(*_):
    raise SystemExit(130)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupted)
    raise SystemExit(main())
