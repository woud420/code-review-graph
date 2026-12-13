"""Compare parser scheduling, public progress, and full and incremental graph contents."""
import argparse
import os
from pathlib import Path
import sys
import tempfile

from canonical_parity import read_graph
from differential import new_repo, verify_source
from public_parity import run


def exercise(base, command, env, count, workers, serial, delete):
    base.mkdir()
    repo = base / "repo"
    new_repo(repo, {f"part{i}.py": f"def f{i}(): return {i}\n" for i in range(count)})
    options = dict(env, CRG_SERIAL_PARSE=serial, CRG_PARSE_EXECUTOR="thread",
                   CRG_PARSE_WORKERS=workers, CRG_HOME=str(base / "registry"))
    snapshots = []
    for action in ("build", "update"):
        if action == "update":
            if delete:
                options["CRG_PARSE_WORKERS"] = "0"
                for i in range(delete):
                    (repo / f"part{i}.py").unlink()
            for i in range(delete, min(count, 10)):
                (repo / f"part{i}.py").write_text(f"def changed{i}(): return {i + 1}\n")
        result = run([*command, action, "--repo", str(repo), "--skip-postprocess"], repo, options)
        if workers == "0" and serial != "1" and count >= 8:
            assert result["exit"] == 1 and "max_workers must be greater than 0" in result["stderr"], result
            return []
        assert result["exit"] == 0, result
        if action == "build" and count > 50:
            assert ("50/52 files parsed" in result["stderr"]) == (serial == "1"), result
        if workers == "invalid":
            assert result["stderr"].count("Ignoring invalid CRG_PARSE_WORKERS") == 1, result
            # Each runtime detects its own CPU count.
            result["stderr"] = "\n".join(line for line in result["stderr"].splitlines()
                                         if "Ignoring invalid CRG_PARSE_WORKERS" not in line)
        graph = read_graph(repo / ".code-review-graph/graph.db", repo)
        snapshots.append((result, graph))
    assert snapshots[0][1]["symbols"] != snapshots[1][1]["symbols"]
    return snapshots


def check(source, binary):
    verify_source(source)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PYTHON", "CRG_", "FASTMCP_"))}
    cases = [(52, "0", "1", 0), (52, "1", "0", 0), (52, " 3 ", "0", 0),
             (7, "0", "0", 0), (8, "0", "0", 0), (12, "invalid", "0", 0),
             (2, "invalid", "0", 0), (9, "invalid", "1", 0),
             (8, "2", "0", 1), (8, "2", "0", 8)]
    for count, workers, serial, delete in cases:
        with tempfile.TemporaryDirectory(prefix="parser-settings-") as tmp:
            base = Path(tmp).resolve()
            expected = exercise(base / "oracle", [sys.executable, "-B", "-m", "code_review_graph"],
                                dict(env, PYTHONPATH=str(source)), count, workers, serial, delete)
            actual = exercise(base / "native", [str(binary)], env, count, workers, serial, delete)
            for (want, reference), (got, native) in zip(expected, actual, strict=True):
                assert want == got, (workers, serial, want, got)
                for group in reference:
                    assert reference[group] == native[group], (workers, serial, group,
                        list(reference[group] - native[group])[:2], list(native[group] - reference[group])[:2])
    print("Serial, parallel, single-worker, small-batch and invalid parser settings matched")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    check(args.upstream.resolve(), args.binary.resolve())
