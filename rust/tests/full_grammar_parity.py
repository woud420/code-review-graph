"""Verify all released grammar descriptors and public extraction for additional custom languages."""
import argparse
import hashlib
from importlib.metadata import version
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from custom_grammar_parity import compare, graph_for
from differential import new_repo, verify_source
from canonical_parity import read_graph


def schema_fingerprints():
    from tree_sitter_language_pack import SupportedLanguage, get_language
    from typing import get_args

    expected = {"tree-sitter-language-pack": "0.13.0", "tree-sitter": "0.26.0",
                "tree-sitter-c-sharp": "0.23.5", "tree-sitter-yaml": "0.7.2",
                "tree-sitter-embedded-template": "0.25.0"}
    assert {name: version(name) for name in expected} == expected, "use the pinned upstream lockfile"

    rows = []
    for name in sorted(get_args(SupportedLanguage)):
        language = get_language(name)
        digest = hashlib.sha256()
        for count in (language.abi_version, language.parse_state_count, language.node_kind_count, language.field_count):
            digest.update(count.to_bytes(4, "big"))
        for i in range(language.node_kind_count):
            digest.update((language.node_kind_for_id(i) or "").encode() + b"\0")
            digest.update(bytes([language.node_kind_is_named(i), language.node_kind_is_visible(i)]))
        for i in range(1, language.field_count + 1):
            digest.update((language.field_name_for_id(i) or "").encode() + b"\0")
        rows.append(name + " " + digest.hexdigest())
    return "\n".join(rows) + "\n"


CASES = {
    # grammar: source file, syntax node, name field or typed descendant, source, expected symbol
    "haskell": ("math.hs", "function", "name", "module Example where\ndouble x = x + x\n", "double"),
    "ocaml": ("calc.ml", "let_binding", "pattern", "let twice x = x + x\n", "twice"),
    "fortran": ("numeric.f90", "subroutine", "name", "subroutine calculate(x)\ninteger :: x\nend subroutine calculate\n", "calculate"),
    "graphql": ("api.graphql", "object_type_definition", "name", "type Customer { id: ID! }\n", "Customer"),
    "css": ("main.css", "rule_set", "class_name", ".box { color: red; }\n", "box"),
    "toml": ("settings.toml", "table", "bare_key", "[service]\nport = 80\n", "service"),
    "embeddedtemplate": ("view.erb", "output_directive", "code", "<p><%= user %></p>\n", "user"),
}


def main():
    import json
    from custom_grammar_parity import adopt_python_index
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--compact-binary", type=Path)
    args = parser.parse_args()
    source, binary = args.upstream.resolve(), args.binary.resolve(strict=True)
    verify_source(source)
    table = Path(__file__).resolve().parents[1] / "grammar-pack/registry.sha256"
    assert table.read_text() == schema_fingerprints(), "the pinned Python descriptor inventory changed"
    print("173 pinned Python grammar descriptors agree with the native test inventory", flush=True)
    config = []
    files = {"keep.py": "def keep(): return 1\n"}
    for lang, (path, node, field, code, _) in CASES.items():
        config.append(f'[languages.custom_{lang}]\nextensions=["{Path(path).suffix}"]\ngrammar="{lang}"\n'
                      f'function_node_types=["{node}"]\nname_field=["{field}"]\n')
        files[path] = code
    config.append('[languages.untrusted]\nextensions=[".xtrap"]\ngrammar="../parsers/untrusted"\nfunction_node_types=["function"]\n')
    files["ignored.xtrap"] = "unknown language"
    with tempfile.TemporaryDirectory(prefix="crg-full-grammars-") as tmp:
        base = Path(tmp).resolve()
        repo = base / "repo"
        new_repo(repo, files)
        settings = repo / ".code-review-graph/languages.toml"
        settings.parent.mkdir()
        settings.write_text("\n".join(config))
        env = os.environ | {"PYTHONPATH": str(source), "PYTHONDONTWRITEBYTECODE": "1",
                            "PYTHONHASHSEED": "0", "CRG_PARSE_EXECUTOR": "serial"}
        commands = [[sys.executable, "-m", "code_review_graph"], [str(binary)]]
        for stage in ("build", "edited", "deleted"):
            if stage == "edited":
                for path, _, _, code, symbol in CASES.values():
                    (repo / path).write_text(code.replace(symbol, "renamed"))
            if stage == "deleted":
                for path, *_ in CASES.values():
                    (repo / path).unlink()
            op = "build" if stage == "build" else "update"
            ref, rs = [
                graph_for(command, op, repo, base / f"data-{i}", env | {"CRG_HOME": str(base / f"home-{i}")})
                for i, command in enumerate(commands)
            ]
            expected = {("keep.py", "python")}
            if stage != "deleted":
                for lang, (path, _, _, _, original) in CASES.items():
                    name = original if stage == "build" else "renamed"
                    expected.add((path, f"custom_{lang}"))
                    assert (f"{path}::{name}", f"custom_{lang}") in ref["node_languages"], (stage, lang, name)
                assert any(row[2].startswith("api.graphql::") and row[5] == "type"
                           for row in map(json.loads, ref["declarations"]))
            assert {(path, lang) for path, _, lang in map(json.loads, ref["files"])} == expected
            compare(ref, rs, f"{stage} full pack")
            if stage == "build":
                adopt_python_index(base / "data-0", base / "adopt")
                if args.compact_binary:
                    upgrade_compact(args.compact_binary.resolve(strict=True), binary, repo, base / "compact", env, ref)
            adopted = graph_for(commands[1], "update", repo, base / "adopt", env | {"CRG_HOME": str(base / "adopter")})
            compare(ref, adopted, f"{stage} Python DB adoption")
            print(f"{stage}: {ref['files'].total()} files, {ref['symbols'].total()} nodes, ten matching projections", flush=True)


def upgrade_compact(compact, full, repo, data, env, reference):
    import json

    def versions():
        with sqlite3.connect(data / "graph.db") as db, sqlite3.connect(data / "graph.rust-cache") as private:
            return (db.execute("SELECT value FROM metadata WHERE key='rust_index_version'").fetchone()[0],
                    private.execute("PRAGMA user_version").fetchone()[0])

    env = env | {"CRG_HOME": str(data.parent / "compact-home")}
    before = graph_for([str(compact)], "build", repo, data, env)
    langs = {lang for _, _, lang in map(json.loads, before["files"])}
    assert "custom_haskell" not in langs and "python" in langs and versions() == ("13", 11)
    upgraded = graph_for([str(full)], "update", repo, data, env)
    compare(reference, upgraded, "compact-to-full persistent update")
    assert versions() == ("14", 12)
    noop = graph_for([str(full)], "update", repo, data, env)
    compare(upgraded, noop, "full persistent reopen")
    rejected = subprocess.run([str(compact), "update", "--repo", str(repo), "--data-dir", str(data), "-q"],
                              env=env, cwd=repo, text=True, capture_output=True, timeout=45)
    assert rejected.returncode != 0 and "full grammar pack" in rejected.stderr, rejected
    assert versions() == ("14", 12) and read_graph(data / "graph.db", repo) == {
        key: value for key, value in upgraded.items() if key != "node_languages"
    }
    print("compact native index upgraded and reopened; compact downgrade rejected with public graph intact", flush=True)


if __name__ == "__main__":
    main()
