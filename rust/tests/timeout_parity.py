"""Exercise real MCP deadlines without relying on the speed of a repository scan."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

from differential import new_repo
from mcp_contract import WireClient
from public_parity import FILES, pinned_reference


GIT = r"""#!/bin/sh
case "$*" in
*"rev-parse --abbrev-ref HEAD"|*"rev-parse HEAD --abbrev-ref HEAD")
    sleep 1.2
    touch "$DELAY/branch"
    ;;
diff\ *)
    touch "$DELAY/diff"
    if [ "$CRG_TOOL_TIMEOUT" = "0" ]; then
        sleep 1.2
        touch "$DELAY/unbounded"
    else
        while [ -d "$DELAY" ] && [ ! -e "$DELAY/release" ]; do sleep 0.05; done
    fi
    ;;
esac
exec "$REAL_GIT" "$@"
"""


def invoke(client, name, **arguments):
    reply = client.call("tools/call", {"name": name, "arguments": arguments})["response"]["result"]
    assert not reply.get("isError") and "structuredContent" in reply, reply
    data = reply["structuredContent"]
    assert json.loads(reply["content"][0]["text"]) == data
    return data


@contextmanager
def session(command, repo, env):
    client = WireClient([*command, "serve", "--repo", str(repo)], repo, env)
    try:
        client.call("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                   "clientInfo": {"name": "deadline-oracle", "version": "1"}})
        client.send({"method": "notifications/initialized"})
        yield client
    finally:
        (Path(env["DELAY"]) / "release").touch()
        client.close()


def exercise(command, repo, folder, env):
    folder.mkdir()
    shim = folder / "git"
    shim.write_text(GIT)
    shim.chmod(0o755)
    env.update(REAL_GIT=shutil.which("git"), DELAY=str(folder),
               PATH=str(folder) + os.pathsep + env["PATH"], CRG_TOOL_TIMEOUT="1",
               CRG_DISCOVERY_TIMEOUT="10", CRG_HOME=str(folder / "home"),
               CRG_DATA_DIR=str(folder / "data"))
    timeouts = []
    with session(command, repo, env) as client:
        built = invoke(client, "build_or_update_graph_tool", full_rebuild=True, postprocess="none")
        assert built["status"] == "ok" and (folder / "branch").is_file(), built
        for tool in ("detect_changes_tool", "get_impact_radius_tool"):
            data = invoke(client, tool, base="HEAD", repo_root=str(repo))
            assert (folder / "diff").is_file(), data
            (folder / "diff").unlink()
            assert data["status"] == "error" and f"{tool} timed out after 1s." in data["error"], data
            graph = data["_graph"]
            assert graph.pop("updated_at") == built["_graph"]["updated_at"]
            assert graph.pop("age_seconds") >= 0 and graph["head_matches_build"]
            timeouts.append(data)
        # Readers have not finished. Their abandoned answers must not reach this call.
        assert invoke(client, "list_graph_stats_tool")["status"] == "ok"
    with session(command, repo, dict(env, CRG_TOOL_TIMEOUT="0")) as client:
        completed = invoke(client, "detect_changes_tool", base="HEAD")
        assert completed["status"] == "ok" and (folder / "unbounded").is_file(), completed
    return timeouts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    source = args.upstream.resolve()
    pinned_reference(source)
    with tempfile.TemporaryDirectory(prefix="crg-deadline-") as tmp:
        root = Path(tmp).resolve()
        repo = root / "repo"
        new_repo(repo, FILES)
        env = {k: v for k, v in os.environ.items() if not k.startswith(("CRG_", "PYTHON", "FASTMCP_"))}
        expected = exercise([sys.executable, "-B", "-m", "code_review_graph"], repo,
                            root / "python", dict(env, PYTHONPATH=str(source)))
        actual = exercise([str(args.binary.resolve())], repo, root / "native", env)
        assert actual == expected, (actual, expected)
    print("MCP read timeouts, recovery, graph provenance and unbounded build matched")


if __name__ == "__main__":
    main()
