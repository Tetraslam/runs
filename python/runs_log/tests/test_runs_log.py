from dataclasses import dataclass, field
import json
import math

from runs_log import Run


@dataclass
class Hyper:
    lr: float = 3e-4
    horizon: int = 64


@dataclass
class Cfg:
    name: str = "exp1"
    hyper: Hyper = field(default_factory=Hyper)


def test_run_writes_plain_files_and_handles_failure(tmp_path):
    run_dir = tmp_path / "exp1"
    with Run(run_dir, config=Cfg()) as run:
        run.log(step=1, loss=1.2, acc=0.4)
        run.log(step=2, loss=float("nan"), acc=0.8)
        art = run.artifact("eval/summary.json")
        art.write_text('{"score": 0.99}\n')

    cfg = json.loads((run_dir / "config.json").read_text())
    assert cfg["hyper"]["lr"] == 3e-4
    meta = json.loads((run_dir / "meta.json").read_text())
    assert meta["status"] == "stopped"
    lines = (run_dir / "metrics.jsonl").read_text().splitlines()
    assert len(lines) == 2
    assert math.isnan(json.loads(lines[1])["loss"])

    fail_dir = tmp_path / "exp-fail"
    try:
        with Run(fail_dir) as r:
            r.log(step=1, loss=0.5)
            raise RuntimeError("boom")
    except RuntimeError:
        pass
    assert json.loads((fail_dir / "meta.json").read_text())["status"] == "failed"
