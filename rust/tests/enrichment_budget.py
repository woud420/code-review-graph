"""Compare the ordered query budget in scopes containing conditional container writes."""

from pathlib import Path
import sqlite3

from differential import new_repo
from public_parity import run


def compare_budget(base, implementations):
    sources = {
        "domain.py": "class Reader:\n"
                     "    def flush(self): pass\n"
                     "    def get(self): pass\n"
                     "def open_reader(): return Reader()\n",
    }
    for name, count, guarded in (
        ("short", 7, True), ("branching", 8, True), ("linear", 12, False),
    ):
        writes = []
        for i in range(count):
            if guarded:
                writes.append(f"    if flags[{i}]:")
            writes.append(("        " if guarded else "    ") + f"items['key{i}'] = {i}")
        sources[name + ".py"] = "\n".join([
            "from domain import open_reader as factory",
            "def run(flags):",
            "    reader = factory()",
            "    items = {}",
            "    reader.flush()",
            *writes,
            "    items.get('probe')",
            "    reader.flush()",
        ]) + "\n"
    sources["repeat.py"] = ("from domain import open_reader as factory\n"
                            "def run():\n    reader = factory()\n" + "    reader.flush()\n" * 305)
    project = base / "budget-cases"
    new_repo(project, sources)
    outputs = []
    for cmd, env, data in implementations:
        data = data.with_name(data.name + "-budget")
        outcome = run([*cmd, "build", "--enrich", "--skip-postprocess", "--repo", str(project)],
                      project, env | {"CRG_DATA_DIR": str(data)})
        assert outcome["exit"] == 0, outcome
        with sqlite3.connect(data / "graph.db") as conn:
            outputs.append({
                (Path(file).name, line)
                for file, line in conn.execute(
                    "SELECT file_path, line FROM edges WHERE kind='CALLS' "
                    "AND target_qualified LIKE '%::Reader.flush' "
                    "AND json_extract(extra, '$.call_resolution')='jedi'"
                )
            })
    expected = {("short.py", 5), ("short.py", 21), ("branching.py", 5),
                ("linear.py", 5), ("linear.py", 19)}
    expected.update(("repeat.py", line) for line in range(4, 153))
    assert outputs[0] == expected, outputs[0] ^ expected
    assert outputs[0] == outputs[1], outputs
