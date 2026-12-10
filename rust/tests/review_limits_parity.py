"""Compare the bounded review payload and its token estimate on both graph formats."""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from detect_parity import calls
from public_parity import pinned_reference


def compare(repo, output, binary, upstream):
    pinned_reference(upstream)
    repo.mkdir()
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                    "commit", "--allow-empty", "-qm", "base"], cwd=repo, check=True)
    # Leave enough file text for both truncated responses to save a measurable number of tokens.
    notes = "# " + "implementation detail " * 90
    (repo / "tasks.py").write_text("\n".join(f"{notes}\ndef task_{i}():\n    return {i}\n" for i in range(160)))
    (repo / "uses.py").write_text("\n".join(f"from tasks import task_{i}\ndef use_{i}():\n    return task_{i}()\n"
                                           for i in range(160)))
    args = {"changed_files": ["tasks.py"], "base": "HEAD", "include_source": False}
    limits = ({}, {"max_results": 7}, {"max_results": 100}, {"max_results": 1000})
    cases = [("get_review_context_tool", {**args, **opts}) for opts in limits]
    commands = ([sys.executable, "-P", "-m", "code_review_graph"], [str(binary)])
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PYTHON", "CRG_", "FASTMCP_"))}
    env.update(HOME=str(output), CRG_HOME=str(output / "registry"), PYTHONPATH=str(upstream),
               PYTHONDONTWRITEBYTECODE="1", NO_COLOR="1", TZ="UTC")
    for writer, command in enumerate(commands):
        env["CRG_DATA_DIR"] = str(output / f"data-{writer}")
        subprocess.run([*command, "build", "--repo", str(repo)], cwd=repo, env=env, check=True, timeout=90)
        series = []
        for cmd in commands:
            results = [wire["response"]["result"]["structuredContent"] for wire in calls(cmd, repo, env, cases)]
            for result, (nodes, edges) in zip(results, [(100, 100), (7, 7), (100, 100), (100, 150)], strict=True):
                graph = result["context"]["graph"]
                assert len(graph["changed_nodes"]) == len(graph["impacted_nodes"]) == nodes
                assert len(graph["edges"]) == edges < graph["edges_total"]
                assert graph["changed_nodes_total"] > 150 and graph["impacted_nodes_total"] > 150
            assert results[1]["context_savings"]["saved_tokens"] > results[0]["context_savings"]["saved_tokens"] > 0
            series.append([(r["summary"], r["context"], r["context_savings"]) for r in results])
        assert series[0] == series[1], f"review context differed on index {writer}"
    print("Review summaries, nodes, edges and savings match at default, explicit and oversized limits on both indexes.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--upstream", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="crg-review-limits-") as tmp:
        root = Path(tmp).resolve()
        compare(root / "repo", root, args.binary.resolve(), args.upstream.resolve())
