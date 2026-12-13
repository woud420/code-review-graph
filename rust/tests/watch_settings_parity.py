"""Compare watcher plans, health cadence and restart policy with the pinned Python daemon."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

from daemon_parity import isolated, repo, wait_for
from differential import verify_source


@contextmanager
def foreground(command, root, env):
    log = root / "foreground.log"
    with log.open("w") as stream:
        process = subprocess.Popen(command, cwd=root, env=env, stdin=subprocess.DEVNULL,
                                   stdout=stream, stderr=stream)
        try:
            yield log
        except BaseException:
            print(log.read_text(errors="replace")[-3000:], file=sys.stderr)
            raise
        finally:
            process.terminate()
            try:
                process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
        assert process.returncode == 0, log.read_text(errors="replace")


def watch(root, source, command):
    root.mkdir()
    state, env = isolated(root, source, sys.executable)
    project = repo(root, "sample")
    for name in ("a/b/node_modules/d/e/f", "a/b/src", "other"):
        (project / name).mkdir(parents=True)
    subprocess.run([*command, "build", "--repo", project, "--quiet"], env=env, cwd=root,
                   check=True, timeout=30)
    digest = hashlib.sha256(str(project).encode()).hexdigest()[:16]
    health = state / f"watch-health/{digest}.json"

    def read():
        status = json.loads(health.read_text())
        return status if status["phase"] == "watching" else None

    observations = []
    for depth, threshold, budget in [(1, 4, 24), (2, 4, 24), (2, 10000, 24), (2, 4, 2)]:
        env.update(CRG_WATCH_PLAN_DEPTH=str(depth), CRG_WATCH_SPLIT_MIN_DIRS=str(threshold),
                   CRG_MAX_WATCH_SCHEDULES=str(budget), CRG_WATCH_HEALTH_INTERVAL="0.25")
        with foreground([*command, "watch", "--repo", project], root, env):
            record = wait_for(read, "watcher startup")
            observations.append((record["watched_paths"], record["degraded"], record["failed_paths"]))
            if depth == 1:
                wait_for(lambda: read()["updated_at"] > record["updated_at"],
                         "short heartbeat interval", timeout=6)
        assert not health.exists()
    return observations


# Use the oracle's actual policy without sleeping for its 30-second supervision tick.
POLICY = """
import json
import time
from code_review_graph.daemon import WatchDaemon, _HEALTH_CHECK_INTERVAL
daemon = WatchDaemon()
values = []
for _ in range(3):
    daemon._restarts.setdefault("sample", {"count": 0})["started_at"] = time.monotonic()
    delay = daemon._restart_delay("sample")
    values.append([daemon.restart_count("sample"), delay])
print(json.dumps([_HEALTH_CHECK_INTERVAL, values]))
"""


def restarts(root, source, binary, healthy_after):
    root.mkdir()
    _, env = isolated(root, source, sys.executable)
    env.update(CRG_RESTART_BACKOFF="1", CRG_RESTART_BACKOFF_MAX="3",
               CRG_RESTART_HEALTHY_AFTER=str(healthy_after))
    tick, expected = json.loads(subprocess.check_output([sys.executable, "-B", "-c", POLICY],
                                                 cwd=root, env=env, timeout=15))
    project = repo(root, "sample")
    # A malformed fixture database makes only this daemon's private worker exit.
    database = project / ".code-review-graph/graph.db"
    database.parent.mkdir()
    database.write_bytes(b"invalid database" * 16)
    command = [binary, "daemon"]
    subprocess.run([*command, "add", project], cwd=root, env=env, check=True,
                   capture_output=True, timeout=10)
    started = time.monotonic()
    with foreground([*command, "start", "--foreground"], root, env) as log:
        def observations():
            matches = re.findall(r"restarting \(attempt (\d+), next retry no sooner than (\d+)s\)",
                                 log.read_text())
            if len(matches) >= len(expected):
                return [[int(count), int(delay)] for count, delay in matches[:len(expected)]]

        actual = wait_for(observations, "crash loop backoff", timeout=tick * len(expected) + 25)
        assert time.monotonic() - started >= tick * len(expected)
        assert actual == expected, (actual, expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    source, binary = args.upstream.resolve(), args.binary.resolve()
    verify_source(source)
    with tempfile.TemporaryDirectory(prefix="crg-watch-settings-") as directory:
        root = Path(directory).resolve()
        expected = watch(root / "python", source, [sys.executable, "-B", "-m", "code_review_graph"])
        actual = watch(root / "native", source, [binary])
        assert expected == [(3, False, []), (5, False, []), (1, False, []), (1, True, [])], expected
        assert actual == expected, (actual, expected)
        with ThreadPoolExecutor(max_workers=2) as pool:
            runs = [pool.submit(restarts, root / f"retry-{age}", source, binary, age) for age in (600, 0)]
            for run in runs:
                run.result()
        print("Watch depth, split threshold, budget, heartbeat and daemon retry schedules match Python")


if __name__ == "__main__":
    main()
