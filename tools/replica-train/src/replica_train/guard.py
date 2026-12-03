"""Bounded memory, failing cleanly instead of swapping.

`install(max_gb)` must run before MLX allocates anything:

* caps MLX's allocator (`set_memory_limit`, `set_cache_limit`) so an
  overrun is a Python exception, not a Metal abort;
* starts a watchdog thread that samples this process's resident set
  every 100 ms and, past the cap, prints why and exits the process
  (status 3) before the machine starts paging;
* keeps the machine awake for the run (`caffeinate -w <pid>`) and warns
  about Low Power Mode.

`peak_rss_mb()` reports the high-water mark the kernel recorded.
"""

from __future__ import annotations

import os
import resource
import shutil
import subprocess
import sys
import threading
import time

EXIT_MEMORY = 3
_peak_sampled = 0


def _rss_bytes() -> int:
    """Current resident set of this process (ps: kB → bytes)."""
    try:
        out = subprocess.check_output(["ps", "-o", "rss=", "-p", str(os.getpid())], text=True)
        return int(out.strip()) * 1024
    except Exception:
        return 0


def peak_rss_mb() -> float:
    """The kernel's high-water resident set for this process, MB."""
    peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    # macOS reports bytes, Linux kB.
    if sys.platform != "darwin":
        peak *= 1024
    return max(peak, _peak_sampled) / 1e6


def _watch(cap_bytes: int, interval: float) -> None:
    global _peak_sampled
    while True:
        rss = _rss_bytes()
        _peak_sampled = max(_peak_sampled, rss)
        if rss > cap_bytes:
            sys.stderr.write(
                f"\nreplica-train: memory guard tripped: resident {rss / 1e9:.2f} GB "
                f"> cap {cap_bytes / 1e9:.2f} GB; exiting before the machine pages.\n"
                "Lower --batch or --chunk, or raise --max-gb.\n"
            )
            sys.stderr.flush()
            os._exit(EXIT_MEMORY)
        time.sleep(interval)


def _low_power_mode() -> bool:
    try:
        out = subprocess.check_output(["pmset", "-g"], text=True, stderr=subprocess.DEVNULL)
        return any("lowpowermode" in l.lower() and l.strip().endswith("1") for l in out.splitlines())
    except Exception:
        return False


def install(max_gb: float, interval: float = 0.1) -> None:
    cap = int(max_gb * 1e9)
    import mlx.core as mx

    # The allocator gets most of the cap; Python, numpy and the mapped
    # capture take the rest.
    mx.set_memory_limit(int(cap * 0.75))
    mx.set_cache_limit(int(cap * 0.25))
    threading.Thread(target=_watch, args=(cap, interval), daemon=True).start()
    if shutil.which("caffeinate") and not os.environ.get("REPLICA_NO_CAFFEINATE"):
        subprocess.Popen(
            ["caffeinate", "-ims", "-w", str(os.getpid())],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    if _low_power_mode():
        sys.stderr.write("replica-train: warning: Low Power Mode is on; Metal may throttle.\n")
