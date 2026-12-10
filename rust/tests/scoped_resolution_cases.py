"""Check scoped resolver work against the resulting bindings on each MCP server."""

import re
import sqlite3

from csharp_parity import update as edit_csharp
from differential import git


def compare_scoped(repo, base, clients, sources, report):
    def check(phase, expected, request=None, call_offsets=()):
        results = []
        for index, client in enumerate(clients):
            result = report(client, request or {})
            stats = result.get("scoped_resolution")
            with sqlite3.connect(base / str(index) / "graph.db") as db:
                stored = dict(db.execute(
                    "SELECT f.language,count(*) FROM edges e JOIN nodes f ON f.qualified_name=e.file_path "
                    "WHERE e.kind='CALLS' AND json_extract(e.extra,'$.scoped_resolved')=1 GROUP BY f.language"))
                if call_offsets:
                    path = str(repo / "Offset.cs")
                    rows = db.execute(
                        "SELECT kind,source_qualified,target_qualified,line,json_extract(extra,'$.source_offset') "
                        "FROM edges WHERE file_path=? AND kind IN ('CALLS','TESTED_BY') ORDER BY 1,5",
                        (path,),
                    ).fetchall()
                    caller, callee = f"{path}::OffsetSpec.TestPair", f"{path}::OffsetSpec.Ping"
                    assert rows == [(kind, source, target, 2, offset)
                                    for kind, source, target in (("CALLS", caller, callee), ("TESTED_BY", callee, caller))
                                    for offset in call_offsets], rows
                    file_edges, = db.execute("SELECT count(*) FROM edges WHERE file_path=?", (path,)).fetchone()
                    assert file_edges == 3 + 2 * len(call_offsets)
                    if not request:
                        assert result["total_edges"] == file_edges, (phase, result["total_edges"], file_edges)
            results.append((stats, stored, result["total_edges"]))
        assert results[0] == results[1], (phase, results)
        stats, stored, _ = results[0]
        assert (stats and stats["calls_resolved"]) == expected, (phase, expected, results)
        print(f"{phase}: {expected} resolved this pass, stored {stored}", flush=True)
        if call_offsets and not request:
            print(f"Both builds emitted and stored {file_edges} edges, with call and test rows "
                  f"at source offsets {call_offsets}.", flush=True)
        return stored

    def commit(message):
        git(repo, "add", "-A")
        git(repo, "commit", "-qm", message)

    check("raw C# build", 10, {"full_rebuild": True, "postprocess": "none"})
    check("deferred flow refresh", None)
    check("complete C# build", 10, {"full_rebuild": True})
    edit_csharp(repo, sources)
    assert check("C# edit", 1, {"postprocess": "minimal"}) == {"csharp": 8}
    check("deferred C# refresh", None)

    imports = repo / "projects/Imports.cs"
    imports.write_text(sources["projects/Imports.cs"])
    commit("restore global import")
    assert check("unchanged caller binds", 1) == {"csharp": 9}
    imports.write_text("global using Missing;")
    commit("remove global binding")
    assert check("unchanged caller loses binding", 0) == {"csharp": 8}

    mixed = {
        "mailer.rs": "pub struct Mailer;\nimpl Mailer { pub fn ping() {} }\n",
        "signup.rs": "use crate::mailer::Mailer;\npub fn check() { Mailer::ping(); }\n",
        "Service.php": "<?php\nnamespace Bench;\nclass Widget { public static function act() {} }\n",
        "Client.php": "<?php\nnamespace Bench;\nfunction run() { Widget::act(); }\n",
    }
    for name, source in mixed.items():
        (repo / name).write_text(source)
    commit("add PHP and Rust scoped calls")
    bound = {"csharp": 8, "php": 1, "rust": 1}
    assert check("mixed additions", 2) == bound
    (repo / "Idle.cs").write_text("class Idle {}\n")
    commit("add C# file without a call")
    assert check("unchanged bindings", 0) == bound
    for name in ("Client.php", "signup.rs"):
        (repo / name).write_text(mixed[name] + "\n")
        commit(f"reparse {name}")
        assert check(f"only {name} reparsed", 1) == bound

    # A retained canonical endpoint may still need its C# resolution evidence restored.
    for index in range(len(clients)):
        with sqlite3.connect(base / str(index) / "graph.db") as db:
            changed = db.execute(
                "UPDATE edges SET extra=json_remove(extra,'$.scoped_resolved') WHERE kind='CALLS' "
                "AND source_qualified=? AND json_extract(extra,'$.scoped_resolved')=1",
                (f"{repo / 'Sample.cs'}::SampleApp.UserService.ReadUser",),
            )
            assert changed.rowcount == 1
    (repo / "Client.php").write_text(mixed["Client.php"] + "\n\n")
    commit("run mixed scoped resolver")
    assert check("PHP reparse and retained C# evidence repair", 2) == bound
    assert check("complete mixed build", 10, {"full_rebuild": True}) == bound
    check("unchanged mixed build", None)

    for count in (2, 3):
        calls = " ".join(["Ping();"] * count)
        source = f"class OffsetSpec {{ static void Ping() {{}}\nvoid TestPair() {{ {calls} }} }}\n"
        (repo / "Offset.cs").write_text(source)
        commit(f"write {count} same-line call sites")
        offsets = [m.start() for m in re.finditer(r"Ping\(\);", source)]
        check("distinct C# call and test sites", count, call_offsets=offsets)
    check("complete mixed build with same-line calls", 13, {"full_rebuild": True}, offsets)
