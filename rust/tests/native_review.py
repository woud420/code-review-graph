"""Check native review behavior through public CLI and MCP calls."""
import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile

from mcp_contract import WireClient


class Project:
    def __init__(self, binary, folder, files):
        self.root = folder / "project"
        self.data = folder / "data"
        self.env = dict(HOME=str(folder), CRG_HOME=str(folder / "registry"),
                        CRG_DATA_DIR=str(self.data), CRG_CONTEXT_HISTORY="1", PATH=os.defpath)
        self.binary = binary
        for filename, content in files.items():
            path = self.root / filename
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content.encode())
        self.cli("build", "-q")

    def cli(self, *args):
        return subprocess.run([self.binary, *args, "--repo", self.root], cwd=self.root,
                              env=self.env, capture_output=True, text=True, check=True, timeout=20).stdout

    def __enter__(self):
        self.wire = WireClient([str(self.binary), "serve", "--repo", str(self.root)],
                               self.root, self.env, timeout=15)
        self.wire.call("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                      "clientInfo": {"name": "native-review", "version": "1"}})
        self.wire.send({"method": "notifications/initialized"})
        return self

    def __exit__(self, *_):
        self.wire.close()

    def call(self, name, **args):
        result = self.wire.call("tools/call", {"name": name + "_tool", "arguments": {
            "repo_root": str(self.root), **args}})["response"]["result"]
        assert not result["isError"], result
        return result["structuredContent"]


def rename(binary, folder):
    files = {"aa.py": "\ufeffdef helper():\r\n    return 1\r\n",
             "zz/use.py": "from aa import helper\ndef use(): return helper()\n"}
    with Project(binary, folder, files) as project:
        preview = project.call("refactor", mode="rename", old_name="helper", new_name="renamed")
        key = preview["refactor_id"]
        dry = project.call("apply_refactor", refactor_id=key, dry_run=True)
        assert dry["edits_applied"] == 3 and len(dry["would_modify"]) == 2, dry
        locked = project.root / "zz/use.py"
        locked.chmod(0o444)
        try:
            failure = project.call("apply_refactor", refactor_id=key)
        finally:
            locked.chmod(0o644)
        assert failure["status"] == "error" and failure["edits_applied"] == 0, failure
        assert not failure["files_modified"] and not failure["files_not_restored"], failure
        for name, original in files.items():
            assert (project.root / name).read_bytes() == original.encode()
        retry = project.call("apply_refactor", refactor_id=key)
        assert retry["status"] == "ok" and retry["edits_applied"] == 3, retry
        for name, original in files.items():
            assert (project.root / name).read_bytes() == original.replace("helper", "renamed").encode()


def scores(binary, folder, filename="lib.py"):
    source = "def leaf(x): return x + 1\ndef add(x): return leaf(x)\n"
    with Project(binary, folder, {filename: source}) as project:
        report = project.call("detect_changes", changed_files=[filename])
        assert report["status"] == "ok", report
        with sqlite3.connect(project.data / "graph.db") as conn:
            flows = conn.execute("SELECT name, criticality FROM flows ORDER BY name").fetchall()
        assert flows
        return report["risk_score"], flows


def costs(binary, folder):
    project = Project(binary, folder, {"a.py": "def add(x): return x+1\n"})
    report = json.loads(project.cli("impact", "--files", "a.py"))
    entry = json.loads((project.data / "context-history.jsonl").read_text())
    delta = entry["baseline_tokens"] - entry["returned_tokens"]
    assert delta < 0 and entry["saved_tokens"] == delta
    estimate = report["context_savings"]
    assert estimate["saved_tokens"] == delta
    assert estimate["saved_percent"] == round(delta * 100 / entry["baseline_tokens"])
    assert str(delta) in project.cli("context-history", "--json")
    renderer = binary.with_name("crg-render-pr-comment")
    for count in (-1, 1):
        report = {"risk_score": 0.1, "context_savings": {"saved_tokens": count, "saved_percent": 0}}
        text = subprocess.run([renderer], input=json.dumps(report), text=True, capture_output=True,
                              env=project.env, check=True, timeout=10).stdout
        direction = "more" if count < 0 else "fewer"
        assert f"~1 {direction} tokens (~0%)" in text, text


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("--binary", type=Path, required=True)
    binary = args.parse_args().binary.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="crg-review-") as tmp:
        root = Path(tmp).resolve()
        rename(binary, root / "rename")
        costs(binary, root / "tokens")
        risk, flows = scores(binary, root / "plain")
        assert scores(binary, root / "design-system") == (risk, flows)
        assert scores(binary, root / "httpx") == (risk, flows)
        higher, sensitive = scores(binary, root / "internal", "auth/lib.py")
        assert higher > risk and sensitive[0][1] > flows[0][1]
    print("Rename failure and retry, signed token costs, location-independent risk and flows passed")


if __name__ == "__main__":
    main()
