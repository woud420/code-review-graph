"""Compare native libigraph with the pinned Python igraph through both public CLIs."""

import argparse
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from differential import git, new_repo, verify_source


def graph(path):
    with sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True) as db:
        detector = db.execute(
            "SELECT value FROM metadata WHERE key='community_detector'"
        ).fetchone()
        rows = db.execute(
            """SELECT c.id,c.name,c.level,c.size,c.cohesion,c.dominant_language,c.description,n.qualified_name
               FROM communities c JOIN nodes n ON c.id=n.community_id ORDER BY c.id,n.qualified_name"""
        ).fetchall()
    return detector, rows


def run(command, repo, data, env, operation="build"):
    proc = subprocess.run(
        [*command, operation, "--repo", str(repo), "--data-dir", str(data), "-q"],
        cwd=repo,
        env=env,
        capture_output=True,
        text=True,
        timeout=90,
    )
    assert proc.returncode == 0, (command, operation, proc.stderr)
    return graph(data / "graph.db")


def ring(n, offsets):
    return "\n".join(
        f"def process_{i:02d}():\n" + "".join(f"    process_{(i + d) % n:02d}()\n" for d in offsets)
        for i in range(n)
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    source = args.upstream.resolve()
    verify_source(source)
    commands = ([sys.executable, "-m", "code_review_graph"], [str(args.binary.resolve())])
    with tempfile.TemporaryDirectory(prefix="crg-leiden-") as tmp:
        base = Path(tmp).resolve()
        path = os.pathsep.join([str(source), os.environ.get("PYTHONPATH", "")])
        env = os.environ | {
            "PYTHONPATH": path,
            "CRG_HOME": str(base / "home"),
            "CRG_PARSE_EXECUTOR": "serial",
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        isolated = base / "absent"
        (isolated / "igraph").mkdir(parents=True)
        (isolated / "igraph/__init__.py").write_text(
            'raise OSError("test fixture: missing native backend")\n'
        )
        cases = {
            "missing": {"cycle.py": ring(16, [1, 2])},
            "no-usable-edges": {"isolated.py": "def alpha(): pass\ndef beta(): pass\n"},
            "oversized": {"cycle.py": ring(33, [1, 2, 3])},
            "ring": {
                "cycle.py": ring(52, [1, 2]),
                "test_cycle.py": "from cycle import process_00, process_03\n\ndef test_neighbours():\n    process_00()\n    process_03()\n    process_03()\n",
            },
        }
        for name, files in cases.items():
            repo = base / name
            new_repo(repo, files)
            seeds = (42, 7, -4294967303) if name == "ring" else (42,)
            partitions = set()
            for seed in seeds:
                options = env | {"CRG_LEIDEN_SEED": str(seed)}
                if name == "missing":
                    options |= {
                        "PYTHONPATH": str(isolated) + os.pathsep + path,
                        "CRG_IGRAPH_LIBRARY": str(base / "absent.dylib"),
                    }
                data = [base / f"{name}-{seed}-{i}" for i in range(2)]
                left, right = (run(cmd, repo, db, options) for cmd, db in zip(commands, data))
                assert left == right, (
                    name,
                    seed,
                    left[0],
                    right[0],
                    set(left[1]) - set(right[1]),
                    set(right[1]) - set(left[1]),
                )
                assert left[0] == (("leiden" if name in ("ring", "oversized") else "file"),)
                if name == "oversized":
                    assert any(
                        row[2] == 1 and row[6].startswith("Split from ") for row in left[1]
                    ), left
                partitions.add(tuple((row[0], row[-1]) for row in left[1]))
                if name == "ring" and seed == 42:
                    previous = (repo / "cycle.py").read_text()
                    (repo / "cycle.py").write_text(
                        previous.replace("def process_12():", "def replacement_12():")
                    )
                    git(repo, "commit", "-qam", "rename a ring vertex")
                    updated = [
                        run(cmd, repo, db, options, "update") for cmd, db in zip(commands, data)
                    ]
                    assert updated[0] == updated[1]
                    (repo / "cycle.py").write_text(previous)
                    git(repo, "commit", "-qam", "restore a ring vertex")
                print(
                    f"{name} seed={seed}: {len(set(r[0] for r in left[1]))} communities, {len(left[1])} exact memberships"
                )
            if name == "ring":
                assert len(partitions) > 1, "use a fixture with seed-dependent partitions"


if __name__ == "__main__":
    main()
