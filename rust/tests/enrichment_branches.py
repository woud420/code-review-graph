"""Exercise receiver definitions that cross or share a guarded suite."""

import sqlite3

from differential import new_repo
from public_parity import run

SOURCE = '''from threading import Lock

class Sink:
    def consume(self):
        pass

class FileSink:
    def consume(self):
        pass

class Queue:
    def __init__(self):
        self.entries: dict[str, tuple[Sink, object]] = {}
        self.lock = Lock()
'''


def compare_branches(base, implementations):
    project = base / "flow-scopes"
    cases = [
        ("crosses_guard", "object", True, False),
        ("shares_guard", "object", False, True),
        ("typed_mapping", "dict[str, dict[str, str]]", True, True),
    ]
    source = SOURCE
    for name, annotation, lock, _ in cases:
        source += f"""
    def {name}(self, payload: {annotation}):
        details = payload.get("options") or {{}}
        key = details.get("index") if isinstance(details, dict) else None
        target = None
        if key is not None:
"""
        if lock:
            source += "            with self.lock:\n"
        indent = "                " if lock else "            "
        source += f"{indent}pair = self.entries.pop(key, None)\n"
        source += """            if pair is not None:
                target = pair[0]
        if target is not None:
            target.consume()
"""
    new_repo(project, {"queue_sample.py": source})
    observations = []
    for command, settings, data in implementations:
        db_root = data.with_name(data.name + "-flow-scopes")
        outcome = run([*command, "build", "--enrich", "--repo", str(project)],
                      project, settings | {"CRG_DATA_DIR": str(db_root)})
        assert outcome["exit"] == 0, outcome
        with sqlite3.connect(db_root / "graph.db") as db:
            rows = db.execute(
                "SELECT source_qualified,line,target_qualified,"
                "json_extract(extra,'$.call_resolution'),target_resolution FROM edges "
                "WHERE kind='CALLS' AND (target_qualified='consume' OR target_qualified LIKE '%.consume') "
                "ORDER BY source_qualified,line"
            ).fetchall()
        observations.append(rows)
    assert observations[0] == observations[1], observations
    expected = {f"Queue.{name}": ("Sink.consume", "jedi", "direct") if resolved
                else ("consume", None, "unresolved") for name, _, _, resolved in cases}
    actual = {src.split("::")[-1]: (target.split("::")[-1], via, certainty)
              for src, _, target, via, certainty in observations[0]}
    assert actual == expected, actual
