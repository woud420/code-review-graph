"""Compare documented custom grammars through the released build and update CLIs."""

import argparse
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
from collections import Counter
from contextlib import closing
from pathlib import Path

import custom_erlang_clauses
import custom_markdown_cases
import custom_tex_cases
from canonical_parity import read_graph
from differential import new_repo, verify_source


CONFIG = """\
[languages.erlang]
extensions = [".erl"]
grammar = "erlang"
function_node_types = ["function_clause"]
class_node_types = ["record_decl"]
import_node_types = ["import_attribute"]
call_node_types = ["call"]

[languages.markdown]
extensions = [".md"]
grammar = "markdown"
class_node_types = ["section"]
name_field = ["inline"]
"""

ERLANG = "src/math_utils.erl"
MARKDOWN = "guide.md"
RUNNER = "-module(runner).\nsuite() -> ok.\ndescribe() -> ok.\nhelper() -> ok.\n"
FILES = {
    ERLANG: """\
-module(math_utils).
-export([add/2, scale/2]).
-import(lists, [map/2]).

-record(point, {x, y}).

add(A, B) ->
    helper(A) + B.

helper(X) -> X * 2.

scale(Points, F) ->
    lists:map(fun(P) -> add(P, F) end, Points).
""",
    MARKDOWN: "# My Heading\n\nBody.\n\n## Child Section\n\nMore.\n",
    "src/runner.erl": RUNNER,
    "tests/runner.erl": RUNNER,
    custom_erlang_clauses.PATH: custom_erlang_clauses.SOURCE,
    **custom_tex_cases.FILES,
}
EDITED = {
    ERLANG: FILES[ERLANG].replace("helper", "double"),
    MARKDOWN: FILES[MARKDOWN].replace("My Heading", "Updated Guide"),
    custom_erlang_clauses.PATH: custom_erlang_clauses.EDITED,
    **custom_tex_cases.EDITED,
}


def graph_for(command, operation, repo, data, env):
    result = subprocess.run(
        [*command, operation, "--repo", str(repo), "--data-dir", str(data), "-q"],
        cwd=repo, env=env, capture_output=True, text=True, timeout=90,
    )
    assert result.returncode == 0, (command, operation, result.stdout, result.stderr)
    path = data / "graph.db"
    graph = read_graph(path, repo)
    # Custom language names belong to every declaration, including nested ones.
    with closing(sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True)) as db:
        graph["node_languages"] = Counter(
            (name.removeprefix(f"{repo}/"), language)
            for name, language in db.execute("SELECT qualified_name, language FROM nodes")
        )
    return graph


def verify_reference(graph, stage):
    custom_erlang_clauses.verify(graph, stage)
    custom_tex_cases.verify(graph, stage)
    files = {(p, lang) for p, _, lang in map(json.loads, graph["files"])}
    nodes = {(kind, name) for kind, name, _, _ in map(json.loads, graph["symbols"])}
    assert ("Function", "control.py::control") in nodes
    if stage in ("unconfigured", "deleted"):
        assert files == {("control.py", "python")}, (stage, files)
        assert nodes == {("File", "control.py"), ("Function", "control.py::control")}, (stage, nodes)
        return

    helper = "helper" if stage == "fresh" else "double"
    heading = "My Heading" if stage == "fresh" else "Updated Guide"
    root = f"{MARKDOWN}::{heading}"
    nested = f"{root}.Child Section"
    assert {(ERLANG, "erlang"), (MARKDOWN, "markdown")} <= files
    declarations = {
        ("Class", f"{ERLANG}::point"),
        ("Function", f"{ERLANG}::add"),
        ("Function", f"{ERLANG}::scale"),
        ("Function", f"{ERLANG}::{helper}"),
        ("Class", root), ("Class", nested),
    }
    selected = {(kind, name) for kind, name in nodes if name.startswith((f"{ERLANG}::", f"{MARKDOWN}::"))}
    assert selected == declarations, (stage, selected)
    assert all((name, "erlang" if name.startswith(ERLANG) else "markdown") in graph["node_languages"]
               for _, name in declarations)
    relations = {(kind, source, target) for kind, source, target, _, _ in map(json.loads, graph["edges"])}
    calls = {(f"{ERLANG}::add", f"{ERLANG}::{helper}"), (f"{ERLANG}::scale", f"{ERLANG}::add"),
             (f"{ERLANG}::scale", "lists:map")}
    assert {(s, t) for kind, s, t in relations if kind == "CALLS" and s.startswith(ERLANG)} == calls
    assert {("IMPORTS_FROM", ERLANG, "lists"), ("CONTAINS", MARKDOWN, root), ("CONTAINS", root, nested)} <= relations
    for path, test_flag in (("src/runner.erl", 0), ("tests/runner.erl", 1)):
        tags = {(row[0], row[1], row[7]) for row in map(json.loads, graph["declarations"])
                if row[2] == path or row[2].startswith(f"{path}::")}
        runner_kind = "Test" if test_flag else "Function"
        assert tags == {("File", path, test_flag), ("Function", "helper", test_flag),
                        (runner_kind, "suite", test_flag), (runner_kind, "describe", test_flag)}, (path, tags)


def compare(left, right, label):
    differences = {}
    for group, rows in left.items():
        if rows != right[group]:
            missing, extra = rows - right[group], right[group] - rows
            differences[group] = {
                "missing_count": missing.total(), "missing": list(missing.elements())[:4],
                "extra_count": extra.total(), "extra": list(extra.elements())[:4],
            }
    assert not differences, (label, differences)


def adopt_python_index(python_index, adopted):
    adopted.mkdir()
    source = python_index / "graph.db"
    with closing(sqlite3.connect(f"{source.as_uri()}?mode=ro", uri=True)) as reference:
        with closing(sqlite3.connect(adopted / "graph.db")) as db:
            reference.backup(db)


def compare_upstream_docs(source, base, commands, env):
    files, config = custom_markdown_cases.load(source)
    repo = base / "docs-source"
    new_repo(repo, files)
    config_path = repo / ".code-review-graph" / "languages.toml"
    config_path.parent.mkdir()
    config_path.write_text(config, encoding="utf-8")
    reference, native = [
        graph_for(command, "build", repo, base / f"docs-index-{i}", env | {"CRG_HOME": str(base / f"docs-home-{i}")})
        for i, command in enumerate(commands)
    ]
    custom_markdown_cases.verify(reference, files)
    compare(reference, native, "upstream docs Markdown")
    print(f"upstream docs Markdown: files={len(files)} nodes={reference['symbols'].total()} "
          f"edges={reference['edges'].total()} (all ten graph projections agree)", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", required=True, type=Path)
    parser.add_argument("--binary", required=True, type=Path)
    args = parser.parse_args()
    source = args.upstream.resolve()
    verify_source(source)
    commands = [[sys.executable, "-m", "code_review_graph"], [str(args.binary.resolve(strict=True))]]
    with tempfile.TemporaryDirectory(prefix="crg-custom-grammars-") as tmp:
        base = Path(tmp).resolve()
        repo = base / "source"
        new_repo(repo, {"control.py": "def control():\n    return 1\n", **FILES})
        env = os.environ | {"PYTHONPATH": str(source), "PYTHONDONTWRITEBYTECODE": "1",
                            "CRG_PARSE_EXECUTOR": "serial", "PYTHONHASHSEED": "0"}
        for stage in ("unconfigured", "fresh", "edited", "deleted"):
            if stage == "fresh":
                config = repo / ".code-review-graph" / "languages.toml"
                config.parent.mkdir(exist_ok=True)
                config.write_text(CONFIG + "\n" + custom_tex_cases.CONFIG, encoding="utf-8")
            elif stage == "edited":
                for path, contents in EDITED.items():
                    (repo / path).write_text(contents, encoding="utf-8")
            elif stage == "deleted":
                for path in FILES:
                    (repo / path).unlink()
            operation = "update" if stage in ("edited", "deleted") else "build"
            index_name = "plain" if stage == "unconfigured" else "configured"
            graphs = [
                graph_for(command, operation, repo, base / f"{index_name}-{i}",
                          env | {"CRG_HOME": str(base / f"home-{i}")})
                for i, command in enumerate(commands)
            ]
            verify_reference(graphs[0], stage)
            compare(*graphs, stage)
            if stage == "fresh":
                adopt_python_index(base / "configured-0", base / "adopted")
            if stage != "unconfigured":
                adopted = graph_for(commands[1], "update", repo, base / "adopted",
                                    env | {"CRG_HOME": str(base / "home-adopted")})
                compare(graphs[0], adopted, f"{stage} adopted Python database")
            if stage == "unconfigured":
                controls = graphs
            if stage == "deleted":
                for i, graph in enumerate(graphs):
                    compare(controls[i], graph, f"deleted vs unconfigured ({commands[i][0]})")
            print(f"{stage}: files={graphs[0]['files'].total()} nodes={graphs[0]['symbols'].total()} "
                  f"edges={graphs[0]['edges'].total()} (all ten graph projections agree)", flush=True)
        compare_upstream_docs(source, base, commands, env)


if __name__ == "__main__":
    main()
