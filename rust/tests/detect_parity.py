"""Compare full CLI reports and MCP wire responses before and after edits/deletions."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile

from proposal_reference import proposal_reference

from differential import git, new_repo
from mcp_contract import WireClient
from public_parity import pinned_reference, run


def calls(prefix, repo, env, cases):
    client = WireClient([*prefix, "serve", "--repo", str(repo)], repo, env)
    try:
        client.call("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                   "clientInfo": {"name": "change-oracle", "version": "1"}})
        client.send({"method": "notifications/initialized"})
        return [client.call("tools/call", {"name": tool, "arguments": args}) for tool, args in cases]
    finally:
        client.close()


def compare_brief_sites(root, implementations):
    repo = root / "ranked-callers"
    new_repo(repo, {
        "service.py": (
            "def dispatch():\n    return 1\n\n"
            "def zebra(): return dispatch()\n"
            "def middle(): return dispatch()\n"
            "def alpha(): return dispatch()\n"
        ),
        "test_service.py": (
            "from service import dispatch\n\n"
            "def test_zebra(): assert dispatch()\n"
            "def test_middle(): assert dispatch()\n"
            "def test_alpha(): assert dispatch()\n"
        ),
    })
    graph = repo / "service.py"
    sides = [(cmd, dict(env, CRG_HOME=str(root / f"home-{i}"),
                        CRG_DATA_DIR=str(root / f"index-{i}"))) for i, (cmd, env) in enumerate(implementations)]
    for command, env in sides:
        build = run(command + ["build"], repo, env)
        assert build["exit"] == 0, build
    graph.write_text(graph.read_text().replace("return 1", "return 2"))
    git(repo, "add", "service.py")
    git(repo, "commit", "-qm", "Change the returned value")
    for command, env in sides:
        update = run(command + ["update"], repo, env)
        assert update["exit"] == 0, update
    reports = [run(command + ["detect-changes", "--brief"], repo, env) for command, env in sides]
    assert reports[0]["exit"] == 0, reports[0]
    assert "called by zebra, middle and 1 more" in reports[0]["stdout"], reports[0]
    assert "tested by test_zebra, test_middle and 1 more" in reports[0]["stdout"], reports[0]
    assert reports[0] == reports[1], reports
    command, env = sides[1]
    # Legacy native indexes ordered calls by caller and target instead of parse order.
    with sqlite3.connect(Path(env["CRG_DATA_DIR"]) / "graph.db") as db:
        version, = db.execute("SELECT value FROM metadata WHERE key='rust_index_version'").fetchone()
        previous = {"23": "11", "24": "12"}[version]
        db.execute("UPDATE metadata SET value=? WHERE key='rust_index_version'", (previous,))
        db.execute("UPDATE edges SET id=(SELECT max(id)+1 FROM edges) "
                   "WHERE kind='CALLS' AND source_qualified LIKE '%::zebra' AND target_qualified LIKE '%::dispatch'")
        db.execute("UPDATE edges SET id=(SELECT max(id)+1 FROM edges) "
                   "WHERE kind='TESTED_BY' AND target_qualified LIKE '%::test_zebra' AND source_qualified LIKE '%::dispatch'")
    read_only = run(command + ["detect-changes", "--brief"], repo, env)
    assert read_only["exit"] == 0 and read_only != reports[0], read_only
    with sqlite3.connect(Path(env["CRG_DATA_DIR"]) / "graph.db") as db:
        assert db.execute("SELECT value FROM metadata WHERE key='rust_index_version'").fetchone() == (previous,)
    update = run(command + ["update"], repo, env)
    assert update["exit"] == 0 and "Full rebuild" in update["stdout"], update
    assert run(command + ["detect-changes", "--brief"], repo, env) == reports[0]
    noop = run(command + ["update"], repo, env)
    assert noop["exit"] == 0 and "0 files updated" in noop["stdout"], noop
    print("Independent indexes preserve within-file caller and test order; an old native index upgrades once")


def compare_external_graph(repo, py, ref_env, rust, env):
    graph = repo / ".code-review-graph"
    external = repo.parent / "external graph"
    empty = repo.parent / "empty"
    empty.mkdir()
    home = repo.parent / "read-only-home"
    unused = repo.parent / "unused"
    args = ["detect-changes", "--repo", str(repo), "--base", "HEAD"]
    graph.rename(external)
    try:
        db = external / "graph.db"
        before = db.read_bytes()
        expected = run(py + args, repo, dict(ref_env, CRG_DATA_DIR=str(external)))
        assert expected["exit"] == 0 and json.loads(expected["stdout"])["changed_functions"], expected
        options = dict(env, CRG_HOME=str(home), CRG_DATA_DIR=str(unused))
        actual = run(rust + args + ["--data-dir", str(external)], repo, options)
        assert actual == expected, (expected, actual)
        missing = run(rust + args + ["--data-dir", str(empty)], repo,
                      dict(options, CRG_DATA_DIR=str(external)))
        assert missing["exit"] == 1 and str(empty / "graph.db") in missing["stderr"], missing
        assert not list(empty.iterdir()) and not graph.exists() and not unused.exists()
        assert not (home / "registry.json").exists() and db.read_bytes() == before
    finally:
        external.rename(graph)
    print("Explicit detect-changes graph matched the external reference and left registry and graph unchanged")


def compare(root, binary, source):
    pinned_reference(source)
    source = proposal_reference(source, root, 1249)
    repo = root / "repo"
    repo.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PYTHON", "CRG_", "FASTMCP_"))}
    env.update(CRG_HOME=str(root / "registry"), NO_COLOR="1", TZ="UTC",
               GIT_AUTHOR_NAME="Fixture", GIT_AUTHOR_EMAIL="fixture@example.invalid",
               GIT_COMMITTER_NAME="Fixture", GIT_COMMITTER_EMAIL="fixture@example.invalid")
    ref_env = dict(env, PYTHONPATH=str(source), PYTHONDONTWRITEBYTECODE="1")
    py = [sys.executable, "-m", "code_review_graph"]
    rust = [str(binary)]

    def checked(command, environ=env):
        result = run(command, repo, environ)
        assert result["exit"] == 0, (command, result)
        return result

    def build():
        checked([*py, "build", "--repo", str(repo)], ref_env)
        with sqlite3.connect(repo / ".code-review-graph/graph.db") as db:
            db.execute("UPDATE metadata SET value='2099-01-01T00:00:00+00:00' WHERE key='last_updated'")
        db.close()

    def compare_calls(cases):
        expected, actual = calls(py, repo, ref_env, cases), calls(rust, repo, env, cases)
        for (name, args), left, right in zip(cases, expected, actual, strict=True):
            assert left == right, (name, args, left, right)
        return [v["response"]["result"]["structuredContent"] for v in expected]

    checked(["git", "init", "-q"])
    edited = repo / "lib.py"
    edited.write_text("def outer():\n    return helper()\n\ndef helper():\n    return 2\n\n"
                      "def obsolete():\n    return 5\n", encoding="utf-8")
    (repo / "client.py").write_text("from lib import outer, obsolete\n\n"
                                     "def consumer():\n    return outer() + obsolete()\n", encoding="utf-8")
    (repo / ".gitignore").write_text(".code-review-graph/\n", encoding="utf-8")
    checked(["git", "add", "."])
    checked(["git", "commit", "-qm", "original code"])
    (repo / "notes.txt").write_text("notes\n", encoding="utf-8")
    checked(["git", "add", "."])
    checked(["git", "commit", "-qm", "notes"])
    minimal = "get_minimal_context_tool"
    missing, = compare_calls([(minimal, {"task": "onboard"})])
    assert missing["reason"] == "missing_graph", missing
    build()
    cli_count, wire_count = 0, 1
    for phase in ("clean", "edited", "deleted"):
        if phase == "edited":
            edited.write_text(edited.read_text().replace("return 2", "return 3"))
        elif phase == "deleted":
            edited.write_text(edited.read_text().replace("return 3", "return 2").replace("\ndef obsolete():\n    return 5\n", ""))
            build()
        for flags in ([], ["--churn"], ["--brief"], ["--details", "all"]):
            args = ["detect-changes", "--repo", str(repo), "--base", "HEAD", *flags]
            want, got = run(py + args, repo, ref_env), run(rust + args, repo, env)
            assert want == got, (phase, flags, want, got)
            cli_count += 1
        cases = [("detect_changes_tool", {"changed_files": ["lib.py"], "base": "HEAD", **opts})
                 for opts in ({"max_results": 1}, {"include_source": True}, {"detail_level": "minimal"})]
        cases.append(("detect_changes_tool", {"changed_files": []}))
        cases.extend((minimal, {"base": "HEAD", "task": task, "changed_files": ["lib.py"]})
                     for task in ("review", "debug", "refactor", "architecture", "other"))
        results = compare_calls(cases)
        wire_count += len(cases)
        if phase == "edited":
            compare_external_graph(repo, py, ref_env, rust, env)
        if phase == "deleted":
            removed = results[0]["removed_symbols"]
            assert any(r["name"] == "obsolete" and r["used_by_total"] for r in removed), removed
    print(f"{cli_count} change CLI and {wire_count} MCP wire comparisons matched")
    compare_brief_sites(root, [(py, ref_env), (rust, env)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--upstream", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="change-parity-") as tmp:
        compare(Path(tmp).resolve(), args.binary.resolve(), args.upstream.resolve())
