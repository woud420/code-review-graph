"""Compare the two servers building fresh databases, including measured-time contracts."""
import argparse
from datetime import datetime
import json
import math
import os
from pathlib import Path
import shutil
import sqlite3
import sys
import tempfile

from differential import new_repo, git
from mcp_contract import WireClient
from public_parity import FILES, pinned_reference


REPEATED_CALLS = """class Left:
    def run(self): pass

    @property
    def score(self): return 1

    def read(self): return self.score, self.score

class Right:
    def run(self): pass

def regular(a: Left):
    a.run(), a.run(), a.run()

def test_repeat(a: Left):
    a.run(), a.run()

def test_distinct(a: Left, b: Right):
    a.run(), b.run()
"""


def setup_build_repo(root):
    new_repo(root, FILES | {"repeated.py": REPEATED_CALLS})


def stored_counts(db, repo):
    fixture = str(repo / "repeated.py")
    calls = db.execute(
        "SELECT kind,source_qualified,target_qualified,json_extract(extra,'$.python_property_read') FROM edges "
        "WHERE file_path=? AND kind IN ('CALLS','TESTED_BY')", (fixture,),
    ).fetchall()
    expected = [
        ("CALLS", "Left.read", "Left.score", 1),
        ("CALLS", "regular", "Left.run", None),
        ("CALLS", "test_repeat", "Left.run", None),
        ("TESTED_BY", "Left.run", "test_repeat", None),
        ("CALLS", "test_distinct", "Left.run", None),
        ("CALLS", "test_distinct", "Right.run", None),
        ("TESTED_BY", "Left.run", "test_distinct", None),
        ("TESTED_BY", "Right.run", "test_distinct", None),
    ]
    assert sorted(calls) == sorted((kind, f"{fixture}::{source}", f"{fixture}::{target}", prop)
                                   for kind, source, target, prop in expected), calls
    return db.execute("SELECT count(*),sum(file_path=?) FROM edges", (fixture,)).fetchone()


def stored_flows(db, repo):
    paths = {}
    for flow_id, entry, member in db.execute(
        "SELECT f.id,e.qualified_name,n.qualified_name FROM flows f "
        "LEFT JOIN nodes e ON e.id=f.entry_point_id JOIN json_each(f.path_json) j "
        "LEFT JOIN nodes n ON n.id=j.value ORDER BY f.id,j.key"
    ):
        assert entry and member, ("flow points to a removed node", flow_id, entry, member)
        entry = entry.removeprefix(f"{repo}/")
        old_id, path = paths.setdefault(entry, (flow_id, []))
        assert old_id == flow_id, ("duplicate flow", entry, old_id, flow_id)
        path.append(member.removeprefix(f"{repo}/"))
    return paths


def run(server, repo, env):
    client = WireClient(server+["serve","--repo",str(repo)],repo,env)
    results={}
    try:
        client.call("initialize", {"protocolVersion":"2025-11-25","capabilities":{},
                                  "clientInfo":{"name":"build-parity","version":"1"}})
        client.send({"method":"notifications/initialized"})
        for name, args in [("raw build",{"full_rebuild":True,"postprocess":"none"}),
                           ("raw no-op",{"postprocess":"none"}),("full build",{"full_rebuild":True}),
                           ("minimal no-op",{}),("repeated edit",{"postprocess":"full"}),
                           ("repeated no-op",{"postprocess":"minimal"}),
                           ("no-flow file",{}),("delete flows",{}),
                           ("changed",{"postprocess":"minimal"}),
                           ("deferred C# bind",{"postprocess":"minimal"}),
                           ("retrace C# flows",{}),("clean C# no-op",{})]:
            if name == "repeated edit":
                (repo / "repeated.py").write_text(REPEATED_CALLS.replace(
                    "return self.score, self.score", "return self.score, self.score, self.score"))
                git(repo, "commit", "-qam", "read property three times")
            if name == "no-flow file":
                (repo / "leaf.py").write_text("def leaf(): return 1\n")
                git(repo, "add", "leaf.py")
                git(repo, "commit", "-qm", "add leaf")
            if name == "delete flows":
                git(repo, "rm", "-q", "repeated.py")
                git(repo, "commit", "-qm", "delete flow entry points")
            if name=="changed":
                (repo/"lib.ts").write_text(FILES["lib.ts"].replace("target","renamed"))
                git(repo,"commit","-qam","rename")
            if name == "deferred C# bind":
                (repo / "Deferred.cs").write_text("class Deferred { void Start() { End(); } void End() {} }\n")
                git(repo, "add", "Deferred.cs")
                git(repo, "commit", "-qm", "add scoped C# call")
            answer=client.call("tools/call",{"name":"build_or_update_graph_tool","arguments":args})["response"]["result"]
            if answer.get("isError") or "structuredContent" not in answer:
                raise AssertionError(f"{name}: {answer}")
            value=answer["structuredContent"]
            assert json.loads(answer["content"][0]["text"])==value
            timing=value.get("postprocess_timing",{})
            for field,duration in timing.items():
                assert isinstance(duration,(float,int)) and math.isfinite(duration) and duration>=0
                timing[field]="measured duration"
            graph=value["_graph"]
            datetime.fromisoformat(graph["updated_at"])
            assert graph["age_seconds"]>=0
            with sqlite3.connect(repo/".code-review-graph/graph.db") as db:
                assert graph["updated_at"]==db.execute("SELECT value FROM metadata WHERE key='last_updated'").fetchone()[0]
                if args.get("full_rebuild"):
                    baseline = stored_counts(db, repo)
                    # Two regular calls, one property read and both sides of the test call repeat.
                    assert value["total_edges"] == baseline[0] + 5, (value["total_edges"], baseline)
                    if name == "full build":
                        first_flows = stored_flows(db, repo)
                        assert {qn: path for qn, (_, path) in first_flows.items()} == {
                            "client.ts::caller": ["client.ts::caller", "lib.ts::target"],
                            "repeated.py::Left.read": ["repeated.py::Left.read", "repeated.py::Left.score"],
                            "repeated.py::regular": ["repeated.py::regular", "repeated.py::Left.run"],
                        }, first_flows
                elif name in ("repeated edit", "repeated no-op"):
                    assert stored_counts(db, repo) == baseline
                    if name == "repeated edit":
                        assert value["files_updated"] == 1 and value["changed_files"] == ["repeated.py"], value
                        assert value["total_edges"] == baseline[1] + 6, (value["total_edges"], baseline)
                        edited_flows = stored_flows(db, repo)
                        assert value["flows_detected"] == 2, value
                        assert {qn: path for qn, (_, path) in edited_flows.items()} == {
                            qn: path for qn, (_, path) in first_flows.items()
                        }, edited_flows
                        assert edited_flows["client.ts::caller"] == first_flows["client.ts::caller"]
                        print(f"{Path(server[0]).name} re-traced {value['flows_detected']} of "
                              f"{len(edited_flows)} stored flows after the property edit. "
                              "The unrelated flow kept its ID and path.",
                              flush=True)
                    else:
                        assert value["files_updated"] == value["total_edges"] == 0, value
                        assert stored_flows(db, repo) == edited_flows
                elif name == "no-flow file":
                    assert value["flows_detected"] == 0 and stored_flows(db, repo) == edited_flows
                elif name == "delete flows":
                    assert value["flows_detected"] == 0
                    assert stored_flows(db, repo) == {"client.ts::caller": edited_flows["client.ts::caller"]}
                elif name in ("deferred C# bind", "retrace C# flows", "clean C# no-op"):
                    dirty = db.execute("SELECT value FROM metadata WHERE key='csharp_flows_dirty'").fetchone()
                    if name == "deferred C# bind":
                        assert dirty == ("1",) and "flows_detected" not in value, value
                    elif name == "retrace C# flows":
                        csharp_flows = stored_flows(db, repo)
                        assert dirty is None and value["files_updated"] == 0
                        assert value["postprocess_level"] == "full" and value["flows_detected"] == len(csharp_flows)
                        assert csharp_flows["Deferred.cs::Deferred.Start"][1] == [
                            "Deferred.cs::Deferred.Start", "Deferred.cs::Deferred.End"]
                    else:
                        assert dirty is None and value["postprocess_level"] == "minimal"
                        assert "flows_detected" not in value and stored_flows(db, repo) == csharp_flows
            graph["updated_at"]="verified database write time"
            graph["age_seconds"]="measured age"
            results[name]=value
    finally:
        client.close()
    return results


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream",type=Path,required=True)
    parser.add_argument("--binary",type=Path,required=True)
    args=parser.parse_args()
    os.environ.update(GIT_AUTHOR_DATE="2000-01-01T00:00:00Z",GIT_COMMITTER_DATE="2000-01-01T00:00:00Z",GIT_CONFIG_GLOBAL=os.devnull,GIT_CONFIG_NOSYSTEM="1")
    source=args.upstream.resolve()
    pinned_reference(source)
    with tempfile.TemporaryDirectory(prefix="crg-build-tool-") as tmp:
        tmp=Path(tmp).resolve()
        root=tmp/"fixture"
        setup_build_repo(root)
        shutil.copytree(root,tmp/"pristine")
        env={k:v for k,v in os.environ.items() if not k.startswith(("CRG_","PYTHON"))}
        env.update(CRG_SERIAL_PARSE="1",CRG_HOME=str(tmp/"registry"),PYTHONDONTWRITEBYTECODE="1",
                   GIT_AUTHOR_DATE="2000-01-01T00:00:00Z",GIT_COMMITTER_DATE="2000-01-01T00:00:00Z")
        expected=run([sys.executable,"-m","code_review_graph"],root,dict(env,PYTHONPATH=str(source)))
        shutil.rmtree(root)
        shutil.copytree(tmp/"pristine", root)
        actual=run([str(args.binary.resolve())],root,env)
        for case in expected:
            wanted,got=expected[case],actual[case]
            if wanted!=got:
                delta={k:(wanted.get(k),got.get(k)) for k in wanted.keys()|got.keys() if k not in wanted or k not in got or got[k]!=wanted[k]}
                raise AssertionError(f"{case}: {delta}")
    print(f"{len(expected)} real MCP builds, updates and no-ops matched; durations and write times validated separately")
if __name__=="__main__":
    main()
