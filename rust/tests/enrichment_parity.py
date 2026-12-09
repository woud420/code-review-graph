"""Compare optional call resolution through the released MCP and CLI entry points."""

import argparse
import os
from pathlib import Path
import sqlite3
import sys
import tempfile

from differential import git, new_repo, verify_source
from enrichment_branches import compare_branches
from enrichment_budget import compare_budget
from enrichment_mappings import compare_mappings
from enrichment_package import compare_package
from mcp_contract import WireClient
from public_parity import run

SERVICES = """class OldService:
    def authenticate(self): return True

class NewService:
    def authenticate(self): return False

def make():
    return OldService()
"""

APP = """from svc import make as factory

def run():
    s = factory()
    return s.authenticate()
"""


def edges(db):
    with sqlite3.connect(db) as conn:
        return conn.execute(
            "SELECT source_qualified,line,target_qualified,extra,target_resolution FROM edges "
            "WHERE kind='CALLS' AND (target_qualified='authenticate' OR target_qualified LIKE '%.authenticate') "
            "ORDER BY source_qualified,line,target_qualified"
        ).fetchall()


def compare(rows):
    import json
    return [(src, line, target, json.loads(extra), certainty) for src,line,target,extra,certainty in rows]


def compare_arguments(base, impls):
    project = base / "arguments"
    new_repo(project, {"shapes.py": """class DecimalReader:
    def decode(self): return 3

class YamlReader:
    def decode(self): return 4
""", "app.py": """from typing import Any
from shapes import DecimalReader as Codec, YamlReader

def candidates():
    return [item for item in [Codec()] if item.decode()]

def stream():
    return (item for item in [Codec()] if item.decode())

def values():
    return [item.decode() for item in [Codec()]]

class Mailbox:
    def __init__(self):
        self.routes: dict[str, tuple[Codec, object]] = {}
    def cancel(self, key):
        handle = None
        if key is not None:
            route = self.routes.pop(key, None)
            if route is not None:
                handle = route[0]
        if handle is not None:
            handle.decode()

def outer():
    item = YamlReader()
    return [item for item in [Codec()] if item.decode()]

def inner(value: Any):
    return value.decode()

def bridge(payload):
    return inner(value=payload)

def run():
    return bridge(Codec())

def unsupported(unused):
    return unused.decode()

class CallSite:
    def take(self, argument):
        return argument.decode()

def typed(codec: Codec):
    consumer = CallSite()
    consumer.take(codec)
"""})
    results = []
    for cmd, settings, data in impls:
        data = data.with_name(data.name + "-arguments")
        output = run([*cmd, "build", "--enrich", "--repo", str(project)], project,
                     settings | {"CRG_DATA_DIR": str(data)})
        assert output["exit"] == 0, output
        with sqlite3.connect(data / "graph.db") as db:
            results.append(db.execute(
                "SELECT source_qualified,line,target_qualified,json_extract(extra,'$.call_resolution'),"
                "target_resolution FROM edges WHERE kind='CALLS' AND "
                "(target_qualified = 'decode' OR target_qualified LIKE '%.decode') ORDER BY source_qualified"
            ).fetchall())
    assert results[0] == results[1], results
    expected = {src.split("::")[-1]: (target.split("::")[-1], via, certainty)
                for src, _, target, via, certainty in results[0]}
    assert expected == {"inner": ("DecimalReader.decode", "jedi", "direct"),
                        "CallSite.take": ("DecimalReader.decode", "jedi", "direct"),
                        "unsupported": ("decode", None, "unresolved"),
                        "candidates": ("decode", None, "unresolved"),
                        "stream": ("decode", None, "unresolved"),
                        "values": ("DecimalReader.decode", "jedi", "direct"),
                        "Mailbox.cancel": ("DecimalReader.decode", "jedi", "direct"),
                        "outer": ("YamlReader.decode", "jedi", "direct")}, expected


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--upstream", required=True, type=Path)
    p.add_argument("--binary", required=True, type=Path)
    p.add_argument("--analyzer", required=True, type=Path)
    p.add_argument("--reference-packages", type=Path)
    args = p.parse_args()
    upstream, native, analyzer = (v.resolve() for v in (args.upstream, args.binary, args.analyzer))
    verify_source(upstream)
    assert analyzer.is_file() and analyzer.name in ("pyrefly", "pyrefly.exe")
    with tempfile.TemporaryDirectory(prefix="crg-enrichment-") as tmp:
        base = Path(tmp).resolve()
        repo = base / "repo"
        new_repo(repo, {"svc.py": SERVICES, "app.py": APP, "test_app.py": APP})
        env = {k:v for k,v in os.environ.items() if not k.startswith(("CRG_","PYTHON"))}
        env.update(CRG_HOME=str(base/"registry"), CRG_PARSE_EXECUTOR="serial", PYTHONDONTWRITEBYTECODE="1")
        ref = env | {"PYTHONPATH": os.pathsep.join([str(upstream), *([str(args.reference_packages.resolve())] if args.reference_packages else [])])}
        assert run([sys.executable,"-c","import jedi"],repo,ref)["exit"] == 0
        env["PATH"] = os.pathsep.join((str(analyzer.parent),env["PATH"]))
        impls = [([sys.executable,"-m","code_review_graph"],ref,base/"ref"),([str(native)],env,base/"native")]
        clients = []
        try:
            for cmd, settings, data in impls:
                client = WireClient([*cmd,"serve","--repo",str(repo)],repo,settings | {"CRG_DATA_DIR": str(data), "CRG_ENABLE_ENRICHMENT":"1"})
                clients.append(client)
                client.call("initialize", {"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"enrichment","version":"1"}})
                client.send({"method":"notifications/initialized"})
            for phase in ("enabled","updated","no-op","ignored"):
                if phase == "updated":
                    (repo/"svc.py").write_text(SERVICES.replace("return OldService()", "return NewService()"))
                    git(repo, "add", "svc.py")
                    git(repo, "commit", "-qm", phase)
                if phase == "ignored":
                    (repo/".code-review-graphignore").write_text("svc.py\n")
                request = {"full_rebuild": phase not in ("updated", "no-op")}
                stats = []
                for client in clients:
                    result = client.call("tools/call", {"name":"build_or_update_graph_tool","arguments":request})["response"]["result"]
                    assert not result.get("isError"), result
                    stats.append(result["structuredContent"].get("jedi_enrichment"))
                assert stats[0] == stats[1], (phase, stats)
                left,right = [compare(edges(d/"graph.db")) for _,_,d in impls]
                assert left == right, (phase,left,right)
                if phase in ("enabled","updated"):
                    assert stats[0]["resolved"] == stats[0]["refined"] == 1
                    cls = "OldService" if phase == "enabled" else "NewService"
                    assert any(t.endswith(f"svc.py::{cls}.authenticate") and e["call_resolution"]=="jedi" and resolution=="direct"
                               for _,_,t,e,resolution in left)
                if phase == "no-op":
                    assert stats[0] is None
            (repo/".code-review-graphignore").unlink()
        finally:
            for client in clients:
                client.close()
        for enabled, disabled, flag in ((False,False,False),(False,False,True),(True,False,False),(True,True,True)):
            observations = []
            for cmd,settings,data in impls:
                opts = settings | {"CRG_DATA_DIR":str(data),"CRG_ENABLE_ENRICHMENT":str(int(enabled)),"CRG_DISABLE_ENRICHMENT":str(int(disabled))}
                observation = run([*cmd,"build",*(["--enrich"] if flag else [])],repo,opts)
                assert observation["exit"] == 0, observation
                observations.append(("Jedi enrichment: resolved 1 calls in 1 files" in observation["stderr"],compare(edges(data/"graph.db"))))
            assert observations[0] == observations[1] and observations[0][0] == ((enabled or flag) and not disabled), observations
        compare_budget(base, impls)
        compare_branches(base, impls)
        compare_mappings(base, impls)
        compare_arguments(base, impls)
        compare_package(upstream, native, env, ref)
        print("Python receiver calls match for opt-in, full build, incremental factory retarget, unchanged test file, no-op, ignored target, explicit disable, CLI environment precedence, cross-file argument inference, and comprehension scope.")


if __name__ == "__main__":
    main()
