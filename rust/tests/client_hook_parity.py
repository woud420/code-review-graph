"""Execute the installed Cursor and Gemini hooks with and without a graph."""

import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile

from proposal_reference import proposal_reference


CURSOR = "home/.cursor/hooks/"
GEMINI = "repo/.gemini/hooks/"
STATUS = CURSOR + "crg-session-start.sh"
PRE_COMMIT = CURSOR + "crg-pre-commit.sh"
UPDATE = CURSOR + "crg-update.sh"
GEMINI_STATUS = GEMINI + "crg-session-start.sh"
GEMINI_UPDATE = GEMINI + "crg-update.sh"

PY_MESSAGE = '''python3 -c "
import json, sys
msg = sys.stdin.read()
print(json.dumps({'message': msg, 'passed': True}))
" <<< "$output" 2>/dev/null || echo '{"passed":true}' '''
PY_UPDATE = '''python3 -c "
import json, sys
print(json.dumps({'message': 'graph updated', 'passed': True}))
" 2>/dev/null || echo '{"passed":true}' '''
PY_GEMINI = '''CRG_MSG="$msg" python3 -c '
import json,os
m=os.environ.get("CRG_MSG","")
print(json.dumps({"systemMessage":m,"suppressOutput":True}))
' 2>/dev/null || echo '{"suppressOutput": true}' '''
NATIVE_MESSAGE = '''crg hook-message <<< "$output" 2>/dev/null || '''
NATIVE_GEMINI = '''printf '%s' "$msg" | crg hook-message --gemini 2>/dev/null || '''


def literal(obj):
    return "printf '%s\\n' '" + json.dumps(obj) + "'"


EMITTERS = {
    STATUS: (PY_MESSAGE, NATIVE_MESSAGE + literal({"message": "graph not built yet\n", "passed": True})),
    PRE_COMMIT: (PY_MESSAGE, NATIVE_MESSAGE + literal({"message": "\n", "passed": True})),
    UPDATE: (PY_UPDATE, literal({"message": "graph updated", "passed": True})),
    GEMINI_STATUS: (PY_GEMINI, NATIVE_GEMINI + literal({"systemMessage": "", "suppressOutput": True})),
}


def compare_emitter(key, script, native):
    """Canonicalize only the complete, known serialization statement in four files."""
    if key in EMITTERS:
        old, new = EMITTERS[key]
        expected = (new if native else old).rstrip()
        assert script.count("\n" + expected + "\n") == 1, (key, expected, script)
        return script.replace("\n" + expected + "\n", "\n" + old.rstrip() + "\n")
    return script


def run(cmd, env, cwd, data=b""):
    result = subprocess.run(cmd, env=env, cwd=cwd, input=data, capture_output=True, timeout=45)
    assert result.returncode == 0, (cmd, result.stdout, result.stderr)
    return result


def symbols(db):
    assert db.is_file(), db
    with sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True) as conn:
        return conn.execute("SELECT kind, name, qualified_name FROM nodes ORDER BY qualified_name, kind").fetchall()


def environment(base, source, native):
    bindir = base / "bin"
    bindir.mkdir()
    for cmd in ("git", "bash", "cat", "head"):
        (bindir / cmd).symlink_to(shutil.which(cmd))
    env = {"HOME": str(base / "home"), "PATH": str(bindir), "NO_COLOR": "1",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
           "GIT_AUTHOR_NAME": "Oracle", "GIT_COMMITTER_NAME": "Oracle",
           "GIT_AUTHOR_EMAIL": "oracle@example.invalid", "GIT_COMMITTER_EMAIL": "oracle@example.invalid"}
    (base / "home").mkdir()
    if not native:
        (bindir / "python3").symlink_to(sys.executable)
        env.update(PYTHONPATH=str(source), PYTHONDONTWRITEBYTECODE="1")
    for name in ("python", "python3", "jq"):
        assert bool(shutil.which(name, path=env["PATH"])) == (not native and name == "python3")
    return env


def executions(source, binary):
    with tempfile.TemporaryDirectory(prefix="crg-client-hooks-") as directory:
        temp = Path(directory).resolve()
        source = proposal_reference(source, temp, 1249)
        base = temp / "case"
        repo = base / 'repo café 🎈'
        repo.mkdir(parents=True)
        seed_env = environment(base, source, False)
        python = [sys.executable, "-B", "-m", "code_review_graph"]
        run(["git", "init", "-q", "--template="], seed_env, repo)
        run(["git", "config", "core.hooksPath", os.devnull], seed_env, repo)
        (repo / ".gitignore").write_text("*\n!.gitignore\n!service.py\n")
        (repo / "service.py").write_text("def original():\n    return 1\n")
        run(["git", "add", "."], seed_env, repo)
        run(["git", "-c", "commit.gpgSign=false", "commit", "-qm", "seed"], seed_env, repo)
        pristine = temp / "pristine"
        shutil.copytree(repo, pristine)
        run([*python, "build", "--repo", str(repo)], seed_env, repo)
        seed_db = temp / "graph.db"
        with sqlite3.connect(repo / ".code-review-graph/graph.db") as src, sqlite3.connect(seed_db) as dest:
            src.backup(dest)
        assert "original" in {row[1] for row in symbols(seed_db)}

        observations = []
        for native, cli in ((False, python), (True, [str(binary)])):
            shutil.rmtree(base)
            shutil.copytree(pristine, repo)
            env = environment(base, source, native)
            for client in ("cursor", "gemini-cli"):
                run([*cli, "install", "--platform", client, "--repo", str(repo), "--yes"], env, repo)
            hooks = {key: (repo if key.startswith("repo/") else base / "home") / key.split("/", 1)[1]
                     for key in [*EMITTERS, GEMINI_UPDATE]}
            out = {}
            def hook(stage, key, data=b'{"event": "editor"}\n'):
                path = hooks[key]
                assert os.access(path, os.X_OK), path
                proc = run([str(path)], env, repo, data)
                assert not proc.stderr, (key, proc.stderr)
                response = json.loads(proc.stdout)
                out[(stage, key)] = (proc.returncode, proc.stdout, proc.stderr)
                return response

            missing = hook("empty", STATUS, b"invalid event")
            assert missing == {"message": "graph not built yet\n", "passed": True}, ("empty Cursor status", missing)
            blank = hook("empty", GEMINI_STATUS)
            assert blank["suppressOutput"] is True and "No graph found" in blank["systemMessage"], blank
            db = repo / ".code-review-graph/graph.db"
            assert not db.exists()
            db.parent.mkdir(exist_ok=True)
            shutil.copy2(seed_db, db)
            indexed = hook("indexed", STATUS)
            assert indexed["passed"] is True and "Nodes: 2\n" in indexed["message"] and "Edges:" in indexed["message"], indexed
            assert hook("indexed", GEMINI_STATUS) == {"systemMessage": "Nodes: 2", "suppressOutput": True}
            (repo / "service.py").write_text("def renamed():\n    return 2\n")
            brief = hook("modified", PRE_COMMIT)
            assert brief["passed"] is True and len(brief["message"].strip()) > 10, brief
            assert hook("modified", UPDATE) == {"message": "graph updated", "passed": True}
            out["after edit"] = symbols(db)
            names = {row[1] for row in out["after edit"]}
            assert "renamed" in names and "original" not in names, names
            (repo / "service.py").unlink()
            assert hook("deleted", GEMINI_UPDATE) == {"suppressOutput": True}
            out["after delete"] = symbols(db)
            assert "renamed" not in {row[1] for row in out["after delete"]}

            sample = 'quote" backslash\\ tab\t CR\r LF\n BEL\x07 DEL\x7f café🎈 $(ignored) `ignored`'
            for key in EMITTERS:
                script = hooks[key].read_text()
                compare_emitter(key, script, native)
                function = script[script.index("crg() {"):script.index("\n}", script.index("crg() {")) + 2]
                emitter = EMITTERS[key][int(native)].rstrip()
                emitted = run(["bash", "-c", function + '\noutput=$1; msg=$1\n' + emitter, "--", sample], env, repo)
                out[("escaped", key)] = (emitted.returncode, emitted.stdout, emitted.stderr)
                assert not emitted.stderr
                decoded = json.loads(emitted.stdout)
                if key == GEMINI_STATUS:
                    assert decoded == {"systemMessage": sample, "suppressOutput": True}
                elif key != UPDATE:
                    assert decoded == {"message": sample + "\n", "passed": True}

                disabled = script.replace(function, 'crg() { return 127; }')
                absent = run(["bash", "-c", disabled], env, repo)
                assert not absent.stderr
                assert json.loads(absent.stdout).get("passed" if key != GEMINI_STATUS else "suppressOutput") is True
                out[("missing launcher", key)] = (absent.returncode, absent.stdout, absent.stderr)
            observations.append(out)
        for key, expected in observations[0].items():
            assert expected == observations[1][key], (key, expected, observations[1][key])
        print(f"PASS {len(observations[0])} installed Cursor/Gemini hook observations, native PATH excludes Python and jq", flush=True)
