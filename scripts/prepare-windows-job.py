"""Private Windows child for one preparation. Invoked over the SSH control pipe."""
import base64
import ctypes
from ctypes import wintypes as win
import os
from pathlib import Path
import re
import subprocess
import sys
import threading

CHECKPOINT = r"""
$ErrorActionPreference = 'Stop'
$env:Path = "$env:USERPROFILE\.cargo\bin;C:\Program Files\Git\cmd;C:\Program Files\CMake\bin;C:\Suflyor\Tools\Python314;$env:Path"
$env:CARGO_HOME = 'C:\Suflyor\Cargo'
$env:RUSTUP_TOOLCHAIN = '1.97.1-x86_64-pc-windows-msvc'
$env:CARGO_BUILD_JOBS = '6'
$env:CARGO_HTTP_TIMEOUT = '180'
$env:CARGO_NET_RETRY = '3'
$env:CARGO_TERM_COLOR = 'never'
$env:CARGO_HTTP_MULTIPLEXING = 'false'
$env:GIT_TERMINAL_PROMPT = '0'
$mutex = [Threading.Mutex]::new($false, 'Global\SuflyorBuild')
if (!$mutex.WaitOne(0)) { throw 'Windows worker busy' }
try {
    Set-Location C:\Suflyor\repo
    if (Get-ChildItem Env:GIT_* | Where-Object Name -Match '^GIT_(DIR|WORK_TREE|COMMON_DIR|INDEX_FILE|CONFIG|OBJECT_DIRECTORY|ALTERNATE_OBJECT_DIRECTORIES)$') { throw 'Unexpected Git environment' }
    if (Get-Process -Name cargo,rustc,makensis,overlay-host,suflyor-tts,suflyor-teratts -ErrorAction Ignore) {
        throw 'Windows worker busy'
    }
    if ((Get-PSDrive C).Free -lt 12GB -or (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory -lt 5MB) {
        throw 'Insufficient disk or RAM for preparation'
    }
    if (!((& cargo --version) -match '^cargo 1\.97\.1 ')) { throw 'Unexpected Cargo toolchain' }
    if ((git status --porcelain --untracked-files=normal) -or $LASTEXITCODE) { throw 'Worker checkout in use' }
    @operation@
} finally {
    $mutex.ReleaseMutex()
    $mutex.Dispose()
}
"""


CHECKOUT = r"""
    if ((Get-FileHash '@file@').Hash -ne '@digest@') { throw 'Unexpected bundle' }
    git fetch --quiet --no-tags '@file@' HEAD
    if ($LASTEXITCODE -or (git rev-parse FETCH_HEAD) -ne '@tip@') { throw 'Cannot fetch checkpoint' }
    Remove-Item -LiteralPath '@file@' -Force
    git checkout --quiet --detach '@tip@'
    if ($LASTEXITCODE -or (git rev-parse HEAD) -ne '@tip@') { throw 'Wrong checkpoint' }
"""
COMPILE = r"""
    & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File scripts\git-gate-native.ps1 prepare -Base @base@ -PushTip @tip@
    exit $LASTEXITCODE
"""


class BasicLimits(ctypes.Structure):
    _fields_ = [
        ("PerProcessUserTimeLimit", ctypes.c_longlong),
        ("PerJobUserTimeLimit", ctypes.c_longlong),
        ("LimitFlags", win.DWORD),
        ("MinimumWorkingSetSize", ctypes.c_size_t),
        ("MaximumWorkingSetSize", ctypes.c_size_t),
        ("ActiveProcessLimit", win.DWORD),
        ("Affinity", ctypes.c_size_t),
        ("PriorityClass", win.DWORD),
        ("SchedulingClass", win.DWORD),
    ]


class ExtendedLimits(ctypes.Structure):
    _fields_ = [
        ("BasicLimitInformation", BasicLimits),
        ("IoInfo", ctypes.c_ulonglong * 6),
        ("MemoryLimitsAndPeaks", ctypes.c_size_t * 4),
    ]


def bind_process_tree():
    # Assign the launcher before spawning anything. The non-inheritable
    # handle lives until process exit, even when the controller disconnects.
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    create = kernel.CreateJobObjectW
    create.argtypes, create.restype = [win.LPVOID, win.LPCWSTR], win.HANDLE
    configure = kernel.SetInformationJobObject
    configure.argtypes = [win.HANDLE, win.INT, win.LPVOID, win.DWORD]
    assign = kernel.AssignProcessToJobObject
    assign.argtypes = [win.HANDLE, win.HANDLE]
    kernel.GetCurrentProcess.restype = win.HANDLE
    job = create(None, None)
    if not job:
        raise ctypes.WinError(ctypes.get_last_error())
    limits = ExtendedLimits()
    limits.BasicLimitInformation.LimitFlags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    job_object_extended_limit_information = 9
    if not configure(job, job_object_extended_limit_information, ctypes.byref(limits), ctypes.sizeof(limits)):
        raise ctypes.WinError(ctypes.get_last_error())
    if not assign(job, kernel.GetCurrentProcess()):
        raise ctypes.WinError(ctypes.get_last_error())


def watch_controller():
    # Do not share stdin with PowerShell. On the Windows SSH worker its
    # console reader can miss a disconnect after startup. The Job handle
    # closes on process exit and the kernel releases the whole child tree.
    try:
        os.read(0, 1)
    finally:
        os._exit(130)


def powershell(script, timeout):
    encoded = base64.b64encode(script.encode("utf-16le")).decode("ascii")
    return subprocess.call(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-EncodedCommand", encoded],
        stdin=subprocess.DEVNULL, timeout=timeout,
    )


def run(setup, build):
    bind_process_tree()
    # Finish a short Git transaction before acting on cancellation. Killing
    # Git while it replaces the index could leave the normal gate unusable.
    result = powershell(setup, timeout=90)
    if result:
        return result
    # Acquire the mutex again for compilation. The native script rechecks
    # the exact clean checkout, including the case of another task winning.
    threading.Thread(target=watch_controller, daemon=True).start()
    return powershell(build, timeout=25 * 60)


def checkpoint(bundle, digest, tip, base):
    if not re.fullmatch(r"C:/Suflyor/prep-[0-9a-f]{24}\.bundle", bundle):
        raise ValueError("Expected the task bundle in the Windows worker directory")
    if not re.fullmatch("[a-f0-9]{64}", digest) or not all(
            re.fullmatch("[a-f0-9]{40}", sha) for sha in (base, tip)):
        raise ValueError("Invalid checkpoint identity")
    def command(operation):
        script = CHECKPOINT.replace("@operation@", operation)
        for key, value in (("file", bundle), ("digest", digest), ("tip", tip), ("base", base)):
            script = script.replace("@" + key + "@", value)
        return script

    return command(CHECKOUT), command(COMPILE)


if __name__ == "__main__":
    bundle = Path(__file__).resolve().with_suffix(".bundle").as_posix()
    raise SystemExit(run(*checkpoint(bundle, *sys.argv[1:])))
