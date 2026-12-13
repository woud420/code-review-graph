"""Compare public build, update and detect-changes on a real Subversion working copy."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from canonical_parity import read_graph
from differential import verify_source
from proposal_reference import proposal_reference


def execute(args, cwd, env):
    result = subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True, timeout=90)
    assert result.returncode == 0, (args, result.stdout, result.stderr)
    return result.stdout


def review(commands, repo, options, base):
    args = ["detect-changes", "--repo", str(repo)]
    if base:
        args.extend(["--base", base])
    outputs = [execute([*cmd, *args], repo, options) for cmd in commands]
    if outputs[0] == "No changes detected.\n":
        assert outputs[0] == outputs[1], outputs
        return None
    value, native = map(json.loads, outputs)
    # Row ID widths affect the measured report size. Verify the exact cost and
    # complete payload on each database before comparing semantic identities.
    assert value == native, (base, value, native)
    value.pop("context_savings", None)
    # Independent databases can allocate different rowids after an incremental reparse.
    with sqlite3.connect(Path(options["CRG_DATA_DIR"]) / "graph.db") as db:
        nodes = dict(db.execute("SELECT id,qualified_name FROM nodes"))
        for entry in value["changed_functions"] + value["review_priorities"]:
            entry["id"] = nodes[entry["id"]]
            assert entry["id"] == entry["qualified_name"]
        for flow in value["affected_flows"]:
            fid = flow.pop("id")
            raw = db.execute("SELECT entry_point_id,path_json FROM flows WHERE id=?", (fid,)).fetchone()
            assert (flow["entry_point_id"], flow["path"]) == (raw[0], json.loads(raw[1]))
            flow["entry_point_id"] = nodes[flow["entry_point_id"]]
            flow["path"] = [nodes[x] for x in flow["path"]]
            for step in flow["steps"]:
                step["node_id"] = nodes[step["node_id"]]
                assert step["node_id"] == step["qualified_name"]
            for key in ("created_at", "updated_at"):
                assert flow.pop(key), flow
    return value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    reference = args.upstream.resolve()
    verify_source(reference)
    commands = ([sys.executable, "-m", "code_review_graph"], [str(args.binary.resolve())])
    with tempfile.TemporaryDirectory(
        prefix="crg-svn-", dir=os.environ.get("CRG_SVN_TEST_ROOT")
    ) as tmp:
        base = Path(tmp).resolve()
        reference = proposal_reference(reference, base, 1249)
        repository = base / "repository"
        repo = base / "checkout"
        common = os.environ | {
            "PYTHONPATH": str(reference),
            "CRG_PARSE_EXECUTOR": "serial",
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        execute(["svnadmin", "create", repository], base, common)
        execute(["svn", "checkout", repository.as_uri(), repo], base, common)

        def svn(*args):
            return execute(["svn", *args], repo, common)

        def commit(message):
            svn("commit", "-m", message)
            svn("update")

        (repo / "src").mkdir()
        (repo / "src/api.py").write_text("def tax(n):\n    return n*2\n", encoding="utf8")
        (repo / "use.py").write_text(
            "from src.api import tax\ndef total(n):\n    return tax(n)\n", encoding="utf8"
        )
        svn("add", "src", "use.py")
        commit("initial")
        envs = [
            common | {"CRG_DATA_DIR": str(base / str(i)), "CRG_HOME": str(base / f"home-{i}")}
            for i in range(2)
        ]
        for phase in [
            "full",
            "working",
            "scheduled-add",
            "committed",
            "range-update",
            "scheduled-move",
            "renamed",
            "no-op",
        ]:
            if phase == "full":
                (repo / "unversioned.py").write_text("def hidden(): pass\n")
            if phase == "working":
                (repo / "src/api.py").write_text(
                    "def tax(n):\n    return n*3\n\ndef billed(n): return tax(n)\n"
                )
            if phase == "scheduled-add":
                (repo / "with space.py").write_text("def spare(): pass\n")
                svn("add", "with space.py")
            if phase == "committed":
                commit("change tax and add function")
                (repo / "later.py").write_text("def later(): pass\n")
                svn("add", "later.py")
                commit("add in revision three")
            if phase == "scheduled-move":
                svn("move", "with space.py", "renamed.py")
            if phase == "renamed":
                commit("rename")
            op = ["build"] if phase == "full" else ["update"]
            if phase == "range-update":
                op.extend(["--base", "2:3"])
            snapshots = []
            outputs = []
            metadata = []
            statuses = []
            for i, (command, opts) in enumerate(zip(commands, envs)):
                outputs.append(execute([*command, *op, "--repo", str(repo)], repo, opts))
                db_path = base / str(i) / "graph.db"
                snapshots.append(read_graph(db_path, repo))
                with sqlite3.connect(db_path) as db:
                    metadata.append(dict(db.execute("SELECT key,value FROM metadata WHERE key LIKE 'svn_%'")))
                status = json.loads(execute([*command, "status", "--json", "--repo", str(repo)], repo, opts))
                assert status.pop("last_updated")
                statuses.append(status)
            assert metadata[0] == metadata[1] and metadata[0]["svn_branch"] == repository.name, metadata
            assert statuses[0] == statuses[1] and statuses[0]["vcs"] == "svn", statuses
            for key, expected in snapshots[0].items():
                actual = snapshots[1][key]
                assert expected == actual, (
                    phase,
                    key,
                    (expected - actual).most_common(2),
                    (actual - expected).most_common(2),
                )
            assert outputs[0].splitlines()[0] == outputs[1].splitlines()[0], (phase, outputs)
            indexed = {json.loads(v)[0] for v in snapshots[0]["files"]}
            assert "unversioned.py" not in indexed
            assert ("later.py" in indexed) == (
                phase in ["range-update", "scheduled-move", "renamed", "no-op"]
            )
            for rev in (None, "1:2") if phase not in ["full", "no-op"] else (None,):
                left, right = (review(commands, repo, opts, rev) for opts in envs)
                assert left == right, (phase, rev, left, right)
            print(
                f"{phase}: {len(indexed)} files, {snapshots[0]['edges'].total()} edges and matching SVN change reports",
                flush=True,
            )


if __name__ == "__main__":
    main()
