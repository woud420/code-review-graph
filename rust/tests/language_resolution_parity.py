"""Upgrade a merged Python graph and compare it to fresh native indexes and stdio."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from canonical_parity import read_graph
from differential import git, new_repo, verify_source
from query_parity import probe


FILES = {
    "pkg/serve.go": "package service\nfunc Serve() { localHelper() }\n"
                    "func ServeWithCallback(localHelper func()) { localHelper() }\n",
    "pkg/helper.go": "package service\nfunc localHelper() {}\n",
    "other/helper.go": "package service\nfunc localHelper() {}\n",
    "pkg/serve_test.go": 'package service\nimport "testing"\nfunc TestServe(t *testing.T) { localHelper() }\n',
    "mailer.ts": "export class Mailer {}\nexport class Unused {}\n",
    "signup.ts": 'import { Mailer as Post } from "./mailer";\nexport function signup() { return new Post(); }\n',
    "signup.test.ts": 'import * as msg from "./mailer";\ntest("delivers", () => new msg.Mailer());\n',
    "Point.java": "public record Point(int x) implements Shape {\n public Point { validate(x); }\n"
                  " public int sum() { return add(x); }\n}\n",
}


def check_queries(binary, repo, env):
    expected = {
        ("callees_of", "Serve"): ["pkg/helper.go::localHelper"],
        ("callers_of", "pkg/helper.go::localHelper"): ["pkg/serve.go::Serve", "pkg/serve_test.go::TestServe"],
        ("callers_of", "other/helper.go::localHelper"): [],
        ("tests_for", "Mailer"): ["signup.test.ts::test:delivers@L2"],
        ("callers_of", "Mailer"): ["signup.test.ts::test:delivers@L2", "signup.ts::signup"],
        ("callees_of", "Point.Point"): ["validate"],
        ("callees_of", "Point.sum"): ["add"],
    }
    cases = [("query_graph_tool", dict(pattern=p, target=t)) for p, t in expected]
    for (_, _, wire), ((pattern, target), names) in zip(probe([binary], repo, env, cases), expected.items(), strict=True):
        args = [binary, "query", pattern, target, "--repo", str(repo)]
        cli = json.loads(subprocess.check_output(args, cwd=repo, env=env, timeout=20))
        result = wire["response"]["result"]
        mcp = json.loads(result["content"][0]["text"])
        metadata = mcp.pop("_graph")
        assert metadata["head_sha"] == metadata["built_at_sha"]
        assert mcp == cli, (pattern, target, mcp, cli)
        actual = sorted(row["qualified_name"].removeprefix(f"{repo}/") for row in cli["results"])
        assert actual == names, (pattern, target, actual)


def check(directory, source, binary):
    repo = directory / "repo"
    new_repo(repo, FILES)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CRG_", "PYTHON", "FASTMCP_"))}
    env.update(CRG_HOME=str(directory / "home"), CRG_DATA_DIR=str(directory / "live"),
               PYTHONDONTWRITEBYTECODE="1", PYTHONHASHSEED="0")

    def run(command, options):
        return subprocess.check_output([*command, "--repo", str(repo)], cwd=repo, env=options,
                                       text=True, timeout=60)

    run([sys.executable, "-m", "code_review_graph", "build"], dict(env, PYTHONPATH=str(source)))
    for stage in ("adopt", "delete", "restore"):
        if stage != "adopt":
            for name in ("mailer.ts", "pkg/helper.go", "Point.java"):
                if stage == "delete":
                    (repo / name).unlink()
                else:
                    (repo / name).write_text(FILES[name])
            git(repo, "add", "-A")
            git(repo, "commit", "-qm", stage)
        run([binary, "update"], env)
        fresh = directory / stage
        run([binary, "build"], dict(env, CRG_DATA_DIR=str(fresh)))
        current = read_graph(directory / "live/graph.db", repo)
        for group, expected in read_graph(fresh / "graph.db", repo).items():
            actual = current[group]
            assert expected == actual, (stage, group, (expected - actual).most_common(3),
                                        (actual - expected).most_common(3))
        if stage != "delete":
            check_queries(binary, repo, env)
        summary = run([binary, "update"], env)
        assert "Incremental: 0 files updated" in summary, (stage, summary)
        assert current == read_graph(directory / "live/graph.db", repo)
        print(f"{stage} matched all {len(current)} fresh graph projections and stayed unchanged on repeat")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    verify_source(args.upstream.resolve())
    with tempfile.TemporaryDirectory(prefix="crg-language-resolution-") as tmp:
        check(Path(tmp).resolve(), args.upstream.resolve(), str(args.binary.resolve()))
