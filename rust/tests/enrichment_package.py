"""Compare package-scale optional Python resolution and inspect ordered-query differences."""

import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile

from differential import git

# Observed with pinned upstream 7ba9d17 and Jedi 0.20.0. Key exceptions by
# both endpoints and line so a new result cannot replace an old one by count.
ROUTER = "code_review_graph/multi_worktree.py::"
BUILD = "code_review_graph/tools/build.py::"
STORE = "code_review_graph/graph.py::GraphStore."
KNOWN_EXTRAS = {
    (ROUTER + "MultiWorktreeRouter.close", 723, ROUTER + "_Child.stop"),
    (ROUTER + "MultiWorktreeRouter.handle", 594, ROUTER + "_Child.send"),
    (BUILD + "_run_postprocess", 475, STORE + "set_metadata"),
    (BUILD + "_run_postprocess", 479, STORE + "set_metadata"),
    (BUILD + "_run_postprocess", 481, STORE + "shrink_memory"),
    (BUILD + "build_or_update_graph", 792, STORE + "set_metadata"),
    (BUILD + "build_or_update_graph", 798, STORE + "set_metadata"),
    (BUILD + "build_or_update_graph", 807, STORE + "close"),
    (BUILD + "build_or_update_graph", 809, "code_review_graph/locking.py::WriteLock.release"),
}


def check_labels(expected, actual):
    missing = sorted(expected - actual)
    extra = sorted(actual - expected)
    print(f"Package enrichment: {len(expected)} reference, {len(actual)} Rust, "
          f"{len(missing)} missing, {len(extra)} extra", flush=True)
    assert expected, "reference produced no optional enrichment labels"
    assert not missing, ("missing enriched call sites or different resolved targets", missing)
    unexpected = sorted(set(extra) - KNOWN_EXTRAS)
    assert not unexpected, ("unexpected Rust-only enriched calls", unexpected)
    return extra


def labels(path, repo):
    def relative(qn):
        file, symbol = qn.split("::", 1)
        return f"{Path(file).relative_to(repo).as_posix()}::{symbol}"

    with sqlite3.connect(path) as db:
        edges = db.execute(
            "SELECT e.source_qualified,e.line,e.target_qualified,e.target_resolution,n.id "
            "FROM edges e LEFT JOIN nodes n ON n.qualified_name=e.target_qualified "
            "WHERE e.kind='CALLS' AND json_extract(e.extra,'$.call_resolution')='jedi'"
        )
        result = set()
        for source, line, target, resolution, target_id in edges:
            assert target_id is not None and resolution == "direct", (source, line, target)
            result.add((relative(source), line, relative(target)))
        return result


def fresh(repo, extras):
    # Executed in the reference environment so both imports point inside the same checkout.
    from code_review_graph.jedi_resolver import _find_untracked_method_calls
    from code_review_graph.parser import CodeParser
    import code_review_graph
    import jedi

    assert Path(code_review_graph.__file__).resolve().parent == repo / "code_review_graph"
    parser = CodeParser()._get_parser("python")
    project = jedi.Project(
        path=str(repo / "code_review_graph"), added_sys_path=[str(repo)], smart_sys_path=False
    )
    witnesses = []
    for caller, line, target in extras:
        source = repo / caller.split("::", 1)[0]
        data = source.read_bytes()
        tree = parser.parse(data)
        method = target.split("::")[-1].split(".")[-1]
        resolved = []
        for row, col, name, _ in _find_untracked_method_calls(tree.root_node):
            if (row, name) != (line, method):
                continue
            script = jedi.Script(data.decode("utf-8"), path=source, project=project)
            for result in script.goto(row, col)[:1]:
                if result.module_path is None or not result.module_path.is_relative_to(repo):
                    continue
                parent = result.parent()
                symbol = f"{parent.name}.{name}" if parent and parent.type == "class" else name
                resolved.append(f"{result.module_path.relative_to(repo)}::{symbol}")
        witnesses.append((caller, line, target, resolved))
    return witnesses


def compare_package(upstream, native, env, reference):
    with tempfile.TemporaryDirectory(prefix="crg-enriched-source-") as tmp:
        base = Path(tmp).resolve()
        repo = base / "repo"
        shutil.copytree(
            upstream / "code_review_graph", repo / "code_review_graph",
            ignore=shutil.ignore_patterns("__pycache__", "*.pyc", ".DS_Store"),
        )
        git(repo, "init", "-q")
        ref = reference | {"PYTHONPATH": os.pathsep.join([str(repo), reference["PYTHONPATH"]])}
        observations = []
        for label, cmd, settings in (
            ("reference", [sys.executable, "-m", "code_review_graph"], ref),
            ("native", [str(native)], env),
        ):
            data = base / label
            run = subprocess.run(
                [*cmd, "build", "--enrich", "--skip-postprocess", "--repo", str(repo)],
                cwd=repo, env=settings | {"CRG_DATA_DIR": str(data)},
                text=True, capture_output=True, timeout=900,
            )
            assert run.returncode == 0, (run.stdout, run.stderr)
            observations.append(labels(data / "graph.db", repo))
        extra = check_labels(*observations)
        if extra:
            output = subprocess.run(
                [sys.executable, "-B", str(Path(__file__).resolve()), str(repo)],
                cwd=repo, env=ref, input=json.dumps(extra), text=True, capture_output=True, timeout=300,
            )
            assert output.returncode == 0, output.stderr
            for caller, line, target, direct in json.loads(output.stdout):
                print(f"  extra {caller}:{line} -> {target}; fresh Jedi: {direct}")


if __name__ == "__main__":
    print(json.dumps(fresh(Path(sys.argv[1]).resolve(), json.load(sys.stdin))))
