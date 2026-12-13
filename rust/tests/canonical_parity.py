"""Compare the graphs the two public build commands actually write.

Nodes and edges are compared as multisets, retaining duplicate call sites. Surrogate
IDs are replaced by qualified names for flow/community membership. Timestamps and
storage-specific indexes are excluded from this comparison. The public CLI oracle
separately checks values (including IDs) visible in command and MCP responses.
"""
import argparse
import hashlib
from collections import Counter
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from differential import new_repo, verify_source
from build_counts import compare_member_occurrences, fixture_build_counts
from language_reference import language_reference
from proposal_reference import proposal_reference


QUERIES = {
    "files": "SELECT file_path, file_hash, language FROM nodes WHERE kind='File'",
    "symbols": "SELECT kind, qualified_name, line_start, line_end FROM nodes",
    "declarations": """SELECT kind, name, qualified_name, parent_name, params, return_type,
        modifiers, is_test, symbol, docstring, name_tokens, signature FROM nodes""",
    "node_attributes": "SELECT qualified_name,extra FROM nodes",
    "edges": "SELECT kind, source_qualified, target_qualified, file_path, line FROM edges",
    "resolved_calls": """SELECT DISTINCT e.source_qualified,e.target_qualified FROM edges e
        JOIN nodes s ON s.qualified_name=e.source_qualified
        JOIN nodes t ON t.qualified_name=e.target_qualified WHERE e.kind='CALLS'""",
    "edge_attributes": """SELECT kind, source_qualified, target_qualified, file_path, line,
        confidence, confidence_tier, target_resolution, extra FROM edges""",
    "flows": """SELECT f.name, e.qualified_name, f.depth, f.node_count, f.file_count,
        f.criticality, m.position, n.qualified_name FROM flows f
        JOIN nodes e ON e.id=f.entry_point_id LEFT JOIN flow_memberships m ON m.flow_id=f.id
        LEFT JOIN nodes n ON n.id=m.node_id""",
    "communities": """SELECT c.name,c.level,c.cohesion,c.size,c.dominant_language,c.description,
        n.qualified_name FROM communities c LEFT JOIN nodes n ON c.id=n.community_id""",
}


def read_graph(path, root):
    result = {}
    with closing(sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True)) as db:
        for group, sql in QUERIES.items():
            rows = Counter()
            for record in db.execute(sql):
                values = list(record)
                if group in ("edge_attributes", "node_attributes"):
                    values[-1] = json.loads(values[-1] or "{}")
                key = json.dumps(values, sort_keys=True, ensure_ascii=False).replace(str(root) + "/", "")
                rows[key] += 1
            result[group] = rows
    return result


def clean_update_reference(source, root, env, incremental):
    """Require Python's clean labels and verify that only labels differ on update."""
    with tempfile.TemporaryDirectory(prefix="crg-clean-") as tmp:
        options = dict(
            env, PYTHONPATH=str(source), PYTHONDONTWRITEBYTECODE="1", PYTHONHASHSEED="0",
            CRG_SERIAL_PARSE="1", CRG_HOME=str(Path(tmp) / "home"), CRG_DATA_DIR=tmp,
        )
        subprocess.run(
            [sys.executable, "-m", "code_review_graph", "build", "--repo", root, "-q"],
            cwd=root, env=options, check=True, timeout=120,
        )
        clean = read_graph(Path(tmp) / "graph.db", root)

    def membership(rows):
        return Counter(tuple(json.loads(row)[1:]) for row in rows.elements())

    for group, rows in incremental.items():
        if group == "communities":
            assert membership(rows) == membership(clean[group]), "Python community membership or metadata changed"
            changed = (rows - clean[group]).total()
            if changed:
                print(f"Python update changed labels for {changed} members. Checking Rust against clean Python.")
        else:
            assert rows == clean[group], ("Python update differs from rebuild", group)
    return clean


def check_rust_delta(root, merged, lexical):
    for group in ("files", "symbols", "declarations", "node_attributes"):
        assert merged[group] == lexical[group], group

    def sites(rows, *, corrected):
        for kind, src, dst, path, line, _, _, resolution, extra in map(json.loads, rows.elements()):
            assert kind in {"CALLS", "TESTED_BY"}, (kind, src, dst)
            caller, target = (src, dst) if kind == "CALLS" else (dst, src)
            if corrected:
                assert extra["receiver_binding"] == "local" and resolution in ("unresolved", None)
                offset = extra["source_offset"]
                source = (root / path).read_bytes()
                assert source.startswith(target.encode(), offset) and source.count(b"\n", 0, offset) + 1 == line
            yield kind, caller, target.rsplit("::", 1)[-1].rsplit(".", 1)[-1], path, line

    raw, expected = merged["edge_attributes"], lexical["edge_attributes"]
    before = Counter(sites(raw - expected, corrected=False))
    after = Counter(sites(expected - raw, corrected=True))
    # Offsets split identical calls that the release coalesces on one source line.
    assert before.keys() == after.keys() and before <= after, (before - after, after - before)
    print(f"Rust lexical reference corrected {before.total()} edges and retained {after.total()-before.total()} repeated sites")


def check_python_delta(merged, adjusted, counts, adjusted_counts):
    for group in ("files", "symbols", "declarations", "node_attributes"):
        assert merged[group] == adjusted[group], group
    before, after = merged["edge_attributes"], adjusted["edge_attributes"]
    additions, removals = after - before, before - after
    previous, resolved, pairs = Counter(), Counter(), Counter()
    for kind, caller, target, path, line, score, tier, resolution, extra in map(json.loads, additions.elements()):
        if kind == "CALLS":
            assert (score, tier, resolution) == (0.8, "INFERRED", "direct")
            method = extra["bare_call_target"]
            assert extra["receiver_binding"] == "class" and extra["receiver_form"] == "expression"
            assert target.endswith(f"::{extra['receiver_class']}.{method}")
            resolved[caller, method, path, line] += 1
            pairs[json.dumps([caller, target])] += 1
        else:
            assert kind == "REFERENCES" and caller.startswith(path + "::") and target.startswith(path + "::")
            assert (score, tier, resolution, extra) == (1.0, "EXTRACTED", "direct", {})
    for kind, caller, target, path, line, _, tier, _, extra in map(json.loads, removals.elements()):
        assert tier == "UNRESOLVED" and "::" not in target
        if kind == "CALLS":
            assert extra == {"receiver_binding": "unknown", "receiver_form": "expression"}
            previous[caller, target, path, line] += 1
        else:
            assert kind == "REFERENCES"
    assert resolved == previous
    assert merged["resolved_calls"] | pairs == adjusted["resolved_calls"]
    delta = additions.total() - removals.total()
    assert tuple(n + delta for n in counts["full"]) == adjusted_counts["full"], (counts, adjusted_counts)
    print(f"Python AST resolved {resolved.total()} chains, added {additions.total()-resolved.total()} "
          f"references and removed {removals.total()-resolved.total()} shadows")


def compare(reference, candidate, report_path):
    report = {}
    for group in QUERIES:
        missing = reference[group] - candidate[group]
        extra = candidate[group] - reference[group]
        report[group] = {"reference": reference[group].total(), "candidate": candidate[group].total(),
                         "missing": missing.total(), "extra": extra.total(),
                         "missing_examples": sorted(missing)[:5], "extra_examples": sorted(extra)[:5]}
        print(f"{group}: {reference[group].total()} reference, {candidate[group].total()} Rust,"
              f" {missing.total()} missing, {extra.total()} extra")
    if report_path:
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return all(not row["missing"] and not row["extra"] for row in report.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--report", type=Path)
    sample = parser.add_mutually_exclusive_group()
    sample.add_argument("--rust-tree", type=Path, help="compare every Rust source below a directory")
    sample.add_argument("--fixtures", action="store_true", help="compare the complete upstream multilingual fixture tree")
    args = parser.parse_args()
    source = args.upstream.resolve()
    verify_source(source)
    corpus = source
    if args.rust_tree:
        corpus = args.rust_tree.resolve(strict=True)
        paths = sorted((corpus / "src").rglob("*.rs")) if (corpus / "Cargo.toml").is_file() else sorted(corpus.rglob("*.rs"))
        if (corpus / "Cargo.toml").is_file():
            paths.append(corpus / "Cargo.toml")
            if (corpus / "build.rs").is_file():
                paths.append(corpus / "build.rs")
        if not paths:
            raise ValueError(f"no Rust source in {corpus}")
    elif args.fixtures:
        paths = sorted(p for p in (source / "tests/fixtures").rglob("*") if p.is_file() and "__pycache__" not in p.parts)
        digest = hashlib.sha256()
        for p in paths:
            digest.update(p.relative_to(source).as_posix().encode() + b"\0" + hashlib.sha256(p.read_bytes()).digest())
        if digest.hexdigest() != "ed6b062abe5c3c1ac4e2ef2b632b2d04887001c1b9d7bc9b291123381b47af3b":
            raise ValueError("upstream fixture files differ from the pinned revision")
    else:
        paths = sorted((source / "code_review_graph").rglob("*.py"))
    files = {p.relative_to(corpus).as_posix(): p.read_text(encoding="utf-8") for p in paths}
    with tempfile.TemporaryDirectory(prefix="crg-canonical-") as tmp:
        directory = Path(tmp).resolve()
        root = directory / "source"
        new_repo(root, files)
        env = {key: val for key, val in os.environ.items() if not key.startswith(("CRG_", "PYTHON", "FASTMCP_"))}
        env.update(CRG_SERIAL_PARSE="1", PYTHONDONTWRITEBYTECODE="1", PYTHONHASHSEED="0",
                   CRG_HOME=str(directory / "registry"))

        def build(name, command, reference=None):
            data = directory / name
            options = dict(env, CRG_DATA_DIR=str(data))
            if reference is not None:
                options["PYTHONPATH"] = str(reference)
            counts = fixture_build_counts(command, root, options, data / "graph.db", include_raw=args.fixtures)
            return counts, read_graph(data / "graph.db", root)

        package = language_reference(proposal_reference(source, directory, 1256), directory) if args.fixtures else source
        counts, reference = build("python", [sys.executable, "-m", "code_review_graph"], package)
        actual_counts, candidate = build("rust", [str(args.binary.resolve())])
        if not args.fixtures:
            print("Merged Python vs native, including callback corrections")
            raw_report = args.report.with_stem(args.report.stem + "-merged") if args.report else None
            compare(reference, candidate, raw_report)
            oracle = Path(__file__).with_name("rust_binding_reference.py" if args.rust_tree else "python_callback_reference.py")
            adjusted_counts, adjusted = build("lexical", [sys.executable, str(oracle)], source)
            if args.rust_tree:
                assert counts["full"][0] == adjusted_counts["full"][0], (counts, adjusted_counts)
                check_rust_delta(root, reference, adjusted)
            else:
                check_python_delta(reference, adjusted, counts, adjusted_counts)
            print("Python with lexical callback bindings vs native")
            counts, reference = adjusted_counts, adjusted
    matches = compare(reference, candidate, args.report)
    for phase in counts:
        print(f"{phase} build edges (emitted, stored): Python {counts[phase]}, Rust {actual_counts[phase]}")
    if args.fixtures:
        compare_member_occurrences(source, args.binary, env)
    return int(not matches or counts != actual_counts)


if __name__ == "__main__":
    sys.exit(main())
