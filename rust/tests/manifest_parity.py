"""Compare installer records through both CLIs, including repair and partial removal."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from differential import verify_source


def exercise(base, command, source):
    repo = base / "repo"
    home = base / "home"
    repo.mkdir(parents=True)
    home.mkdir()
    env = {k: v for k, v in os.environ.items() if k in ("PATH", "TMPDIR", "TMP", "TEMP")}
    env.update(HOME=str(home), CODEX_HOME=str(home / ".codex"), CRG_HOME=str(home / "registry"),
               CRG_DATA_DIR=str(home / "graph"), GIT_CONFIG_GLOBAL=os.devnull,
               GIT_CONFIG_NOSYSTEM="1", NO_COLOR="1")
    if source:
        env["PYTHONPATH"] = str(source)

    def run(*args):
        proc = subprocess.run(args, env=env, cwd=repo, capture_output=True, timeout=30)
        assert proc.returncode == 0, (args, proc.stderr, proc.stdout)
        return proc.stdout

    run("git", "init", "-q", "--template=")
    run("git", "config", "core.hooksPath", ".githooks")
    manifest = repo / ".code-review-graph/install-manifest.json"
    manifest.parent.mkdir()
    manifest.write_bytes(b"{not json")
    install = [*command, "install", "--platform", "claude", "--yes"]
    uninstall = [*command, "uninstall", "--keep-data", "--yes"]
    states = {}

    def capture(label):
        raw = manifest.read_bytes()
        states[label] = raw
        return json.loads(raw)["files"]

    assert b"install-manifest.json" in run(*install, "--dry-run")
    assert manifest.read_bytes() == b"{not json"
    run(*install)
    initial = capture("repaired")
    assert {".githooks/pre-commit", ".mcp.json", ".claude/settings.json"} <= set(initial)
    assert not (home / "graph/install-manifest.json").exists()

    preserved = "notes/été.md"
    original = json.dumps({"version": 1, "files": [preserved, *initial]}).encode()
    manifest.write_bytes(original)
    os.utime(manifest, (1, 1))
    run(*install)
    assert manifest.read_bytes() == original and manifest.stat().st_mtime == 1

    run(*command, "install", "--platform", "gemini-cli", "--yes")
    merged = capture("merged")
    assert {preserved, ".gemini/settings.json", *initial} <= set(merged)
    run(*uninstall, "--dry-run")
    assert manifest.read_bytes() == states["merged"]
    run(*uninstall, "--platform", "claude")
    assert ".mcp.json" not in capture("unbound")
    run(*uninstall)
    assert capture("retained") == [preserved]

    for label, damaged in [
        ("future", b'{"version":2,"files":["other.json"]}'),
        ("mixed", b'{"version":1,"files":["other.json",null]}'),
        ("non-UTF8", bytes([255, 254])),
    ]:
        manifest.write_bytes(damaged)
        run(*install)
        assert "other.json" not in capture(label)
    manifest.unlink()
    run(*install)
    restored = capture("missing")
    assert ".claude/skills/review-changes/SKILL.md" in restored
    assert ".githooks/post-merge" in restored
    run(*uninstall)
    assert not manifest.exists()
    return states


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--upstream", type=Path, required=True)
    args = parser.parse_args()
    source = args.upstream.resolve()
    verify_source(source)
    with tempfile.TemporaryDirectory(prefix="crg-manifest-") as folder:
        base = Path(folder).resolve()
        want = exercise(base / "python", [sys.executable, "-B", "-m", "code_review_graph"], source)
        got = exercise(base / "rust", [str(args.binary.resolve())], None)
        for label, raw in want.items():
            assert raw == got[label], (label, raw, got[label])
    print(f"Matched {len(want)} install record states, dry runs, no-op reinstallation and final removal")


if __name__ == "__main__":
    main()
