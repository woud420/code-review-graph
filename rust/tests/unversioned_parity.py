"""Check filesystem ordering when building a Rust project outside version control."""
import argparse
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from canonical_parity import read_graph
from differential import verify_source


def rename_first_member(binary, root, env):
    # The first directory entry need not be lexicographically first.
    first = next((root / "app/sub").glob("*.rs"))
    first.write_text("pub fn replacement() {}\n")
    summary = subprocess.check_output(
        [binary, "update", "--repo", root], cwd=root, env=env, text=True, timeout=30
    )
    assert "Incremental: 1 files updated" in summary, summary
    fresh = root.parent / "fresh"
    subprocess.run(
        [binary, "build", "--quiet", "--repo", root, "--data-dir", fresh],
        cwd=root, env=env, check=True, timeout=30,
    )
    updated = read_graph(Path(env["CRG_DATA_DIR"]) / "graph.db", root)
    clean = read_graph(fresh / "graph.db", root)
    assert updated == clean, [k for k in clean if updated[k] != clean[k]]


def legacy_postprocess(binary, root, env):
    # Ten groups keep parent and child files together. Discovery visits z.rs
    # before inner/a.rs even when the filesystem returns alphabetical entries.
    for i in range(10):
        group = root / f"part{i}"
        (group / "inner").mkdir(parents=True)
        (group / "z.rs").write_text(f"pub fn primary{i}() {{}}\n")
        (group / "inner/a.rs").write_text(f"pub fn nested{i}() {{}}\n")
    (root / "auth.rs").write_text("pub fn start() { leaf(); }\nfn leaf() {}\n")
    data = Path(env["CRG_DATA_DIR"])
    env = dict(env, CRG_IGRAPH_LIBRARY=str(data / "absent"))
    db = data / "graph.db"
    fresh = root.parent / "legacy-clean"

    def run(command, target):
        subprocess.run(
            [binary, command, "--repo", root, "--data-dir", target],
            cwd=root, env=env, check=True, timeout=30,
        )

    run("update", data)
    run("build", fresh)
    clean = read_graph(fresh / "graph.db", root)
    assert clean["flows"] and clean["communities"]
    updated = read_graph(db, root)
    assert updated == clean, [k for k in clean if updated[k] != clean[k]]
    with sqlite3.connect(db) as conn:
        last_build = conn.execute("SELECT value FROM metadata WHERE key='last_build_type'").fetchone()
        assert last_build == ("incremental",)
        deleted = conn.execute("DELETE FROM metadata WHERE key='repo_root'")
        assert deleted.rowcount == 1
    run("postprocess", data)
    refreshed = read_graph(db, root)
    assert refreshed == clean, [k for k in clean if refreshed[k] != clean[k]]
    with sqlite3.connect(db) as conn:
        assert conn.execute("SELECT value FROM metadata WHERE key='repo_root'").fetchone() is None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary",type=Path,required=True)
    parser.add_argument("--upstream",type=Path,required=True)
    args=parser.parse_args()
    source,binary=args.upstream.resolve(),args.binary.resolve()
    verify_source(source)
    with tempfile.TemporaryDirectory(prefix="crg-unversioned-") as folder:
        base=Path(folder).resolve()
        root=base/"corpus"
        (root/".code-review-graph").mkdir(parents=True)
        for rel in ("lib.rs","core/z.rs","core/d.rs","app/b.rs","core/a.rs",
                    "app/sub/z.rs","core/sub/m.rs","app/sub/a.rs","core/sub/j.rs"):
            path=root/rel
            path.parent.mkdir(exist_ok=True,parents=True)
            path.write_text(f"pub fn name_{path.stem}() {{}}\n")
        (root/"Cargo.toml").write_text('[package]\nname="graph-check"\nversion="0.1.0"\n')
        obs=[]
        for name,command in [("reference",[sys.executable,"-m","code_review_graph"]),("native",[str(binary)])]:
            db=base/name/"graph.db"
            env={k:v for k,v in os.environ.items() if k in ("PATH","TMP","TEMP","TMPDIR")}
            env.update(HOME=str(base),CRG_DATA_DIR=str(db.parent),CRG_HOME=str(base/"registry"),
                       CRG_SERIAL_PARSE="1",PYTHONDONTWRITEBYTECODE="1",PYTHONHASHSEED="0")
            if name=="reference": env["PYTHONPATH"]=str(source)
            subprocess.run([*command,"build","--quiet","--repo",str(root)],cwd=root,env=env,check=True)
            with sqlite3.connect(db) as conn:
                order=conn.execute("SELECT qualified_name FROM nodes WHERE kind='File' ORDER BY id").fetchall()
            assert len(order)==9,order
            obs.append((order,read_graph(db,root)))
            if name == "native":
                rename_first_member(binary, root, env)
                legacy_postprocess(binary, root, env)
        assert obs[0][0]==obs[1][0],obs
        for k,wanted in obs[0][1].items(): assert wanted==obs[1][1][k],k
    print("Unversioned Rust tree: file order and all nine projections matched including legacy postprocessing")


if __name__=="__main__":
    main()
