"""Compare graph reads on a real Python-built index, including routes and tests."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
from proposal_reference import proposal_reference

from mcp_contract import WireClient
from public_parity import pinned_reference, run


def wire_reports(command, root, env):
    reports = [
        ("get_architecture_overview_tool", {}),
        ("get_hub_nodes_tool", {}), ("get_bridge_nodes_tool", {}),
        ("get_knowledge_gaps_tool", {}), ("get_surprising_connections_tool", {}),
        ("get_affected_flows_tool", {"changed_files": ["go.ts", "lib.py"]}),
    ]
    cases = [(name, dict(args, detail_level=mode))
             for name, args in reports for mode in ("standard", "minimal")]
    cases.append(("get_suggested_questions_tool", {}))
    cases.extend(("refactor_tool", opts) for opts in (
        {"mode": "dead_code"}, {"mode": "dead_code", "detail_level": "minimal", "max_results": 1},
        {"mode": "suggest"}, {"mode": "suggest", "max_results": 1}, {"mode": "invalid"},
    ))
    cases.extend(("traverse_graph_tool", opts) for opts in (
        {"query": "job", "mode": "bfs"}, {"query": "job", "mode": "dfs", "depth": 1},
        {"query": "job", "token_budget": 5}, {"query": "absent"},
    ))
    cases.extend(("get_review_context_tool", opts) for opts in (
        {"changed_files": ["go.ts"]}, {"changed_files": ["lib.py"], "include_source": False},
        {"changed_files": ["lib.py"], "max_lines_per_file": 2, "max_results": 1},
        {"changed_files": ["lib.py", "absent"], "detail_level": "minimal"},
        {"changed_files": ["absent"]}, {"changed_files": []},
    ))
    cases.extend(("cross_repo_search_tool", dict(query="job", **opts)) for opts in (
        {}, {"repos": ["one", "unknown"]}, {"repos": ["unknown"]}, {"max_results": 1},
    ))
    return probe(command, root, env, cases)


def probe(command, root, env, cases):
    client = WireClient(command + ["serve", "--repo", str(root)], root, env)
    try:
        client.call("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                  "clientInfo": {"name": "oracle", "version": "1"}})
        client.send({"method": "notifications/initialized"})
        return [(name, args, client.call("tools/call", {"name": name, "arguments": args}))
                for name, args in cases]
    finally:
        client.close()


def flow_cases(root):
    # Name search stops at 500. Step limits count existing nodes, including repeats.
    with sqlite3.connect(root / ".code-review-graph/graph.db") as db:
        job, = db.execute("SELECT id FROM nodes WHERE name='job' AND kind='Function'").fetchone()
        test, = db.execute("SELECT id FROM nodes WHERE name='test_job'").fetchone()
        db.execute("DELETE FROM flow_memberships")
        db.execute("DELETE FROM flows")
        for i in range(1, 502):
            entry = test if i == 1 else job
            path = [entry, -1, job] if i != 2 else [job] * 401
            db.execute("INSERT INTO flows (id,name,entry_point_id,depth,node_count,file_count,criticality,path_json) "
                       "VALUES (?,?,?,?,?,?,?,?)",
                       (i, f"Étape {i:03}", entry, i % 7, len(path), 1, 0.5, json.dumps(path)))
            db.execute("INSERT INTO flow_memberships VALUES (?,?,?)", (i, job, 0))
    db.close()
    return [
        ("list_flows_tool", {"sort_by": sort, "limit": 2})
        for sort in ("criticality", "name", "depth", "node_count", "file_count")
    ] + [
        ("list_flows_tool", {"kind": "Test", "detail_level": "minimal"}),
        ("list_flows_tool", {"kind": "Class"}),
        ("get_flow_tool", {"flow_name": "éTAPE 500", "max_steps": 1}),
        ("get_flow_tool", {"flow_name": "Étape 501"}),
        ("get_flow_tool", {"flow_id": 501, "flow_name": "001", "include_source": True, "max_source_lines": 1}),
        ("get_affected_flows_tool", {"changed_files": ["lib.py"], "max_flows": 3}),
        ("get_affected_flows_tool", {"changed_files": ["lib.py"], "max_flows": 2, "detail_level": "minimal"}),
    ]


def check(binary, source):
    pinned_reference(source)
    # Merged Python scores the word "query" even in a temporary parent directory.
    with tempfile.TemporaryDirectory(prefix="crg-wire-") as tmp:
        root = Path(tmp).resolve() / "project"
        source = proposal_reference(source, root.parent, 1249)
        (root / "tests").mkdir(parents=True)
        files = {
            "lib.py": "class Base:\n    def action(self):\n        return job()\n\n"
                      "class Child(Base):\n    pass\n\ndef job():\n    return 1\n\n"
                      "def forward():\n    return job()\n",
            "tests/test_code.py": "from lib import job, forward\n\ndef test_job():\n"
                                  "    assert job()\n\ndef test_forward():\n    assert forward()\n",
            "go.ts": "export function service() { return 1; }\n",
            "client.ts": "import {service} from './go';\nexport function client() { return service(); }\n",
        }
        for name, code in files.items():
            (root / name).write_text(code, encoding="utf-8")
        env = {k: v for k, v in os.environ.items() if not k.startswith(("PYTHON", "CRG_", "FASTMCP_"))}
        env.update(CRG_HOME=str(root.parent / "registry"), TZ="UTC", NO_COLOR="1")
        ref_env = dict(env, PYTHONPATH=str(source), PYTHONDONTWRITEBYTECODE="1")
        reference = [sys.executable, "-m", "code_review_graph"]
        build = run(reference + ["build", "--repo", str(root)], root, ref_env)
        assert build["exit"] == 0, build
        with sqlite3.connect(root / ".code-review-graph/graph.db") as db:
            db.execute("UPDATE metadata SET value='2099-01-01T00:00:00+00:00' WHERE key='last_updated'")
        db.close()
        paths = [("client", "service"), ("forward", "job"), ("job", "forward"),
                 ("job", "job"), ("job", "absent"), ("client.ts", "go.ts")]
        cases = [["query", "path_to", a, "--to", b] for a, b in paths]
        cases += [["query", "tests_for", n] for n in ("job", "forward", "Base", "lib.py", "service")]
        cases += [["query", "importers_of", "go.ts"], ["query", "importers_of", "service"],
                  ["query", "inheritors_of", "Base"], ["query", "consumers_of", "some.setting"],
                  ["flows"], ["communities"], ["community", "--id", "1", "--members"]]
        cases.extend(["impact", "--files", changed, "--detail-level", mode, "--max-results", "1"]
                     for changed in ("lib.py", "go.ts", "absent") for mode in ("standard", "minimal", "compact"))
        cases.extend([["refactor", "dead_code", "--kind", "Function"], ["refactor", "suggest"]])
        for case in cases:
            args = [*case, "--repo", str(root)]
            want = run(reference + args, root, ref_env)
            got = run([str(binary), *args], root, env)
            assert want == got, (case, want, got)
            if case == ["refactor", "dead_code", "--kind", "Function"]:
                dead = {n["name"] for n in json.loads(want["stdout"])["dead_code"]}
                assert "client" in dead and "job" not in dead and "service" not in dead, dead
            if case == ["query", "tests_for", "forward"]:
                rows = json.loads(want["stdout"])["results"]
                assert {(n["name"], n["indirect"]) for n in rows} == {("test_forward", False), ("test_job", True)}, rows
            if case == ["query", "path_to", "job", "--to", "forward"]:
                assert json.loads(want["stdout"])["reverse_route_exists"]
        registered = run(reference + ["register", str(root), "--alias", "one"], root, ref_env)
        assert registered["exit"] == 0, registered
        want = wire_reports(reference, root, ref_env)
        got = wire_reports([str(binary)], root, env)
        flows = flow_cases(root)
        reference_flows = probe(reference, root, ref_env, flows)
        for name, args, packet in reference_flows:
            body = packet["response"]["result"]["structuredContent"]
            status = "not_found" if args.get("flow_name") == "Étape 501" else "ok"
            assert body["status"] == status, (name, args, body)
            if args.get("flow_name") == "éTAPE 500":
                assert body["flow"]["id"] == 500
        want.extend(reference_flows)
        got.extend(probe([str(binary)], root, env, flows))
        for (name, args, expected), (_, _, actual) in zip(want, got, strict=True):
            assert expected == actual, (name, args, expected, actual)
        print(f"{len(want)} analysis and multi-repository MCP wire responses matched")
        print(f"{len(cases)} graph query and report subprocess comparisons matched")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--upstream", type=Path, required=True)
    args = parser.parse_args()
    check(args.binary.resolve(), args.upstream.resolve())
