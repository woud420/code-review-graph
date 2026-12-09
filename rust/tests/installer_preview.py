"""Compare actual installer previews, including the commands the preview tells the client to run."""

import difflib
import hashlib
import json
import os
from pathlib import Path
import shlex
import sqlite3
import subprocess
import tempfile
import tomllib

from mcp_contract import WireClient, catalog


SKILL = "~/.codex/skills/code-review-graph/"
SCRIPT = "scripts/crg_readonly.py"
PYTHON_HELPER = "python3 <skill-root>/" + SCRIPT
NATIVE_HELPER = "code-review-graph readonly"
OVERRIDE_HINT = " Set `CRG_BIN` to the executable path only when it has a non-standard name/path."
HOOK_FILES = {"b/.claude/settings.json", "~/.codex/hooks.json",
              *("b/.git/hooks/" + name for name in ("pre-commit", "post-checkout", "post-merge", "post-rewrite"))}
CONFIG = {"claude": "b/.mcp.json", "codex": "~/.codex/config.toml"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def new_file(label, contents):
    # Match the pinned release's 60-line preview, including its five-line grace period.
    lines = list(difflib.unified_diff([], contents.splitlines(), "/dev/null", label, lineterm=""))
    head, body = lines[:2], lines[2:]
    if len(body) > 65:
        body = [*body[:60], f"... {len(body) - 60} more lines not shown"]
    return "\n".join(head + body)


def label(block):
    return next((line[4:] for line in block.splitlines() if line.startswith("+++ ")), None)


def body(block):
    lines = block.splitlines()
    require(lines[0] == "--- /dev/null" and lines[2].startswith("@@ -0,0 "),
            "expected a fresh installer fixture")
    require(all(line.startswith("+") for line in lines[3:]), "expected a complete addition")
    return "\n".join(line[1:] for line in lines[3:]) + "\n"


def expected_native(observation, platform, source, python, binary):
    """Translate only the pinned runtime-specific payloads. Everything else remains byte-for-byte comparable."""
    blocks = observation["stdout"].split("\n\n")
    rendered = []
    seen = set()
    assets = source / "code_review_graph/assets/code-review-graph"
    original_skill = (assets / "SKILL.md").read_text()
    native_skill = original_skill.replace("\n" + PYTHON_HELPER + " ", "\n" + NATIVE_HELPER + " ").replace(OVERRIDE_HINT, "")
    for block in blocks:
        name = label(block)
        if name:
            require(name not in seen, f"repeated preview file {name}")
            seen.add(name)
        if name == CONFIG[platform]:
            before = body(block)
            if platform == "claude":
                entry = json.loads(before)
                require(block == new_file(name, json.dumps(entry, indent=2, ensure_ascii=False) + "\n"),
                        "unrecognized reference Claude preview layout")
                server = entry["mcpServers"]["code-review-graph"]
                require([server["command"], *server["args"]] == [python, "-m", "code_review_graph", "serve"],
                        "unexpected reference MCP command")
                server.update(command=binary, args=["serve"])
                after = json.dumps(entry, indent=2, ensure_ascii=False) + "\n"
            else:
                lines = before.splitlines()
                lines[lines.index(f"command = {json.dumps(python)}")] = f"command = {json.dumps(binary)}"
                lines[lines.index('args = ["-m", "code_review_graph", "serve"]')] = 'args = ["serve"]'
                after = "\n".join(lines) + "\n"
            block = new_file(name, after)
        elif name in HOOK_FILES:
            # Rewrite only an exact quoted executable guard or an exact command prefix.
            for escaped in (False, True) if name.endswith(".json") else (False,):
                old, new = ("'" + path.replace("'", "'\"'\"'") + "'" for path in (python, binary))
                if escaped:
                    old, new = (json.dumps(value, ensure_ascii=False)[1:-1] for value in (old, new))
                block = block.replace("[ -x " + old + " ]", "[ -x " + new + " ]")
                block = block.replace(old + " -m code_review_graph ", new + " ")
        elif name == SKILL + SCRIPT:
            require(block == new_file(name, (assets / SCRIPT).read_text()), "reference helper preview changed")
            continue
        elif name == SKILL + "SKILL.md":
            require(block == new_file(name, original_skill), "reference skill preview changed")
            block = new_file(name, native_skill)
        elif name == SKILL + ".code-review-graph-managed.json":
            manifest = json.loads(body(block))
            expected = {file: hashlib.sha256((assets / file).read_bytes()).hexdigest()
                        for file in ("SKILL.md", "agents/openai.yaml", SCRIPT)}
            require(manifest["files"] == expected, "reference managed file digests changed")
            del manifest["files"][SCRIPT]
            manifest["files"]["SKILL.md"] = hashlib.sha256(native_skill.encode()).hexdigest()
            block = new_file(name, json.dumps(manifest, indent=2) + "\n")
        rendered.append(block)
    require(CONFIG[platform] in seen, "MCP configuration absent from preview")
    if platform == "codex":
        require({SKILL + SCRIPT, SKILL + "SKILL.md", SKILL + ".code-review-graph-managed.json"} <= seen,
                "missing reference read-only helper, skill or manifest")
        header = f"[dry-run] Install would change {len(seen)} file(s):"
        rendered[rendered.index(header)] = f"[dry-run] Install would change {len(seen)-1} file(s):"
    return {**observation, "stdout": "\n\n".join(rendered)}


def printed_server(raw, platform):
    blocks = {label(section): section for section in raw["stdout"].split("\n\n")}
    payload = body(blocks[CONFIG[platform]])
    return (json.loads(payload)["mcpServers"] if platform == "claude" else
            tomllib.loads(payload)["mcp_servers"])["code-review-graph"]


def witness(raw, platform, repo, source, executable, native, env):
    server = printed_server(raw, platform)
    argv = [server["command"], *server["args"]]
    require(argv == ([executable, "serve"] if native else [executable, "-m", "code_review_graph", "serve"]),
            f"wrong printed server invocation {argv!r}")
    require(server["cwd"] == str(repo) and server["type"] == "stdio", "wrong printed server cwd or transport")
    client = WireClient(argv, server["cwd"], env)
    try:
        hello = client.call("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                          "clientInfo": {"name": "preview-oracle", "version": "1"}})
        require(hello["response"]["result"]["protocolVersion"] == "2025-11-25", "bad MCP handshake")
        client.send({"method": "notifications/initialized"})
        pages, entries = catalog(client, "tools")
        require({"query_graph_tool", "list_graph_stats_tool"} <= set(entries), "missing graph tools")
        database = repo / ".code-review-graph/graph.db"
        with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True) as db:
            target = db.execute("SELECT min(n.qualified_name) FROM nodes n JOIN edges e "
                                "ON e.target_qualified=n.qualified_name WHERE e.kind='CALLS'").fetchone()[0]
        require(target, "fixture has no callable target")
        query = client.call("tools/call", {"name": "query_graph_tool", "arguments": {"pattern": "callers_of", "target": target}})
        require(query["response"]["result"]["structuredContent"]["results"],
                "printed server returned no fixture callers")
    finally:
        client.close()
    result = {"initialize": hello, "query": query, "tools": len(entries),
              "tools_list_sha256": hashlib.sha256(json.dumps(pages, sort_keys=True).encode()).hexdigest()}
    if platform == "codex":
        blocks = {label(section): section for section in raw["stdout"].split("\n\n")}
        skill = body(blocks[SKILL + "SKILL.md"])
        examples = [shlex.split(line) for line in skill.splitlines() if ' status --repo "<repo-root>"' in line]
        wanted = ([*NATIVE_HELPER.split()] if native else PYTHON_HELPER.split())
        require(examples == [[*wanted, "status", "--repo", "<repo-root>"]], "wrong printed read-only example")
        # The executable name in the documentation is resolved by a simulated install on PATH.
        with tempfile.TemporaryDirectory(prefix="crg-preview-bin-") as name:
            launch_dir = Path(name)
            (launch_dir / "code-review-graph").symlink_to(executable if native else Path(executable).with_name("code-review-graph"))
            if not native:
                (launch_dir / "python3").symlink_to(executable)
            helper_env = {**env, "PATH": str(launch_dir) + os.pathsep + env["PATH"]}
            helper_env.pop("CRG_BIN", None)
            command = [part.replace("<repo-root>", str(repo)).replace("<skill-root>", str(source / "code_review_graph/assets/code-review-graph"))
                       for part in examples[0]]
            completed = subprocess.run(command, cwd=repo, env=helper_env, capture_output=True, text=True, timeout=30)
            require(completed.returncode == 0 and json.loads(completed.stdout)["files"] > 0, "read-only status did not read the graph")
            result["readonly/status"] = {"exit": completed.returncode, "stdout": completed.stdout, "stderr": completed.stderr}
            empty = launch_dir / "empty"
            empty.mkdir()
            subprocess.run(["git", "init", "-q", str(empty)], env=helper_env, check=True)
            forbidden = subprocess.run([*command[:-3], "build", "--repo", str(empty)], cwd=empty,
                                       env=helper_env, capture_output=True, text=True, timeout=30)
            require(forbidden.returncode != 0 and not (empty / ".code-review-graph/graph.db").exists(),
                    "read-only helper allowed a build")
            result["readonly/build_rejected"] = True
    return result


def compare(reference, candidate, platform, repo, source, python, binary, env, native_env):
    try:
        require(reference["exit"] == 0, "reference preview failed")
        # Console-script shebangs can select the python3 alias of the same pinned venv.
        actual_python = Path(printed_server(reference, platform)["command"])
        require(actual_python.is_absolute() and actual_python.parent.samefile(Path(python).absolute().parent)
                and actual_python.samefile(python), "printed reference interpreter differs from the oracle")
        python = str(actual_python)
        expected = expected_native(reference, platform, source, python, binary)
        if expected != candidate:
            return {"match": False, "expected_native": expected}
        a = witness(reference, platform, repo, source, python, False, env)
        b = witness(candidate, platform, repo, source, binary, True, native_env)
        return {"match": a == b, "reference_execution": a, "native_execution": b}
    except (ValueError, IndexError, KeyError, OSError, RuntimeError, TimeoutError, subprocess.SubprocessError) as exc:
        return {"match": False, "error": repr(exc)}
