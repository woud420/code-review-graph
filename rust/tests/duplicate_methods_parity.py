"""Compare stable identities and call sites for same-named object methods."""

import argparse
import ast
from contextlib import closing
import os
from pathlib import Path
import re
import sqlite3
import sys
import tempfile

from differential import git, new_repo, verify_source, write_tree
from public_parity import run


COMMANDS = """function left() { return 1; }
function right() { return 2; }
export const commands = [
  { run() { return left(); } },
  { run() { return right(); } },
  { run() { return right(); } },
];
"""


def methods_fixture(source):
    path = source / "tests/test_typescript_duplicate_method_identity.py"
    for stmt in ast.parse(path.read_text(encoding="utf-8")).body:
        if isinstance(stmt, ast.Assign) and isinstance(stmt.targets[0], ast.Name) and stmt.targets[0].id == "SOURCE":
            return ast.literal_eval(stmt.value)
    raise AssertionError(f"Missing SOURCE in {path}")


def snapshot(database):
    with closing(sqlite3.connect(database)) as db:
        methods = db.execute("""
            SELECT file_path,line_start,line_end,name,qualified_name,kind,language,params
            FROM nodes WHERE name IN ('handle','save','run') ORDER BY file_path,line_start
        """).fetchall()
        edges = db.execute("""
            SELECT kind,source_qualified,target_qualified,line
            FROM edges WHERE kind IN ('CALLS','CONTAINS') ORDER BY 1,2,3,4
        """).fetchall()
    return methods, edges


def seed_caller(database, caller, target):
    # Upstream's storage test starts with a call already resolved to the second method.
    with closing(sqlite3.connect(database)) as db, db:
        db.execute("""
            INSERT INTO edges(kind,source_qualified,target_qualified,file_path,line,updated_at)
            VALUES ('CALLS',?,?,?,2,0)
        """, (f"{caller}::invoke", target, str(caller)))


def identities(root, methods, edges, shift):
    result = {(Path(file).name, start - shift): qualified
              for file, start, _, _, qualified, *_ in methods}
    assert len(methods) == len(result) == 10, methods
    for filename, method, first in (("routes.ts", "handle", 2), ("routes.ts", "save", 6),
                                    ("commands.ts", "run", 4), ("commands.js", "run", 4)):
        base = f"{root / filename}::{method}"
        assert result[filename, first] == base
        second = result[filename, first + 1]
        assert re.fullmatch(re.escape(base) + r":S[0-9a-f]{12}", second), second
        if method == "run":
            assert result[filename, first + 2] == second + ":2"
            for line, target in enumerate(("left", "right", "right"), start=first):
                call = ("CALLS", result[filename, line], f"{root / filename}::{target}", line + shift)
                assert call in edges, (call, edges)
    return result


def check(source, binary):
    verify_source(source)
    files = {"routes.ts": methods_fixture(source), "commands.js": COMMANDS, "commands.ts": COMMANDS}
    with tempfile.TemporaryDirectory(prefix="duplicate-methods-") as tmp:
        base = Path(tmp).resolve()
        root = base / "project"
        caller = root / "main.ts"
        unchanged = {"main.ts": "function invoke() {\n  return 1;\n}\n"}
        new_repo(root, {**files, **unchanged})
        env = {k: v for k, v in os.environ.items() if not k.startswith(("CRG_", "GIT_", "PYTHON"))}
        commands = [("python", [sys.executable, "-B", "-m", "code_review_graph"]), ("rust", [str(binary)])]
        for shift, action in enumerate(("build", "update")):
            if shift:
                moved = {name: "// moved down one line\n" + body for name, body in files.items()}
                write_tree(root, {**moved, **unchanged})
                git(root, "commit", "-qam", "Move all definitions down one line")
            results = []
            for side, command in commands:
                data = base / side
                options = dict(env, CRG_HOME=str(data / "home"), CRG_DATA_DIR=str(data),
                               NO_COLOR="1", CRG_DEPENDENT_HOPS="0")
                if side == "python":
                    options["PYTHONPATH"] = str(source)
                report = run([*command, action, "--repo", str(root)], root, options)
                assert report["exit"] == 0, (side, action, report)
                results.append(snapshot(data / "graph.db"))
            expected, actual = results
            assert expected[0] == actual[0], (action, "methods", expected[0], actual[0])
            assert expected[1] == actual[1], (action, "edges", expected[1], actual[1])
            names = identities(root, *expected, shift)
            if shift:
                assert before == names, (before, names)
                assert ("CALLS", f"{caller}::invoke", names["routes.ts", 3], 2) in actual[1], actual[1]
            else:
                before = names
                for side, _ in commands:
                    seed_caller(base / side / "graph.db", caller, before["routes.ts", 3])
        print("Ten JavaScript and TypeScript method identities and their edges matched before and after a line shift")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--upstream", type=Path, required=True)
    args = parser.parse_args()
    check(args.upstream.resolve(), args.binary.resolve())
