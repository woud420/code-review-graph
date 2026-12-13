"""Exercise overload and binding identity through the public index, CLI and MCP."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from canonical_parity import read_graph
from differential import git, new_repo, verify_source
from language_resolution_parity import check_queries
from proposal_reference import proposal_reference


def index(repo, env, command, action, *, unchanged=False):
    output = subprocess.check_output(
        [*command, action, "--repo", str(repo)], cwd=repo, env=env, text=True, timeout=60
    )
    if unchanged:
        assert "Incremental: 0 files updated" in output, output
    return read_graph(Path(env["CRG_DATA_DIR"]) / "graph.db", repo)


def match(stage, reference, native):
    for key, expected in reference.items():
        actual = native[key]
        assert expected == actual, (stage, key, (expected - actual).most_common(3),
                                    (actual - expected).most_common(3))
    print(f"{stage}: all {len(reference)} graph projections matched")


def edit(path, text, stage):
    path.write_text(text, encoding="utf-8")
    git(path.parent, "commit", "-qam", stage)


def overloads(base, env, source, binary, header, methods):
    repo = base / "repo"
    base.mkdir()
    path = repo / "Point.java"
    first, second = methods
    native = dict(env, CRG_DATA_DIR=str(base / "native"))
    oracle = dict(env, CRG_DATA_DIR=str(base / "python"), PYTHONPATH=str(source))
    stages = ("build", "reorder", "remove", "restore", "inline")
    for stage in stages:
        body = [second] if stage == "remove" else [second, first]
        if stage == "build":
            body.reverse()
        separator = " " if stage == "inline" else "\n"
        text = separator.join([header, *body, "}"]) + "\n"
        action = "build" if stage == "build" else "update"
        if action == "build":
            new_repo(repo, {path.name: text})
        else:
            edit(path, text, stage)
        actual = index(repo, native, [binary], action)
        reference = index(repo, oracle, [sys.executable, "-m", "code_review_graph"], action)
        # The Python parser uses line numbers to infer owners and collapses inline overloads.
        if stage == "inline":
            adopted = dict(env, CRG_DATA_DIR=oracle["CRG_DATA_DIR"])
            match(f"{base.name}/adopt-inline", actual, index(repo, adopted, [binary], "update"))
            index(repo, adopted, [binary], "update", unchanged=True)
        else:
            match(f"{base.name}/{stage}", reference, actual)
        functions = {params: name for kind, _, name, _, params, *_ in
                     map(json.loads, actual["declarations"].elements()) if kind == "Function"}
        if stage == "build":
            original = functions
            assert len(set(original.values())) == 2 and "()" in original, original
        expected = {"()": original["()"]} if stage == "remove" else original
        assert functions == expected, (stage, functions, expected)
        edges = list(map(json.loads, actual["edges"].elements()))
        owners = sorted(dst for kind, src, dst, *_ in edges
                        if kind == "CONTAINS" and src == "Point.java::Point")
        assert owners == sorted(expected.values()), (stage, edges)
        calls = {name: "zero" if params == "()" else "validate" for params, name in expected.items()}
        assert sorted((s, t) for k, s, t, *_ in edges if k == "CALLS") == sorted(calls.items()), edges
        check_queries(binary, repo, native, {("callees_of", name): [callee] for name, callee in calls.items()})
    return stages


SHADOW = """pub fn execute() -> i32 { 1 }
pub fn direct() -> i32 { execute() }
pub fn via_arg(execute: impl Fn(i32) -> i32) -> i32 { execute(2) }
pub fn nested() -> i32 {
    let before = execute();
    { let execute = |n: i32| n; execute(3); }
    before + execute()
}
#[test]
fn test_local() { let execute = |n: i32| n; execute(4); }
#[test]
fn test_direct() { execute(); }
"""


def shadowing(base, env, source, binary):
    repo = base / "repo"
    path = repo / "lib.rs"
    new_repo(repo, {path.name: SHADOW})
    live = dict(env, CRG_DATA_DIR=str(base / "live"))
    index(repo, dict(live, PYTHONPATH=str(source)), [sys.executable, "-m", "code_review_graph"], "build")
    stages = ("adopt", "unshadow", "restore")
    for stage in stages:
        text = SHADOW
        if stage == "unshadow":
            text = text.replace("let execute = |n: i32| n; execute(4);", "execute();")
        if stage != "adopt":
            edit(path, text, stage)
        # Different arities make accidental binding to the free function a compiler error.
        subprocess.run(["rustc", "--edition=2021", "--test", "--emit=metadata", "--out-dir",
                        str(base), str(path)], check=True, timeout=60)
        current = index(repo, live, [binary], "update")
        fresh = index(repo, dict(env, CRG_DATA_DIR=str(base / stage)), [binary], "build")
        match(f"rust/{stage}", fresh, current)
        calls = [row for row in map(json.loads, current["edge_attributes"].elements()) if row[0] == "CALLS"]
        tests = ["lib.rs::test_direct"]
        local = ["lib.rs::nested", "lib.rs::via_arg"]
        if stage == "unshadow":
            tests.append("lib.rs::test_local")
        else:
            local.append("lib.rs::test_local")
        direct = ["lib.rs::direct", "lib.rs::nested", "lib.rs::nested", *tests]
        assert sorted(src for _, src, dst, *_, resolution, _ in calls
                      if dst == "lib.rs::execute" and resolution == "direct") == direct, calls
        assert sorted(src for _, src, dst, *_, resolution, extra in calls
                      if dst == "execute" and resolution == "unresolved"
                      and extra.get("receiver_binding") == "local") == sorted(local), calls
        assert len(calls) == len(direct) + len(local), calls
        check_queries(binary, repo, live, {
            ("callers_of", "execute"): sorted(direct),
            ("tests_for", "execute"): tests,
        })
        match(f"rust/{stage}/repeat", current, index(repo, live, [binary], "update", unchanged=True))
    return stages


def check(base, source, binary):
    verify_source(source)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CRG_", "PYTHON", "FASTMCP_"))}
    env.update(CRG_HOME=str(base / "home"), PYTHONDONTWRITEBYTECODE="1", PYTHONHASHSEED="0")
    return {
        "java_methods": overloads(base / "methods", env, source, binary, "class Point {", (
            "void check(int x) { validate(x); }", "void check() { zero(); }")),
        "java_constructors": overloads(base / "records", env, proposal_reference(source, base, 1247),
                                      binary, "public record Point(int x) {", (
            "public Point { validate(x); }", "public Point() { this(zero()); }")),
        "rust_closures": shadowing(base, env, source, binary),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="crg-symbols-") as tmp:
        report = check(Path(tmp).resolve(), args.upstream.resolve(), str(args.binary.resolve()))
    if args.report:
        args.report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
