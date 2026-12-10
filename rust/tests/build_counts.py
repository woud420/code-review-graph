"""Read public build counts and compare same-line calls that SQLite coalesces."""

from contextlib import closing
import json
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile

from differential import new_repo


def read_build_counts(stdout, database):
    summary = re.search(r"^Full build: \d+ files, \d+ nodes, (\d+) edges \(postprocess=\w+\)$",
                        stdout, re.MULTILINE)
    if summary is None:
        raise ValueError(f"missing build edge count: {stdout!r}")
    with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as db:
        stored, = db.execute("SELECT COUNT(*) FROM edges").fetchone()
    return summary[0], int(summary[1]), stored


def fixture_build_counts(command, root, options, database, *, include_raw=True):
    counts = {}
    phases = [("full", [])]
    if include_raw:
        phases.insert(0, ("none", ["--skip-postprocess"]))
    for phase, flags in phases:
        build = subprocess.run([*command, "build", *flags, "--repo", str(root)], cwd=root,
                               env=options, check=True, timeout=600, stdout=subprocess.PIPE, text=True)
        counts[phase] = read_build_counts(build.stdout, database)[1:]
    return counts


def compare_member_occurrences(upstream, binary, env):
    cases = {
        "function-name-as-local": (
            "from pathlib import Path\n\n"
            "def repo(tmp_path: Path) -> Path:\n    repo = tmp_path / 'repo'\n    repo.mkdir()\n"
            "class directory: pass\n"
            "def probe(): directory.mkdir()"
        ),
        "method-read-and-call": "def use(x: A): return x.plain, x.plain()",
        "callable-property": "def use(x: A): return x.value, x.value()",
        "called-property": "def use(x: A): return x.value()",
        "partial-receiver-evidence": "def use(x: A, unknown): x.plain(); x = unknown; x.plain()",
        "self-alias": "class Child(A):\n    def use(self): self.plain(); self.plain()",
        "class-method-alias": "class Child(A):\n    @classmethod\n    def use(cls): cls.run(); cls.run()",
        "class-property": "class Child(A):\n    @classmethod\n    def use(cls): return cls.value, cls.value()",
        "property-stores": "def use(x: A):\n    x.value = 1\n    del x.value\n    x.value.child = 1\n    x.value += 1",
    }
    declarations = ("class A:\n    def plain(self): pass\n    @property\n    def value(self): return lambda: 1\n"
                    "    @classmethod\n    def run(cls): pass\n")
    with tempfile.TemporaryDirectory(prefix="crg-call-occurrences-") as folder:
        for case, caller in cases.items():
            directory = Path(folder).resolve() / case
            directory.mkdir()
            repo = directory / "source"
            new_repo(repo, {"methods.py": declarations + "\n" + caller + "\n"})
            reports = []
            calls = []
            for name, command in [("python", [sys.executable, "-m", "code_review_graph"]), ("rust", [str(binary.resolve())])]:
                data = directory / name
                options = dict(env, CRG_DATA_DIR=str(data), CRG_HOME=str(directory / "registry"))
                if name == "python":
                    options["PYTHONPATH"] = str(upstream)
                database = data / "graph.db"
                reports.append(fixture_build_counts(command, repo, options, database))
                with closing(sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True)) as db:
                    rows = db.execute("""SELECT source_qualified,target_qualified,line,target_resolution,
                        confidence_tier,confidence,extra FROM edges WHERE kind='CALLS'""")
                    calls.append(sorted((*row[:-1], json.dumps(json.loads(row[-1]), sort_keys=True)) for row in rows))
            assert reports[0] == reports[1], (case, reports)
            assert calls[0] and calls[0] == calls[1], (case, calls)
            if case == "function-name-as-local":
                evidence = {json.loads(row[-1])["receiver"]: json.loads(row[-1])
                            for row in calls[0] if row[1] == "mkdir"}
                assert evidence == {"repo": {"receiver": "repo", "receiver_binding": "unknown"},
                                    "directory": {"receiver": "directory", "receiver_binding": "class",
                                                  "receiver_class": "directory"}}, evidence
            print(f"{case}: Python and Rust matched stored call evidence and build counts {reports[0]}")
