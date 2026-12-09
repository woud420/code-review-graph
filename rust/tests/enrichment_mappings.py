"""Compare Jedi's shared builtins.dict context across typed iteration and repeated queries."""

import sqlite3

from differential import new_repo
from public_parity import run


def compare_mappings(base, implementations):
    sources = {"model.py": "class Parcel:\n    def deliver(self): pass\n"
                           "class Backup:\n    def deliver(self): pass\n"}
    expected = {}
    for name, imports, annotation, retained in [
        ("str", "", "dict[str, Parcel]", 10),
        ("int", "", "dict[int, Parcel]", 11),
        ("alias", "from typing import Dict as Table", "Table [str, Parcel]", 10),
        ("qualified", "import builtins as core", "core.dict [str, Parcel]", 10),
    ]:
        lines = ["from model import Parcel", imports]
        for i in range(14):
            lines.extend([f"def visit_{i}(slots: {annotation}):",
                          "    for parcel in list(slots.values()):",
                          "        parcel.deliver()"])
        sources[f"distinct_{name}.py"] = "\n".join(lines) + "\n"
        expected[f"distinct_{name}.py"] = [5 + 3 * i for i in range(retained)]

    lines = ["from model import Parcel", "def visit(slots: dict[str, Parcel]):"]
    for _ in range(14):
        lines.extend(["    for parcel in list(slots.values()):", "        parcel.deliver()"])
    sources["reused.py"] = "\n".join(lines) + "\n"
    expected["reused.py"] = [4 + 2 * i for i in range(14)]

    lines = ["from typing import Generic, TypeVar", "from model import Parcel",
             'K = TypeVar("K")', 'V = TypeVar("V")',
             "class dict(Generic[K, V]):", "    def values(self) -> list[V]: return []"]
    for i in range(14):
        lines.extend([f"def visit_{i}(slots: dict[str, Parcel]):",
                      "    for parcel in slots.values():", "        parcel.deliver()"])
    sources["shadowed.py"] = "\n".join(lines) + "\n"
    expected["shadowed.py"] = [9 + 3 * i for i in range(14)]

    project = base / "generic-mapping"
    new_repo(project, sources)
    for cmd, env, data in implementations:
        data = data.with_name(data.name + "-generic-mapping")
        out = run([*cmd, "build", "--enrich", "--skip-postprocess", "--repo", str(project)],
                  project, env | {"CRG_DATA_DIR": str(data)})
        assert out["exit"] == 0, out
        with sqlite3.connect(data / "graph.db") as db:
            hits = db.execute(
                "SELECT file_path, line FROM edges WHERE kind = 'CALLS' "
                "AND target_qualified LIKE '%::Parcel.deliver' "
                "AND json_extract(extra,'$.call_resolution') = 'jedi' ORDER BY file_path,line"
            )
            actual = {}
            for path, line in hits:
                actual.setdefault(path.rsplit("/", 1)[-1], []).append(line)
            assert actual == expected, (cmd, actual, expected)
