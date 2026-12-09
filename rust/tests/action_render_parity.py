"""Compare the native standalone PR renderer with the pinned action's actual Markdown bytes."""
import argparse
import copy
import difflib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from public_parity import pinned_reference


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    upstream = args.upstream.resolve()
    pinned_reference(upstream)
    spec = importlib.util.spec_from_file_location("released_fixtures", upstream / "tests/test_action_render.py")
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)
    reference = [sys.executable, "-B", str(upstream / "scripts/render_pr_comment.py")]
    native = [str(args.binary.resolve())]
    sample = json.loads(fixture.FIXTURE.read_bytes())
    detailed = dict(sample, details=fixture._details())
    cases = 0
    with tempfile.TemporaryDirectory(prefix="crg-action-parity-") as tmp:
        cwd = Path(tmp)
        env = dict(os.environ, GITHUB_WORKSPACE=str(cwd), GITHUB_REPOSITORY="fixture/repo")
        def pair(label, payload, flags=(), status=0, exact=True, file=False):
            nonlocal cases
            cases += 1
            data = payload if isinstance(payload, bytes) else json.dumps(payload, ensure_ascii=False).encode()
            (cwd / "in").write_bytes(data)
            sink = cwd / "résumé output.md"
            def invoke(cmd):
                sink.unlink(missing_ok=True)
                paths = ["--input", "in", "--output", str(sink)] if file else []
                result = subprocess.run([*cmd, *paths, *flags], input=data, cwd=cwd, env=env, capture_output=True, timeout=30)
                artifact = sink.read_bytes() if sink.exists() else None
                return result.returncode, result.stdout, result.stderr, artifact
            expected, actual = invoke(reference), invoke(native)
            assert expected[0] == actual[0] == status, (label,expected[:3],actual[:3])
            for a,b in zip(expected[1:],actual[1:]):
                if exact and a != b:
                    diff = difflib.unified_diff((a or b"").decode().splitlines(),(b or b"").decode().splitlines())
                    raise AssertionError((label,"\n".join(diff)[:3000]))
            for body in [actual[1], actual[3]]:
                if body:
                    assert body.startswith(b"<!-- code-review-graph-report -->") and len(body) <= 60000
                    assert body.endswith(b"\n") and body.count(b"<details>")==body.count(b"</details>")
            return actual
        for title,payload,status in [("clean",b"No changes detected.\r\n",0),("empty",b"",4),
            ("malformed",b"\x01failed|\n<message>\r\n",4),("array",b"[42]",4),("empty report",{},0)]:
            pair(title,payload,status=status)
        pair("sample",sample)
        pair("file",detailed,file=True)
        pair("negative function cap",sample,["--max-functions","-1","--max-flows","-1"])
        for gate,threshold in [("high",0.7),("critical",0.85)]:
            for offset in [-0.001,0,0.001]:
                for quiet in [[],["--quiet"]]:
                    pair("risk "+gate, dict(sample,risk_score=threshold+offset),["--fail-on-risk",gate,*quiet],
                         3 if offset >= 0 else 0,file=True)
        for sections in ["",*fixture.render.DETAIL_SECTIONS,"all"," graph,GRaph, hubs ,risk, "]:
            pair("details "+sections,detailed,["--details",sections])
        pair("details absent",sample,["--details","all"])
        pair("sections missing",dict(sample,details={}),["--details","all"])
        pair("indirect/truncated",dict(fixture._indirect_report(),test_gaps_total=140,test_gaps_indirect=110,test_gaps_uncovered=30))
        pair("deletion",dict(sample,removed_symbols=[{"name":"deleted","file":"/work/repo/repo/f",
            "old_line_start":9,"risk_score":0.8,"used_by_total":7,"used_by":[{"qualified_name":"m.py::a"}]}],removed_symbols_total=12))
        hostile = copy.deepcopy(detailed)
        for item in hostile["review_priorities"]:
            item.update(qualified_name=f"{cwd}/evil|\\`<X>\x1b[31m\n{'🙂'*250}::x",file_path="/work/repo/repo/_x")
        pair("escape/overflow/unicode",hostile,["--details","all"])
        for size in [59998,59999,60000,60001]:
            result = pair(f"artifact bytes {size}",fixture.report_rendering_to_exactly(size),
                          ["--max-functions","99999"],file=True)
            assert (b"*Report truncated.*" in result[3]) == (size >= 60000)
        expanded = copy.deepcopy(detailed)
        for key,field in [("risk",None),("communities","touched"),("hubs","nodes"),("coupling","edges"),
                          ("impact","top_files"),("impact","callers"),("gaps","hotspots")]:
            rows = expanded["details"][key] if field is None else expanded["details"][key][field]
            rows *= 15
            for e in rows:
                for name in ("name","file_path","file","qualified_name","source","target","source_community","target_community"):
                    if name in e: e[name] = "法"*160
                if "callers" in e and isinstance(e["callers"],list): e["callers"] = ["文"*150]*7
        result=pair("12000 byte context",expanded,["--details","all"])[1]
        assert b"Graph context cut at 12,000 bytes" in result
        pair("input missing",b"",["--input","missing"],2)
        pair("output missing",sample,["--output","missing/out"],2)
        for invalid in [["--details","risk,invalid"],["--fail-on-risk","invalid"],["--max-flows","invalid"]]:
            pair("invalid arguments",sample,invalid,2,exact=False)
        pair("malformed risk is a failure",{"risk_score":{"unexpected":True}},status=1,exact=False)
        for field in ["changed_functions","review_priorities","affected_flows","test_gaps","removed_symbols","context_savings"]:
            pair("invalid shape "+field,{field:"invalid"},status=1,exact=False)
        pair("invalid removed users",{"removed_symbols":[{"used_by":["bad"]}]},status=1,exact=False)
        pair("boolean score",{"risk_score":True},["--fail-on-risk","high"],3)
        print(f"{cases} native/released renderer comparisons passed, including UTF-8 and both byte budgets.")


if __name__ == "__main__":
    main()
