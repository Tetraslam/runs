"""Optional zero-dependency plain-file writer for `runs`.

Writes standard files (`config.json`, `meta.json`, `metrics.jsonl`, optional `sys.jsonl`) directly
to a run directory. Never opens a network socket or requires a running daemon, so it works cleanly
on Modal, SSH nodes, Slurm, and local GPUs.
"""
from __future__ import annotations

import dataclasses
import json
import os
import platform
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any


def _to_jsonable(obj: Any) -> Any:
    if dataclasses.is_dataclass(obj) and not isinstance(obj, type):
        return dataclasses.asdict(obj)
    if hasattr(obj, "model_dump"):  # Pydantic v2
        return obj.model_dump(mode="json")
    if isinstance(obj, Path):
        return str(obj)
    if isinstance(obj, dict):
        return {str(k): _to_jsonable(v) for k, v in obj.items()}
    if isinstance(obj, (list, tuple)):
        return [_to_jsonable(v) for v in obj]
    return obj


def _git_info() -> dict[str, Any]:
    try:
        sha = subprocess.check_output(
            ["git", "rev-parse", "HEAD"], stderr=subprocess.DEVNULL, text=True, timeout=2
        ).strip()
        dirty = bool(
            subprocess.check_output(
                ["git", "status", "--porcelain"], stderr=subprocess.DEVNULL, text=True, timeout=2
            ).strip()
        )
        return {"git_sha": sha, "git_dirty": dirty}
    except Exception:
        return {}


def _gpu_sample() -> dict[str, float]:
    try:
        out = subprocess.check_output(
            [
                "nvidia-smi",
                "--query-gpu=utilization.gpu,memory.used,temperature.gpu",
                "--format=csv,noheader,nounits",
            ],
            stderr=subprocess.DEVNULL,
            text=True,
            timeout=2,
        )
        line = out.strip().splitlines()[0]
        util, mem, temp = [float(x.strip()) for x in line.split(",")[:3]]
        return {"gpu_util": util, "gpu_mem_mb": mem, "gpu_temp_c": temp}
    except Exception:
        return {}


class Run:
    """Context manager writing plain `config.json`, `meta.json`, and `metrics.jsonl`."""

    def __init__(
        self,
        directory: str | Path,
        config: Any = None,
        *,
        name: str | None = None,
        tags: list[str] | None = None,
        sys_interval: float = 0.0,
    ):
        self.dir = Path(directory)
        self.dir.mkdir(parents=True, exist_ok=True)
        self.t0 = time.time()
        self._step = 0
        self._lock = threading.Lock()
        self._stop = threading.Event()
        self._sys_thread: threading.Thread | None = None

        if config is not None:
            (self.dir / "config.json").write_text(
                json.dumps(_to_jsonable(config), indent=2, default=str) + "\n"
            )

        self._meta: dict[str, Any] = {
            "name": name or self.dir.name,
            "tags": tags or [],
            "status": "running",
            "pid": os.getpid(),
            "host": socket.gethostname(),
            "python": platform.python_version(),
            "argv": sys.argv,
            "started_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(self.t0)),
            **_git_info(),
        }
        self._write_meta()
        self._metrics = (self.dir / "metrics.jsonl").open("a", buffering=1)

        if sys_interval > 0:
            self._sys_thread = threading.Thread(
                target=self._sample_loop, args=(sys_interval,), daemon=True
            )
            self._sys_thread.start()

    def _write_meta(self) -> None:
        tmp = self.dir / "meta.json.tmp"
        tmp.write_text(json.dumps(self._meta, indent=2) + "\n")
        tmp.replace(self.dir / "meta.json")

    def _sample_loop(self, interval: float) -> None:
        sys_path = self.dir / "sys.jsonl"
        while not self._stop.wait(interval):
            sample = _gpu_sample()
            if sample:
                sample["elapsed_s"] = round(time.time() - self.t0, 2)
                with sys_path.open("a", buffering=1) as f:
                    f.write(json.dumps(sample) + "\n")

    def log(self, step: int | float | None = None, **metrics: Any) -> None:
        with self._lock:
            if step is None:
                self._step += 1
                step = self._step
            row: dict[str, Any] = {
                "step": step,
                "elapsed_s": round(time.time() - self.t0, 3),
                **metrics,
            }
            self._metrics.write(json.dumps(row, default=str) + "\n")
            self._metrics.flush()

    def artifact(self, relpath: str) -> Path:
        """Return path inside the run directory for writing a media/eval artifact."""
        target = self.dir / relpath
        target.parent.mkdir(parents=True, exist_ok=True)
        return target

    def finish(self, status: str = "stopped") -> None:
        self._stop.set()
        if self._sys_thread is not None:
            self._sys_thread.join(timeout=2)
        with self._lock:
            if not self._metrics.closed:
                self._metrics.flush()
                self._metrics.close()
            self._meta["status"] = status
            self._meta["ended_at"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
            self._write_meta()

    def __enter__(self) -> "Run":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.finish("failed" if exc_type is not None else "stopped")
