"""Exercise the composite Action's actual run scripts with only native executables on PATH."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from proposal_reference import proposal_reference

import yaml

from action_artifact import compare_validators
from public_parity import pinned_reference


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream",type=Path,required=True)
    parser.add_argument("--binary",type=Path,required=True)
    parser.add_argument("--renderer",type=Path,required=True)
    args = parser.parse_args()
    upstream = args.upstream.resolve()
    pinned_reference(upstream)
    source = Path(__file__).resolve().parents[2]
    manifest = yaml.safe_load((source / "action.yml").read_text())
    steps = {s["name"]:s for s in manifest["runs"]["steps"]}
    installer = steps["Install native code-review-graph"]
    assert installer["working-directory"] == "${{ github.action_path }}"
    assert "cargo install --locked --path rust" in installer["run"]
    with tempfile.TemporaryDirectory(prefix="crg-action-runtime-") as tmp:
        folder = Path(tmp).resolve()
        signed = proposal_reference(upstream, folder, 1249)
        repo, tools = folder/"consumer", folder/"bin"
        repo.mkdir()
        tools.mkdir()
        for name, path in [("code-review-graph",args.binary),("crg-render-pr-comment",args.renderer),
                           ("bash",shutil.which("bash")),("git",shutil.which("git"))]:
            (tools/name).symlink_to(Path(path).resolve())
        env = {k:v for k,v in os.environ.items() if k in {"TMPDIR","LANG","LC_ALL","SYSTEMROOT"}}
        env.update(PATH=str(tools),HOME=str(folder),RUNNER_TEMP=str(folder),GITHUB_ACTION_PATH=str(source),
                   GITHUB_ENV=str(folder/"env"),GITHUB_OUTPUT=str(folder/"outputs"),GITHUB_WORKSPACE=str(repo),
                   GITHUB_REPOSITORY="sample/consumer",CRG_HOME=str(folder/"registry"),BASE_REF="",NO_COLOR="1")
        def git(*args):
            subprocess.run([str(tools/"git"),*args],cwd=repo,env=env,check=True,capture_output=True)
        def step(name, extra=None, expect=0):
            proc = subprocess.run([str(tools/"bash"),"-eu","-o","pipefail","-c",steps[name]["run"]],
                                  cwd=repo,env={**env,**(extra or {})},capture_output=True,text=True,timeout=90)
            assert proc.returncode == expect,(name,proc.stdout,proc.stderr)
            return proc
        git("init","-q")
        git("config","user.name","Fixture")
        git("config","user.email","test@example.invalid")
        billing = repo/"bill.py"
        billing.write_text("def total(a):\n    return a\n\ndef receipt(a):\n    return total(a)\n")
        git("add","bill.py"); git("commit","-qm","base")
        billing.write_text(billing.read_text().replace("return a\n","return a * 1.2\n",1))
        git("add","bill.py"); git("commit","-qm","change tax calculation")
        step("Resolve diff base")
        assert (folder/"env").read_text() == "CRG_BASE=HEAD~1\n"
        env.update(CRG_BASE="HEAD~1")
        cases = 0
        for detail in ["","risk,impact"]:
            env["REPORT_DETAILS"] = detail
            build = step("Build or update the graph")
            assert ("Full build:" if not cases else "Incremental:") in build.stdout, build
            step("Run risk-scored change analysis")
            data = (folder/"crg-report.json").read_bytes()
            parsed = json.loads(data)
            assert parsed["changed_functions"] and any(e["name"]=="total" for e in parsed["changed_functions"]), parsed
            step("Render markdown report")
            assert "RENDER_STATUS=0\n" in (folder/"env").read_text()
            assert (folder/"outputs").read_text().splitlines()[-1] == f"comment-file={folder}/crg-comment.md"
            reference = [sys.executable,"-B",str(signed/"scripts/render_pr_comment.py")]
            if detail: reference += ["--details",detail]
            expected = subprocess.run(reference,input=data,cwd=repo,env=env,check=True,capture_output=True).stdout
            assert expected==(folder/"crg-comment.md").read_bytes()
            step("Fail when the analysis did not run",{"RENDER_STATUS":"0"})
            breach = parsed["risk_score"] >= 0.7
            step("Enforce risk gate",{"FAIL_ON_RISK":"high"},expect=3 if breach else 0)
            cases += 1
        compare_validators(source, upstream, (folder/"crg-comment.md").read_bytes())
        (folder/"crg-report.json").write_bytes(b"analysis interrupted")
        step("Render markdown report")
        assert (folder/"env").read_text().splitlines()[-1]=="RENDER_STATUS=4"
        assert b"has not been reviewed" in (folder/"crg-comment.md").read_bytes()
        step("Fail when the analysis did not run",{"RENDER_STATUS":"4"},expect=1)
        print(f"{cases} native Action runs (fresh and cached) matched the release renderer; failed-analysis gate passed. PATH contained native tools, Bash and Git.")


if __name__ == "__main__":
    main()
