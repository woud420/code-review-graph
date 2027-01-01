"""Exercise production and test targets against a real Git tree and Clippy."""

import os
import subprocess
import tempfile
import unittest
from contextlib import chdir
from pathlib import Path
from unittest.mock import patch

from new_code import compare, git

SAMPLE = """pub fn read(value: Option<u32>) {
    println!("{}", value.unwrap());
    if value.expect("fixture") == 0 { std::process::exit(1); }
}
"""


class ProductionPolicy(unittest.TestCase):
    def test_existing_code_and_test_helpers_are_exempt_but_new_calls_fail(self) -> None:
        with (
            tempfile.TemporaryDirectory() as directory,
            chdir(directory),
            patch.dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull),
        ):
            # A Git hook may pass its own work tree or index to this test.
            for name in git("rev-parse", "--local-env-vars").splitlines():
                os.environ.pop(name, None)
            git("init", "-q")
            git("config", "core.hooksPath", os.devnull)
            path = Path(".")
            path.joinpath("src").mkdir(parents=True)
            path.joinpath("Cargo.toml").write_text(
                '[package]\nname="probe"\nversion="0.1.0"\nedition="2021"\n'
                '[features]\nsvg=[]\n',
                encoding="utf-8",
            )
            source = path / "src/lib.rs"
            source.write_text(SAMPLE, encoding="utf-8")
            subprocess.run(
                ["cargo", "generate-lockfile", "--offline"], cwd=path, check=True
            )
            git("add", ".")
            base = git("write-tree")

            # A file added on just one side must still compare against the old crate.
            tests = path / "tests/helper.rs"
            tests.parent.mkdir()
            tests.write_text(SAMPLE, encoding="utf-8")
            git("add", str(tests))
            compare(base)
            source.write_text(
                "#[cfg(test)]\nmod tests {\n" + SAMPLE + "}\n" + SAMPLE,
                encoding="utf-8",
            )
            compare(base)
            for gate in ('#[cfg(feature = "svg")]\n', '#[cfg(not(feature = "svg"))]\n'):
                with self.subTest(gate=gate):
                    source.write_text(
                        SAMPLE + gate + SAMPLE.replace("fn read", "fn extra"),
                        encoding="utf-8",
                    )
                    with self.assertRaises(SystemExit) as failure:
                        compare(base)
                    for rule in (
                        "unwrap_used",
                        "expect_used",
                        "print_stdout",
                        "exit",
                    ):
                        self.assertIn(f"clippy::{rule}", str(failure.exception))
