"""Check Rust cfg variants and their call sites before and after a line shift."""

import argparse
import json
import os
from pathlib import Path
import sys
import tempfile

from canonical_parity import read_graph
from differential import new_repo, verify_source
from public_parity import run


SOURCE = """fn unix_impl() -> bool { true }
fn fallback() -> bool { false }

#[cfg(unix)]
fn current_file(fd: u32) -> bool { unix_impl() }
#[cfg(not(unix))]
fn current_file(_: u32) -> bool { fallback() }

struct Cache;
impl Cache {
    #[cfg(unix)]
    fn read(&self) -> bool { unix_impl() }
    #[cfg(not(unix))]
    fn read(&self) -> bool { fallback() }
    fn generation(&self) -> bool { self.read() && current_file(4) }
}
"""


def identities(graph):
    edges = map(json.loads, graph["edge_attributes"].elements())
    calls = [edge for edge in edges if edge[0] == "CALLS"]
    direct = {(src, dst) for _, src, dst, _, _, _, _, resolution, _ in calls if resolution == "direct"}
    variants = {}
    for _, src, name, _, _, _, tier, resolution, extra in calls:
        if src != "src/lib.rs::Cache.generation":
            continue
        assert (tier, resolution) == ("AMBIGUOUS", "unresolved"), (name, extra)
        first, second = extra["ambiguous_targets"]
        assert second.startswith(first + ":S"), (first, second)
        assert (first, "src/lib.rs::unix_impl") in direct, direct
        assert (second, "src/lib.rs::fallback") in direct, direct
        variants[name] = (first, second)
    assert set(variants) == {"read", "current_file"}, calls
    return variants


def check(source, binary):
    verify_source(source)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CRG_", "PYTHON", "GIT_"))}
    with tempfile.TemporaryDirectory(prefix="crg-rust-identity-") as tmp:
        base = Path(tmp).resolve()
        repo = base / "repo"
        new_repo(repo, {
            "Cargo.toml": '[package]\nname = "sample"\nversion = "0.1.0"\nedition = "2021"\n',
            "src/lib.rs": SOURCE,
        })
        for action in ("build", "update"):
            if action == "update":
                (repo / "src/lib.rs").write_text("// shifted\n" + SOURCE)
            snapshots = []
            for side, command in (("python", [sys.executable, "-B", "-m", "code_review_graph"]),
                                  ("native", [str(binary)])):
                data = base / side
                options = dict(env, CRG_HOME=str(data / "home"), CRG_DATA_DIR=str(data))
                if side == "python":
                    options["PYTHONPATH"] = str(source)
                result = run([*command, action, "--repo", str(repo), "--skip-postprocess"], repo, options)
                assert result["exit"] == 0, (side, action, result)
                snapshots.append(read_graph(data / "graph.db", repo))
            reference, native = snapshots
            for key, expected in reference.items():
                actual = native[key]
                assert expected == actual, (action, key, expected - actual, actual - expected)
            names = identities(reference)
            if action == "build":
                original = names
                positions = reference["symbols"]
            else:
                assert positions != reference["symbols"], "line shift was not indexed"
                assert original == names, (original, names)
    print("Rust cfg function and method identities, variant calls and ambiguous callers matched across an edit")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    check(args.upstream.resolve(), args.binary.resolve())
