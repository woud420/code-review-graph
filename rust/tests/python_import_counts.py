"""Check work from the current pass and the stored evidence on retained Python imports."""
import json
import sqlite3

from differential import git


def check_python_imports(repo, base, clients, report):
    consumer = "apps/consumer.py"
    declarations = "warehouse/remote_catalog.py"
    duplicate = "other/remote_catalog.py"
    third = "more/remote_catalog.py"
    source = "import unseen_external\n\ndef load():\n    import remote_catalog\n"
    module = "value = 1\n"
    # A local parsed import has no suffix-resolution work; the unaffected file
    # still owns one external import that was annotated on the previous pass.
    source += "from .local import value\n"
    phases = [
        ("full raw", {consumer: source, "apps/local.py": module, declarations: module,
                      "other/idle.py": "import idle_external\n"}, (3, 1, 0), "repository_suffix"),
        ("full", {}, (3, 1, 0), "repository_suffix"),
        ("no-op", {}, None, "repository_suffix"),
        ("mixed consumer edit", {consumer: source + "\n", "IdleImport.java": "class IdleImport {}\n"},
         (2, 1, 0), "repository_suffix"),
        ("unrelated Python file", {"third/unused.py": module}, (0, 0, 0), "repository_suffix"),
        ("unrelated Java edit", {"IdleImport.java": "class IdleImport {}\n\n"}, None, "repository_suffix"),
        ("demote retained import", {duplicate: module}, (1, 0, 1), "ambiguous"),
        ("expand retained candidates", {third: module}, (1, 0, 1), "ambiguous"),
        ("reduce retained candidates", {third: None}, (1, 0, 1), "ambiguous"),
        ("resolve retained import", {duplicate: None}, (1, 1, 0), "repository_suffix"),
        ("delete sole target", {declarations: None}, (2, 0, 0), "unresolved"),
        ("restore sole target", {declarations: module}, (1, 1, 0), "repository_suffix"),
        ("final no-op", {}, None, "repository_suffix"),
    ]
    for name, edits, expected, resolution in phases:
        for filename, contents in edits.items():
            path = repo / filename
            if contents is None:
                path.unlink()
            else:
                path.parent.mkdir(exist_ok=True, parents=True)
                path.write_text(contents)
        if edits:
            git(repo, "add", "-A")
            git(repo, "commit", "-qm", name)
        request = {"full_rebuild": True} if name in ("full", "full raw") else {}
        if name == "full raw":
            request["postprocess"] = "none"
        outcomes = []
        for i, client in enumerate(clients):
            result = report(client, request)["python_resolution"]
            with sqlite3.connect(f"{(base / str(i) / 'graph.db').as_uri()}?mode=ro", uri=True) as db:
                target, raw = db.execute(
                    """SELECT target_qualified,extra FROM edges WHERE kind='IMPORTS_FROM'
                       AND file_path=? AND json_extract(extra,'$.python_module')='remote_catalog'""",
                    (str(repo / consumer),),
                ).fetchone()
                files = db.execute("SELECT count(*) FROM nodes WHERE kind='File' AND language='python'").fetchone()[0]
            extra = json.loads(raw)
            assert extra["import_context"] == "deferred" and extra["import_resolution"] == resolution
            assert target == (str(repo / declarations) if resolution == "repository_suffix" else "remote_catalog")
            assert result == (None if expected is None else dict(
                files_indexed=files, imports_updated=expected[0], imports_resolved=expected[1],
                imports_ambiguous=expected[2])), (name, result, expected)
            outcomes.append((result, target, extra))
        assert outcomes[0] == outcomes[1], (name, outcomes)
        print(f"Python imports, {name}: {result}; stored {resolution}", flush=True)
