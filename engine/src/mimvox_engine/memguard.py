"""Host memory guard: a Windows Job Object caps the commit of the engine and its workers; on Linux a systemd scope caps
their RAM, without swap, so a model that does not fit is stopped alone instead of slowing the computer down.

Under WDDM every GPU allocation is charged to commit too (measured: 2 GB of VRAM commits 3.6 GB), so the cap comes
from the system commit limit, not from the RAM.
"""

from __future__ import annotations

import functools
import logging
import os
import shutil
import signal
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any

log = logging.getLogger("mimvox.memory")

RESERVE_SHARE = 0.03
RESERVE_MIN_GB = 1.5
LOW_CAP_GB = 12.0
LINUX_OOM_SCORE_ADJ = 500  # raising it needs no privileges
SCOPED = "MIMVOX_MEMORY_SCOPE"
# Exit codes of a Windows process whose allocation failed in native code (measured: VoxCPM2 under the job cap).
WIN_ALLOC_CRASH = {0xC0000005, 0xC0000017, 0xC0000409}

_job: dict[str, object] = {}


def enter_scope() -> None:
    """Linux: run the engine again inside its own systemd scope, before anything else starts (the pipes are kept)."""
    if not sys.platform.startswith("linux") or os.environ.get(SCOPED):
        return
    run = shutil.which("systemd-run")
    if run is None:
        return
    base = [run, "--user", "--scope", "--quiet", "--collect"]
    try:
        subprocess.run([*base, "true"], check=True, timeout=15, capture_output=True, stdin=subprocess.DEVNULL)
    except (OSError, subprocess.SubprocessError):
        return
    argv = [*base, "-p", "MemorySwapMax=0", "-p", "OOMPolicy=continue", "--", sys.executable, *sys.orig_argv[1:]]
    os.execve(run, argv, {**os.environ, SCOPED: "1"})  # noqa: S606


def setup() -> None:
    """Call before any worker starts: the workers inherit the job and the OOM score."""
    try:
        if sys.platform == "win32":
            _setup_windows()
        elif sys.platform.startswith("linux"):
            _setup_linux()
    except Exception:
        log.exception("could not set up the memory guard")


def refresh() -> None:
    if "cgroup" in _job:
        _refresh_linux()
        return
    if "handle" not in _job or os.environ.get("MIMVOX_RAM_LIMIT_GB"):
        return
    try:
        commit_limit, committed = _system_commit()
        ours = _job_commit()
        old, new = int(_job["limit"]), _limit_bytes(commit_limit, committed - ours)
        _set_limit(new)
        if abs(new - old) >= 2**30:
            log.info(
                "memory cap now %.1f GB (Mimvox uses %.1f GB, other programs %.1f GB of the %.1f GB limit)",
                new / 2**30,
                ours / 2**30,
                (committed - ours) / 2**30,
                commit_limit / 2**30,
            )
    except Exception:
        log.debug("could not refresh the memory cap", exc_info=True)


def peak_gb() -> float | None:
    info = _query()
    return None if info is None else info.PeakJobMemoryUsed / 2**30


def cap_gb() -> float | None:
    """The memory Mimvox may use now, or None without a cap."""
    return float(_job["limit"]) / 2**30 if "limit" in _job else None


def mark() -> int:
    """Taken when a worker starts; ``ran_out`` compares against it."""
    if "cgroup" in _job:
        return _oom_kills()
    peak = peak_gb()
    return 0 if peak is None else int(peak * 2**30)


def ran_out(since: int, code: int | None) -> bool:
    """Whether a worker that exited with ``code`` was stopped for want of memory."""
    if sys.platform.startswith("linux"):
        if code != -signal.SIGKILL:
            return False
        return _oom_kills() > since if "cgroup" in _job else True
    if sys.platform == "win32" and "limit" in _job:
        peak = peak_gb()
        if peak is None or peak * 2**30 < 0.97 * float(_job["limit"]):
            return False
        return peak * 2**30 > since or (code is not None and code & 0xFFFFFFFF in WIN_ALLOC_CRASH)
    return False


def report(when: str) -> None:
    peak = peak_gb()
    if peak is not None:
        log.info("memory %s: peak %.1f GB of the %.1f GB cap", when, peak, float(_job["limit"]) / 2**30)


@functools.cache
def _structs() -> Any:
    import ctypes
    from ctypes import wintypes

    class Basic(ctypes.Structure):
        _fields_ = [
            ("PerProcessUserTimeLimit", ctypes.c_int64),
            ("PerJobUserTimeLimit", ctypes.c_int64),
            ("LimitFlags", wintypes.DWORD),
            ("MinimumWorkingSetSize", ctypes.c_size_t),
            ("MaximumWorkingSetSize", ctypes.c_size_t),
            ("ActiveProcessLimit", wintypes.DWORD),
            ("Affinity", ctypes.c_size_t),
            ("PriorityClass", wintypes.DWORD),
            ("SchedulingClass", wintypes.DWORD),
        ]

    class Io(ctypes.Structure):
        _fields_ = [
            (n, ctypes.c_uint64)
            for n in (
                "ReadOperationCount",
                "WriteOperationCount",
                "OtherOperationCount",
                "ReadTransferCount",
                "WriteTransferCount",
                "OtherTransferCount",
            )
        ]

    class Extended(ctypes.Structure):
        _fields_ = [
            ("BasicLimitInformation", Basic),
            ("IoInfo", Io),
            ("ProcessMemoryLimit", ctypes.c_size_t),
            ("JobMemoryLimit", ctypes.c_size_t),
            ("PeakProcessMemoryUsed", ctypes.c_size_t),
            ("PeakJobMemoryUsed", ctypes.c_size_t),
        ]

    class PerfInfo(ctypes.Structure):
        _fields_ = [
            ("cb", wintypes.DWORD),
            ("CommitTotal", ctypes.c_size_t),
            ("CommitLimit", ctypes.c_size_t),
            ("CommitPeak", ctypes.c_size_t),
            ("PhysicalTotal", ctypes.c_size_t),
            ("PhysicalAvailable", ctypes.c_size_t),
            ("SystemCache", ctypes.c_size_t),
            ("KernelTotal", ctypes.c_size_t),
            ("KernelPaged", ctypes.c_size_t),
            ("KernelNonpaged", ctypes.c_size_t),
            ("PageSize", ctypes.c_size_t),
            ("HandleCount", wintypes.DWORD),
            ("ProcessCount", wintypes.DWORD),
            ("ThreadCount", wintypes.DWORD),
        ]

    return ctypes, wintypes, Extended, PerfInfo


JOB_OBJECT_BASIC_PROCESS_ID_LIST = 3
JOB_OBJECT_EXTENDED_LIMIT_INFORMATION = 9
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
JOB_OBJECT_LIMIT_JOB_MEMORY = 0x200
JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000


@functools.cache
def _k32() -> Any:
    ctypes, wintypes, _, _ = _structs()
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.CreateJobObjectW.restype = wintypes.HANDLE
    k32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
    k32.SetInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD]
    k32.QueryInformationJobObject.argtypes = [
        wintypes.HANDLE,
        ctypes.c_int,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.c_void_p,
    ]
    k32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
    k32.GetCurrentProcess.restype = wintypes.HANDLE
    k32.OpenProcess.restype = wintypes.HANDLE
    k32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    k32.CloseHandle.argtypes = [wintypes.HANDLE]
    return k32


def _system_commit() -> tuple[int, int]:
    """(commit limit, committed now) in bytes. The limit counts page file growth: Windows enlarges them near it."""
    ctypes, wintypes, _, perf_info = _structs()
    psapi = ctypes.WinDLL("psapi", use_last_error=True)
    psapi.GetPerformanceInfo.argtypes = [ctypes.c_void_p, wintypes.DWORD]
    pi = perf_info()
    pi.cb = ctypes.sizeof(pi)
    if not psapi.GetPerformanceInfo(ctypes.byref(pi), pi.cb):
        raise OSError(ctypes.get_last_error(), "GetPerformanceInfo failed")
    growth = 0
    try:
        growth = page_file_growth(_paging_files(), pi.PhysicalTotal * pi.PageSize, _file_size, _disk_free)
    except Exception:
        log.debug("could not read the page file settings", exc_info=True)
    return pi.CommitLimit * pi.PageSize + growth, pi.CommitTotal * pi.PageSize


def page_file_growth(
    entries: list[str], phys_total: int, file_size: Callable[[str], int], disk_free: Callable[[str], int]
) -> int:
    """``entries``: ``PagingFiles`` registry lines, "path initial_mb max_mb"; ``0 0``, no numbers or a ``?:`` path
    mean system-managed, which may reach three times the RAM."""
    total = 0
    for entry in entries:
        parts = entry.split()
        if not parts:
            continue
        path = parts[0]
        if path.startswith("?"):
            path = os.environ.get("SYSTEMDRIVE", "C:") + path[2:]
        nums = [int(n) for n in parts[1:3] if n.isdigit()]
        maximum = nums[1] * 2**20 if len(nums) == 2 and nums[1] > 0 else 3 * phys_total
        current = file_size(path)
        total += max(0, min(maximum, current + disk_free(path)) - current)
    return total


def _paging_files() -> list[str]:
    import winreg

    with winreg.OpenKey(
        winreg.HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management"
    ) as key:
        value, _ = winreg.QueryValueEx(key, "PagingFiles")
    return [v for v in (value if isinstance(value, list) else [value]) if v.strip()]


def _file_size(path: str) -> int:
    try:
        return Path(path).stat().st_size
    except OSError:
        return 0


def _disk_free(path: str) -> int:
    import shutil

    try:
        return shutil.disk_usage(Path(path).drive + "\\").free
    except OSError:
        return 0


def _job_commit() -> int:
    ctypes, wintypes, _, _ = _structs()
    k32 = _k32()
    psapi = ctypes.WinDLL("psapi", use_last_error=True)
    psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]

    class PidList(ctypes.Structure):
        _fields_ = [  # noqa: RUF012
            ("NumberOfAssignedProcesses", wintypes.DWORD),
            ("NumberOfProcessIdsInList", wintypes.DWORD),
            ("ProcessIdList", ctypes.c_size_t * 256),
        ]

    class Counters(ctypes.Structure):
        _fields_ = [  # noqa: RUF012
            ("cb", wintypes.DWORD),
            ("PageFaultCount", wintypes.DWORD),
            *[
                (n, ctypes.c_size_t)
                for n in (
                    "PeakWorkingSetSize",
                    "WorkingSetSize",
                    "QuotaPeakPagedPoolUsage",
                    "QuotaPagedPoolUsage",
                    "QuotaPeakNonPagedPoolUsage",
                    "QuotaNonPagedPoolUsage",
                    "PagefileUsage",
                    "PeakPagefileUsage",
                    "PrivateUsage",
                )
            ],
        ]

    ids = PidList()
    if not k32.QueryInformationJobObject(
        _job["handle"], JOB_OBJECT_BASIC_PROCESS_ID_LIST, ctypes.byref(ids), ctypes.sizeof(ids), None
    ):
        raise OSError(ctypes.get_last_error(), "QueryInformationJobObject failed")
    total = 0
    for pid in ids.ProcessIdList[: ids.NumberOfProcessIdsInList]:
        h = k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not h:
            continue
        try:
            c = Counters()
            c.cb = ctypes.sizeof(c)
            if psapi.GetProcessMemoryInfo(h, ctypes.byref(c), c.cb):
                total += c.PrivateUsage
        finally:
            k32.CloseHandle(h)
    return total


def _set_limit(limit: int) -> None:
    ctypes, _, extended, _ = _structs()
    info = extended()
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    info.JobMemoryLimit = limit
    if not _k32().SetInformationJobObject(
        _job["handle"], JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, ctypes.byref(info), ctypes.sizeof(info)
    ):
        raise OSError(ctypes.get_last_error(), "SetInformationJobObject failed")
    _job["limit"] = limit


def _setup_windows() -> None:
    ctypes, _, _, _ = _structs()
    k32 = _k32()
    commit_limit, committed = _system_commit()
    job = k32.CreateJobObjectW(None, None)
    if not job:
        raise OSError(ctypes.get_last_error(), "CreateJobObjectW failed")
    _job["handle"] = job  # never closed: closing it kills the job's processes
    limit = _limit_bytes(commit_limit, committed)
    _set_limit(limit)
    if not k32.AssignProcessToJobObject(job, k32.GetCurrentProcess()):
        _job.clear()
        raise OSError(ctypes.get_last_error(), "AssignProcessToJobObject failed")
    log.info(
        "memory cap for the engine and its workers: %.1f GB (system commit limit %.1f GB, %.1f GB in use at start)",
        limit / 2**30,
        commit_limit / 2**30,
        committed / 2**30,
    )
    if limit < LOW_CAP_GB * 2**30:
        log.warning(
            "little memory is free (%.1f GB for Mimvox): close other programs or enlarge the page file, "
            "or longer jobs may stop with 'not enough free memory'",
            limit / 2**30,
        )


def _limit_bytes(commit_limit: int, others: int) -> int:
    override = os.environ.get("MIMVOX_RAM_LIMIT_GB")
    if override:
        return int(float(override) * 2**30)
    reserve = max(RESERVE_MIN_GB * 2**30, RESERVE_SHARE * commit_limit)
    return int(max(2**30, commit_limit - others - reserve))


def _query() -> Any:
    if "handle" not in _job:
        return None
    try:
        ctypes, _, extended, _ = _structs()
        info = extended()
        if not _k32().QueryInformationJobObject(
            _job["handle"], JOB_OBJECT_EXTENDED_LIMIT_INFORMATION, ctypes.byref(info), ctypes.sizeof(info), None
        ):
            return None
        return info
    except Exception:
        return None


def _own_cgroup() -> Path | None:
    for line in Path("/proc/self/cgroup").read_text(encoding="ascii").splitlines():
        if line.startswith("0::"):
            path = Path("/sys/fs/cgroup") / line[3:].lstrip("/")
            return path if path.name.startswith("run-") and (path / "memory.max").is_file() else None
    return None


def _meminfo() -> dict[str, int]:
    out = {}
    for line in Path("/proc/meminfo").read_text(encoding="ascii").splitlines():
        key, _, rest = line.partition(":")
        out[key] = int(rest.split()[0]) * 1024
    return out


def _anon(cgroup: Path) -> int:
    for line in (cgroup / "memory.stat").read_text(encoding="ascii").splitlines():
        if line.startswith("anon "):
            return int(line.split()[1])
    return 0


def _oom_kills() -> int:
    try:
        for line in (Path(str(_job["cgroup"])) / "memory.events").read_text(encoding="ascii").splitlines():
            if line.startswith("oom_kill "):
                return int(line.split()[1])
    except OSError:
        pass
    return 0


def _refresh_linux() -> None:
    try:
        cgroup = Path(str(_job["cgroup"]))
        info = _meminfo()
        total = info["MemTotal"]
        others = max(0, total - info["MemAvailable"] - _anon(cgroup))
        limit = _limit_bytes(total, others)
        if limit != _job.get("limit"):
            (cgroup / "memory.max").write_text(str(limit), encoding="ascii")
            old = int(_job.get("limit") or 0)
            _job["limit"] = limit
            if abs(limit - old) >= 2**30:
                log.info(
                    "memory cap now %.1f GB (other programs use %.1f GB of the %.1f GB of RAM)",
                    limit / 2**30,
                    others / 2**30,
                    total / 2**30,
                )
    except Exception:
        log.debug("could not refresh the memory cap", exc_info=True)


def _setup_linux() -> None:
    cgroup = _own_cgroup() if os.environ.get(SCOPED) else None
    if cgroup is not None:
        _job["cgroup"] = str(cgroup)
        _refresh_linux()
    else:
        log.warning("no systemd scope for the engine: its memory is not capped")
    path = Path("/proc/self/oom_score_adj")
    current = int(path.read_text(encoding="ascii").strip() or 0)
    if current >= LINUX_OOM_SCORE_ADJ:
        return
    path.write_text(str(LINUX_OOM_SCORE_ADJ), encoding="ascii")
    log.info("OOM score raised to %d: Mimvox is stopped first if memory runs out", LINUX_OOM_SCORE_ADJ)
