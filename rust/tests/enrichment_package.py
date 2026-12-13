"""Compare call enrichment with deferred and immediate postprocessing."""

from collections import Counter
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile

from build_counts import read_build_counts
from differential import git


def check_labels(expected, actual):
    missing = sorted(expected - actual)
    extra = sorted(actual - expected)
    print(f"Package enrichment: {len(expected)} reference, {len(actual)} Rust, "
          f"{len(missing)} missing, {len(extra)} extra", flush=True)
    assert expected, "reference produced no optional enrichment labels"
    assert not missing, ("missing enriched call sites or different resolved targets", missing)
    assert not extra, ("extra enriched call sites or different resolved targets", extra)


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


def call_rows(path):
    with sqlite3.connect(path) as db:
        rows = db.execute(
            "SELECT source_qualified, target_qualified, file_path, line, target_resolution, "
            "confidence_tier, confidence, extra FROM edges WHERE kind='CALLS'"
        )
        return Counter((*row[:-1], json.dumps(json.loads(row[-1] or "{}"), sort_keys=True))
                       for row in rows)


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
        implementations = (
            ("reference", [sys.executable, str(Path(__file__).with_name("python_callback_reference.py"))], ref),
            ("native", [str(native)], env),
        )
        for args in (["build", "--enrich", "--skip-postprocess"], ["postprocess"], ["build", "--enrich"]):
            observations = []
            graphs = []
            resolutions = []
            counts = []
            for label, cmd, settings in implementations:
                data = base / label
                run = subprocess.run(
                    [*cmd, *args, "--repo", str(repo)],
                    cwd=repo, env=settings | {"CRG_DATA_DIR": str(data)},
                    text=True, capture_output=True, timeout=900,
                )
                assert run.returncode == 0, (run.stdout, run.stderr)
                observations.append(labels(data / "graph.db", repo))
                graphs.append(call_rows(data / "graph.db"))
                if args[0] == "build":
                    counts.append(read_build_counts(run.stdout, data / "graph.db"))
                resolutions.append([line for line in run.stderr.splitlines()
                                    if "evidence-backed bare" in line])
            check_labels(*observations)
            if counts:
                _, emitted, stored = counts[0]
                assert emitted > stored, ("package no longer exercises duplicate edges", counts[0])
                assert counts[0] == counts[1], (args, "emitted and stored edge counts", counts)
                print(f"Build reported {emitted} emitted edges and stored {stored}.", flush=True)
            assert resolutions[0] == resolutions[1], (args, resolutions)
            expected, actual = graphs
            missing, extra = expected - actual, actual - expected
            assert not (missing or extra), (args, missing.most_common(5), extra.most_common(5))
            print(f"After {' '.join(args)}, all {actual.total()} stored call rows match, "
                  "including endpoints, resolution, confidence and evidence.", flush=True)
