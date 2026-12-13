"""Exercise impact policies that distinguish upstream's two traversal engines."""
import argparse
from contextlib import closing
import os
from pathlib import Path
import sqlite3
import sys
import tempfile

from proposal_reference import proposal_reference

from differential import new_repo, verify_source
from public_parity import run
from query_parity import probe


def fixture(repo, command, env):
    new_repo(repo, {"pkg/lib.py": "def seed(): pass\n",
                    "client.py": "".join(f"def {n}(): pass\n" for n in
                                       ["caller", "indirect", "advised", "test", "unknown"])})
    built = run([*command, "build", "--repo", str(repo), "--skip-postprocess"], repo, env)
    assert built["exit"] == 0, built
    with closing(sqlite3.connect(repo / ".code-review-graph/graph.db")) as db, db:
        db.execute("UPDATE metadata SET value='2099-01-01T00:00:00+00:00' WHERE key='last_updated'")
        qn = dict(db.execute("SELECT name, qualified_name FROM nodes WHERE kind!='File'"))
        qn["package"] = str(repo / "pkg")
        qn["client"] = str(repo / "client.py")
        # Only NetworkX collapses a proven reference and an unresolved call
        # before filtering. Its direct hop keeps the stronger call weight.
        pairs = [
            ("CALLS", "caller", "seed", "unresolved", "{}"),
            ("REFERENCES", "caller", "seed", "direct", "{}"),
            ("CALLS", "unknown", "seed", "unresolved", "{}"),
            ("CALLS", "indirect", "caller", "direct", "{}"),
            ("CALLS", "caller", "indirect", None, "{}"),
            ("TESTED_BY", "seed", "test", None, "{}"),
            ("CALLS", "seed", "advised", "direct", '{"aop_resolved":true}'),
            ("IMPORTS_FROM", "client", "package", None, '{"import_scope":"package"}'),
        ]
        db.executemany("""INSERT INTO edges
            (kind,source_qualified,target_qualified,file_path,line,target_resolution,extra,updated_at)
            VALUES(?,?,?,?,1,?,?,0)""",
            [(kind, qn[src], qn[dst], qn["client"], resolution, extra)
             for kind, src, dst, resolution, extra in pairs])


def reports(command, repo, env):
    cases = [("get_impact_radius_tool", {"changed_files": ["pkg/lib.py"], **opts})
             for opts in ({"resolution": "direct", "max_depth": 5}, {"max_depth": 1},
                          {"max_depth": 3, "max_results": 2}, {"detail_level": "compact"},
                          {"detail_level": "minimal", "max_depth": 1})]
    return [packet["response"]["result"]["structuredContent"]
            for _, _, packet in probe(command, repo, env, cases)]


def check(source, binary):
    verify_source(source)
    with tempfile.TemporaryDirectory(prefix="impact-engines-") as tmp:
        repo = Path(tmp).resolve() / "repo"
        source = proposal_reference(source, repo.parent, 1249)
        env = {k: v for k, v in os.environ.items() if not k.startswith(("PYTHON", "CRG_", "FASTMCP_"))}
        env.update(CRG_HOME=str(repo.parent / "registry"), PYTHONHASHSEED="0")
        reference = [sys.executable, "-B", "-m", "code_review_graph"]
        fixture(repo, reference, dict(env, PYTHONPATH=str(source)))
        for engine in ("networkx", "sql", "unknown"):
            options = dict(env, CRG_BFS_ENGINE=engine)
            want = reports(reference, repo, dict(options, PYTHONPATH=str(source)))
            got = reports([str(binary)], repo, options)
            for expected, actual in zip(want, got, strict=True):
                assert expected == actual, (engine, {k: (expected.get(k), actual.get(k))
                    for k in expected.keys() | actual.keys() if expected.get(k) != actual.get(k)})
            scores = {row["name"]: row["impact_score"] for row in got[0]["impacted_nodes"]}
            assert scores["caller"] == (0.6 if engine == "networkx" else 0.36), scores
            assert scores["advised"] == 0.6 and scores["test"] == 0.42, scores
            assert scores[str(repo / "client.py")] == 0.3 and "unknown" not in scores, scores
    print("SQL, NetworkX-compatible and fallback impact reports matched on direct and mixed edges")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    check(args.upstream.resolve(), args.binary.resolve())
