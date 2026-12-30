"""Exercise the comparison with real Git histories and installed lint tools."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import chdir
from pathlib import Path
from unittest.mock import patch

from new_code import base_commit, compare, git, output

ROOT = Path(__file__).resolve().parents[2]


class NewCode(unittest.TestCase):
    def setUp(self) -> None:
        self.enterContext(chdir(self.enterContext(tempfile.TemporaryDirectory())))
        self.enterContext(patch.dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull))
        for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "LINT_BASE", "GITHUB_EVENT_NAME"):
            os.environ.pop(name, None)
        git("init", "-q")
        git("config", "core.hooksPath", os.devnull)
        git("config", "user.name", "Lint fixture")
        git("config", "user.email", "fixture@example.invalid")

    def save(self, path: str, source: str) -> str:
        file = Path(path)
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(source, encoding="utf-8")
        git("add", "--", path)
        git("commit", "-qm", "Fixture")
        return git("rev-parse", "HEAD")

    def test_event_bases_and_initial_push(self) -> None:
        base = self.save("example.py", "first = 1\n")
        self.save("example.py", "second = 2\n")
        self.save("example.py", "third = 3\n")
        event = Path("event.json")
        os.environ["GITHUB_EVENT_PATH"] = str(event)
        for kind, payload in (
            ("pull_request", {"pull_request": {"base": {"sha": base}}}),
            ("merge_group", {"merge_group": {"base_sha": base}}),
            ("push", {"before": base}),
        ):
            with self.subTest(kind=kind):
                event.write_text(json.dumps(payload), encoding="utf-8")
                os.environ["GITHUB_EVENT_NAME"] = kind
                self.assertEqual(base_commit(), base)
        os.environ["GITHUB_EVENT_NAME"] = "push"
        event.write_text(json.dumps({"before": "0" * 40}), encoding="utf-8")
        with self.assertRaisesRegex(SystemExit, "no baseline"):
            base_commit()

    def test_moving_and_copying_a_python_diagnostic(self) -> None:
        source = 'x = open("config")\n'
        base = self.save("example.py", source)
        self.save("example.py", "\n" + source)
        compare(base)
        self.save("example.py", source * 2)
        with self.assertRaisesRegex(SystemExit, r"example\.py:\d+ \[PLW1514\]") as error:
            compare(base)
        self.assertEqual(str(error.exception).count("PLW1514"), 1)

    def test_failed_tool_without_diagnostics_stops_the_comparison(self) -> None:
        with self.assertRaisesRegex(SystemExit, "failed to produce diagnostics"):
            output(Path.cwd(), sys.executable, "-c", "raise SystemExit(1)")

    def test_growth_in_same_function(self) -> None:
        source = "def count(x):\n" + "    if x:\n        x -= 1\n" * 12 + "    return x\n"
        base = self.save("count.py", source)
        self.save("count.py", source.replace("    return", "    if x:\n        x -= 1\n    return"))
        with self.assertRaisesRegex(SystemExit, r"count.py:1 \[C901\]"):
            compare(base)

    def test_rust_diagnostics_are_specific_to_each_revision(self) -> None:
        self.save("Cargo.toml", '[package]\nname="probe"\nversion="0.1.0"\nedition="2021"\n')
        source = '    let _ = std::fs::read("config");\n'
        self.save("src/lib.rs", "pub fn read() {\n" + source + "}\n")
        subprocess.run(["cargo", "generate-lockfile", "--offline"], check=True)
        git("add", "Cargo.lock")
        git("commit", "-qm", "Lock")
        base = git("rev-parse", "HEAD")
        self.save("src/lib.rs", "pub fn read() {\n" + source * 2 + "}\n")
        with self.assertRaisesRegex(SystemExit, "clippy::let_underscore_must_use"):
            compare(base)
        self.save("src/lib.rs", "pub fn read() {\n\n" + source + "}\n")
        compare(base)

    def test_registration_is_safe_but_its_callback_is_checked(self) -> None:
        for folder in ("node_modules", "code-review-graph-vscode/node_modules"):
            path = Path(folder)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.symlink_to(ROOT / folder, target_is_directory=True)
        Path("ci/lint").mkdir(parents=True)
        for name in ("eslint.config.mjs", "tsconfig.lint.json"):
            shutil.copy(ROOT / "ci/lint" / name, "ci/lint")
        git("add", "ci/lint")
        file = "code-review-graph-vscode/src/probe.ts"
        base = self.save(file, 'import { it } from "node:test";\n')
        source = 'import { it } from "node:test";\nit("case", () => { return; });\n'
        self.save(file, source)
        compare(base)
        self.save(file, source.replace("return;", "Promise.resolve(1);"))
        with self.assertRaisesRegex(SystemExit, "no-floating-promises"):
            compare(base)
