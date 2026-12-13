"""Review an actual merged edit against independently built native and Python indexes."""
import argparse
from collections import defaultdict
from datetime import datetime
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile

from canonical_parity import read_graph
from differential import git, new_repo, verify_source
from mcp_contract import WireClient
from public_parity import run


GRAPH = "code_review_graph/graph.py"
TESTS = (
    "test_upgrade_path", "test_changes", "test_incremental", "test_review_branch_scope",
    "test_review_risk_budget", "test_detect_changes_brief_priorities", "test_pure_deletion_review",
)


def fixture(repo, upstream):
    paths = [*sorted((upstream / "code_review_graph").rglob("*.py")),
             *(upstream / "tests" / f"{test}.py" for test in TESTS)]
    files = {p.relative_to(upstream).as_posix(): p.read_text(encoding="utf-8") for p in paths}
    merged = files[GRAPH]
    # Reconstruct the two changed hunks in b891b6a from the pinned, shallow checkout.
    for added in ("                candidates = sorted(candidates)\n",
                  "                # Sorted so the stored list does not depend on file order.\n"
                  "                resolution_candidates = sorted(resolution_candidates)\n"):
        assert files[GRAPH].count(added) == 1, added
        files[GRAPH] = files[GRAPH].replace(added, "")
    new_repo(repo, files)
    return merged


def request(server, name, **args):
    response = server.call("tools/call", {"name": name, "arguments": args})["response"]["result"]
    assert not response.get("isError"), response
    body = response["structuredContent"]
    assert json.loads(response["content"][0]["text"]) == body
    return body


def equal_graph(repo, databases):
    graphs = [read_graph(db, repo) for db in databases]
    for group, expected in graphs[0].items():
        actual = graphs[1][group]
        assert expected == actual, (group, (expected - actual).most_common(2), (actual - expected).most_common(2))


def ranked_sites(repo, database):
    graph_store = f"{repo / GRAPH}::GraphStore"
    by_file = defaultdict(list)
    with sqlite3.connect(database) as db:
        for kind, file, src, tgt, line in db.execute(
            "SELECT kind,file_path,source_qualified,target_qualified,line FROM edges "
            "WHERE (kind='CALLS' AND target_qualified=?) OR (kind='TESTED_BY' AND source_qualified=?) "
            "ORDER BY id", (graph_store, graph_store)
        ):
            by_file[kind, file].append((src if kind == "CALLS" else tgt, line))
    return by_file


def compare_build(servers, full):
    reports = [request(server, "build_or_update_graph_tool", full_rebuild=full) for server in servers]
    fields = ("files_parsed" if full else "files_updated", "total_nodes", "total_edges", "python_resolution")
    expected = [reports[0][k] for k in fields]
    assert [reports[1][k] for k in fields] == expected, reports
    assert expected[:3] == ([102, 3061, 30851] if full else [67, 2452, 26183]), expected
    assert expected[3]["imports_updated"] == (688 if full else 501), expected
    if not full:
        assert reports[0]["changed_files"] == reports[1]["changed_files"] == [GRAPH]
        # The upstream incremental parser forms this list from a Python set.
        deps = [sorted(r["dependent_files"]) for r in reports]
        assert deps[0] == deps[1] and len(deps[0]) == 66, deps
    print(f"{'full' if full else 'update'} files, nodes, emitted edges, import decisions: {expected}")


def compare_review(servers, repo, commands, databases):
    reports = [request(s, "get_review_context_tool", base="HEAD~1") for s in servers]
    assert reports[0]["risk"] == reports[1]["risk"] == "high"
    assert reports[0]["summary"] == reports[1]["summary"]
    expected, actual = [r["context"] for r in reports]
    for k in ("changed_files", "file_risk", "source_regions", "source_snippets", "review_guidance", "truncated"):
        assert expected[k] == actual[k], k
    impact = [request(s, "get_impact_radius_tool", base="HEAD~1", detail_level="compact", max_files=200)
              for s in servers]
    assert impact[0]["impacted_files"] == impact[1]["impacted_files"]
    assert len(impact[0]["impacted_files"]) == impact[0]["impacted_file_count"] == 66
    all_impacted = {str(repo / f) for f in impact[0]["impacted_files"]}
    for c in (expected, actual):
        assert c["changed_files_total"] == 1 and c["impacted_files_total"] == 66
        # Which 25 paths appear varies across upstream processes over the same database.
        assert len(set(c["impacted_files"])) == len(c["impacted_files"]) == 25
        assert set(c["impacted_files"]) <= all_impacted
        graph = c["graph"]
        for key, total in (("changed_nodes", 197), ("impacted_nodes", 442), ("edges", 2857)):
            assert (len(graph[key]), graph[f"{key}_total"]) == (100, total), (key, graph[f"{key}_total"])

    rankings = [ranked_sites(repo, db) for db in databases]
    assert rankings[0] == rankings[1], "caller/test order within a source file"
    assert sum(len(rows) for (kind, _), rows in rankings[0].items() if kind == "CALLS") == 87
    assert sum(len(rows) for (kind, _), rows in rankings[0].items() if kind == "TESTED_BY") == 63

    statuses = []
    for command, env in commands:
        status = run(command + ["status", "--json"], repo, env)
        assert status["exit"] == 0, status
        data = json.loads(status["stdout"])
        datetime.fromisoformat(data.pop("last_updated"))
        statuses.append(data)
    assert statuses[0] == statuses[1] and statuses[0]["edges"] == 30494, statuses
    minimal = [request(s, "detect_changes_tool", base="HEAD~1", detail_level="minimal") for s in servers]
    for result in minimal:
        graph = result["_graph"]
        datetime.fromisoformat(graph.pop("updated_at"))
        assert graph.pop("age_seconds") >= 0
    assert minimal[0] == minimal[1], minimal
    projected = [request(s, "detect_changes_tool", base="HEAD~1", max_flows=2) for s in servers]
    expected, actual = projected
    assert expected["affected_flows_total"] == 65 and len(expected["affected_flows"]) == 2
    assert expected["truncated"] and "2 of 65 flow(s) shown" in expected["summary"]
    for key in ("affected_flows", "affected_flows_total", "summary", "truncated", "context_savings"):
        assert expected[key] == actual[key], (key, expected[key], actual[key])
    print("Stored 30,494 edges; default context showed 100/197 changed nodes, 100/442 impacted nodes, 100/2,857 edges.")


def compare(base, upstream, binary):
    verify_source(upstream)
    repo = base / "source"
    merged = fixture(repo, upstream)
    environment = {k: v for k, v in os.environ.items() if not k.startswith(("CRG_", "PYTHON", "FASTMCP_"))}
    environment.update(PYTHONDONTWRITEBYTECODE="1", PYTHONHASHSEED="0", NO_COLOR="1")
    commands, servers, databases = [], [], []
    try:
        oracle = Path(__file__).with_name("python_callback_reference.py")
        for side, command in (("python", [sys.executable, "-P", str(oracle)]), ("native", [str(binary)])):
            data = base / side / "data"
            env = dict(environment, CRG_HOME=str(base / side / "home"), CRG_DATA_DIR=str(data))
            if side == "python":
                env["PYTHONPATH"] = str(upstream)
            commands.append((command, env))
            databases.append(data / "graph.db")
            server = WireClient(command + ["serve", "--repo", str(repo)], repo, env, timeout=180)
            servers.append(server)
            server.call("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                       "clientInfo": {"name": "package-review", "version": "1"}})
            server.send({"method": "notifications/initialized"})
        compare_build(servers, full=True)
        equal_graph(repo, databases)
        (repo / GRAPH).write_text(merged, encoding="utf-8")
        git(repo, "add", GRAPH)
        git(repo, "commit", "-qm", "Apply the graph.py change from b891b6a")
        compare_build(servers, full=False)
        equal_graph(repo, databases)
        compare_review(servers, repo, commands, databases)
    finally:
        for server in servers:
            server.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="crg-package-review-") as directory:
        compare(Path(directory).resolve(), args.upstream.resolve(), args.binary.resolve())
