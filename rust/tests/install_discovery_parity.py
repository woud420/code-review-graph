"""Check which installed files enter the index and an automatically discovered review."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile

from differential import git, new_repo, write_tree
from proposal_reference import proposal_reference
from public_parity import pinned_reference, run


def check(binary, source):
    pinned_reference(source)
    with tempfile.TemporaryDirectory(prefix="crg-discovery-") as folder:
        base = Path(folder).resolve()
        source = proposal_reference(source, base, 1249)
        root = base / "project"
        files = {"app.py": "def app(): return 1\n"}
        new_repo(root, {**files, ".gitignore": ".code-review-graph/\n"})
        git(root, "commit", "--allow-empty", "-qm", "baseline")
        installed = {
            ".mcp.json": '{"mcpServers": {}}\n',
            ".claude/settings.json": '{"hooks": {}}\n',
            "hooks/écho.sh": "#!/bin/sh\necho hello\n",
        }
        write_tree(root, {**installed, "feature.py": "def feature(): return 2\n"})
        manifest = root / ".code-review-graph/install-manifest.json"
        manifest.parent.mkdir()
        entries = ["./.mcp.json", ".claude/settings.json", "hooks//écho.sh", "", 3]
        valid = json.dumps({"version": 1, "files": entries})

        def compare(expected, *, operation="build", review=True, warning=False):
            reports = []
            for name, command in (("reference", [sys.executable, "-B", "-m", "code_review_graph"]),
                                  ("native", [str(binary)])):
                home = base / f"{root.name}-{name}"
                home.mkdir(exist_ok=True)
                env = dict(PATH=os.environ["PATH"], HOME=str(home), CRG_HOME=str(home / "registry"),
                           CRG_DATA_DIR=str(home / "data"), PYTHONHASHSEED="0", NO_COLOR="1",
                           GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
                if name == "reference":
                    env["PYTHONPATH"] = str(source)
                built = run(command + [operation], root, env)
                assert built["exit"] == 0, built
                if warning:
                    assert "install-manifest.json" in built["stderr"], built
                with sqlite3.connect(home / "data/graph.db") as db:
                    paths = {str(Path(p).relative_to(root)) for p, in
                             db.execute("SELECT file_path FROM nodes WHERE kind='File'")}
                assert paths == expected, (name, operation, paths, expected)
                if review:
                    result = run(command + ["detect-changes", "--base", "HEAD", "--brief"], root, env)
                    assert result["exit"] == 0 and "Analyzed" in result["stdout"], result
                    reports.append(result["stdout"])
            if review:
                assert reports[0] == reports[1], reports

        personal = {"feature.py", "app.py"}
        manifest.write_text(valid)
        compare(personal)
        git(root, "add", ".mcp.json")
        compare(personal | {".mcp.json"}, operation="update")
        git(root, "commit", "-qm", "adopt settings")
        (root / ".mcp.json").write_text('{"mcpServers": {"other": {}}}\n')
        compare(personal | {".mcp.json"})
        for broken in ("not JSON", '{"version":2,"files":["hooks/écho.sh"]}'):
            manifest.write_text(broken)
            compare(personal | installed.keys(), warning=True)
        manifest.write_text(valid)
        root = base / "plain"
        write_tree(root, {**files, **installed, ".code-review-graph/install-manifest.json": valid})
        compare({"app.py"}, review=False)
    print("Install discovery matched for untracked, staged, committed, damaged and unversioned files.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--upstream", type=Path, required=True)
    args = parser.parse_args()
    check(args.binary.resolve(), args.upstream.resolve())
