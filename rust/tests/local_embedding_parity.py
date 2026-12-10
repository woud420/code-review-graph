"""Compare native CPU MiniLM inference against the pinned release's real PyTorch provider."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import contextlib
import hashlib
import math
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import shutil
import sqlite3
import struct
import subprocess
import sys
import tempfile
import threading

from local_embedding_diagnostics import explain
from mcp_contract import WireClient
from public_parity import pinned_reference


MODEL = "all-MiniLM-L6-v2"
REPO = "sentence-transformers/" + MODEL
REV = "1110a243fdf4706b3f48f1d95db1a4f5529b4d41"
FILES = ["model.safetensors", "config.json", "modules.json", "1_Pooling/config.json",
         "config_sentence_transformers.json", "sentence_bert_config.json", "special_tokens_map.json",
         "tokenizer.json", "tokenizer_config.json", "vocab.txt"]
SOURCE = '''class Invoice:
    def grand_total(self):
        """Calculate the outstanding invoice sum, including paid deposits."""
        return 1

def authenticate_user(token):
    """Verify a signed token to authorize access. Prüfe gültige Anmeldedaten."""
    return bool(token)

def parse_csv(text):
    """Read tabular records from a spreadsheet."""
    return text.splitlines()
'''


def invoke(cmd, root, env, *args, success=True):
    p = subprocess.run([*cmd, *args, "--repo", str(root)], cwd=root, env=env, timeout=180,
                       text=True, capture_output=True)
    if success:
        assert p.returncode == 0, (p.stdout, p.stderr)
    return p


def rows(db):
    with sqlite3.connect(db) as conn:
        return {(name, hash_, provider): struct.unpack("<384f", vector)
                for name, hash_, provider, vector in conn.execute(
                    "SELECT qualified_name,text_hash,provider,vector FROM embeddings ORDER BY qualified_name")}


def compare_rows(left, right):
    assert left.keys() == right.keys() and len(left) == 4
    for side, vectors in (("Python", left), ("Rust", right)):
        for (name, _, _), vector in vectors.items():
            assert all(map(math.isfinite, vector)), f"non-finite {side} document vector: {name}"
    error = max(abs(x-y) for key in left for x,y in zip(left[key], right[key], strict=True))
    assert error <= 2e-5, error
    return error


def mirror(source, requests):
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            prefix = f"/{REPO}/resolve/{REV}/"
            assert self.path.startswith(prefix)
            file = self.path[len(prefix):]
            assert file in FILES and self.headers.get("authorization") is None
            requests.append(file)
            self.send_response(200)
            self.end_headers()
            if self.server.corrupt:
                self.wfile.write(b"bad snapshot")
            else:
                with (source / file).open("rb") as stream:
                    shutil.copyfileobj(stream, self.wfile)

        def log_message(self, *args):
            pass
    return Handler


def cold_install(native, repo, env, folder, source):
    cache = folder / "mirror-cache"
    requests = []
    with ThreadingHTTPServer(("127.0.0.1", 0), mirror(source, requests)) as server:
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            settings = dict(env, HF_ENDPOINT=f"http://127.0.0.1:{server.server_port}",
                            HF_HUB_CACHE=str(cache), HF_HUB_OFFLINE="0")
            missing = invoke(native, repo, dict(settings, HF_HUB_OFFLINE="1"), "embed", success=False)
            assert missing.returncode and "offline model cache" in (missing.stderr + missing.stdout)
            assert not requests and not cache.exists()
            server.corrupt = True
            damaged = invoke(native, repo, settings, "embed", success=False)
            assert damaged.returncode and "integrity check failed" in (damaged.stderr + damaged.stdout)
            assert not list(cache.glob("models--*/refs/main"))
            requests.clear()
            server.corrupt = False
            second = folder / "second"
            second.mkdir()
            (second / "another.py").write_text("def another(): pass\n")
            invoke(native, second, settings, "build", "--skip-postprocess")
            with ThreadPoolExecutor(max_workers=2) as pool:
                futures = [pool.submit(invoke, native, r, settings, "embed") for r in [repo, second]]
                for future in futures:
                    assert "Semantic search is now active." in future.result().stdout
            assert sorted(requests) == sorted(FILES), requests
            hub = cache / ("models--" + REPO.replace("/", "--"))
            assert (hub / "refs/main").read_text() == REV
            assert {p.relative_to(hub / "snapshots" / REV).as_posix() for p in
                    (hub / "snapshots" / REV).rglob("*") if p.is_file()} == set(FILES)
            # A previously warmed Transformers cache may contain only the serialized tokenizer.
            for name in ["vocab.txt", "special_tokens_map.json"]:
                (hub / "snapshots" / REV / name).unlink()
            # Force a fresh process to load and use the verified copy without the server.
            with sqlite3.connect(repo / ".code-review-graph/graph.db") as conn:
                conn.execute("DELETE FROM embeddings")
            result = invoke(native, repo, dict(settings, HF_HUB_OFFLINE="1"), "embed")
            assert "Embedded 4 new node(s)" in result.stdout and len(requests) == len(FILES)
        finally:
            server.shutdown()
            worker.join()
    return cache


def scenario(cmd, repo, env, pristine, explicit):
    db = repo / ".code-review-graph/graph.db"
    with sqlite3.connect(db) as dest:
        pristine.backup(dest)
    with contextlib.closing(WireClient([*cmd, "serve", "--repo", str(repo)], repo, env, timeout=180)) as client:
        client.call("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                   "clientInfo": {"name": "local-vector-oracle", "version": "1"}})
        client.send({"method":"notifications/initialized"})
        def tool(name, **args):
            reply = client.call("tools/call", {"name": name, "arguments": args})["response"]["result"]
            assert not reply.get("isError"), reply
            value = reply["structuredContent"]
            assert value["status"] == "ok", value
            return value

        facts = {}
        facts["stats-empty"] = tool("list_graph_stats_tool")
        assert "install sentence-transformers" not in facts["stats-empty"]["summary"]
        assert facts["stats-empty"]["embeddings_count"] == 0
        facts["embed"] = tool("embed_graph_tool")
        assert facts["embed"]["newly_embedded"] == 4
        initial = rows(db)
        assert {key[2] for key in initial} == {"local:" + MODEL}
        assert len(set(initial.values())) == 4
        facts["cached"] = tool("embed_graph_tool", provider="local")
        assert facts["cached"]["newly_embedded"] == 0
        assert rows(db) == initial
        queries = ["authenticate_user", "verify credentials", "kontrolliere gültige Zugangsdaten",
                   ("invoice report " * 160).strip()]
        scores = {}
        for i, query in enumerate(queries):
            hit = tool("semantic_search_nodes_tool", query=query, limit=3)
            assert hit["search_mode"] in {"semantic", "hybrid"} and hit["results"], hit
            scores[f"search-{i}"] = [row.pop("score") for row in hit["results"]]
            facts[f"search-{i}"] = hit
        with sqlite3.connect(db) as conn:
            conn.execute("INSERT INTO embeddings SELECT 'orphan',vector,text_hash,provider FROM embeddings LIMIT 1")
            conn.execute("UPDATE nodes SET extra=json_set(extra,'$.docstring','Export spreadsheet rows from CSV') WHERE name='parse_csv'")
        facts["refresh"] = tool("run_postprocess_tool", flows=False, communities=False, fts=False,
                                embedding_provider="local", embedding_model=MODEL)
        assert facts["refresh"]["embeddings_refreshed"] == 1 and facts["refresh"]["embeddings_purged"] == 1
        updated = rows(db)
        assert len(initial.keys() & updated.keys()) == 3
        facts["explicit"] = tool("embed_graph_tool", provider="local", model=str(explicit))
        alias = rows(db)
        assert {key[2] for key in alias} == {"local:" + str(explicit)}
        assert facts["explicit"]["newly_embedded"] == 4
        assert any(abs(sum(x*x for x in row)-1) > 0.1 for row in alias.values())
        return facts, [initial, updated, alias], scores


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--model-dir", type=Path, help="preprovisioned pinned snapshot; otherwise download its ten assets")
    args = parser.parse_args()
    upstream = args.upstream.resolve()
    pinned_reference(upstream)
    native = [str(args.binary.resolve())]
    python = [sys.executable, "-B", "-m", "code_review_graph"]
    if args.model_dir:
        source = args.model_dir.resolve()
    else:
        from huggingface_hub import snapshot_download
        source = Path(snapshot_download(REPO, revision=REV, allow_patterns=FILES))
    with (source / "model.safetensors").open("rb") as weights:
        assert hashlib.file_digest(weights, "sha256").hexdigest() == "53aa51172d142c89d9012cce15ae4d6cc0ca6895895114379cacb4fab128d9db"
    env = {k:v for k,v in os.environ.items() if not k.startswith(
        ("CRG_", "HF_", "HUGGINGFACE_", "TRANSFORMERS_", "SENTENCE_TRANSFORMERS_", "PYTHON", "FASTMCP_"))}
    env.update(HF_HUB_DISABLE_TELEMETRY="1", OMP_NUM_THREADS="2", RAYON_NUM_THREADS="4",
               TOKENIZERS_PARALLELISM="false", NO_COLOR="1", TZ="UTC", NO_PROXY="127.0.0.1,localhost")
    with tempfile.TemporaryDirectory(prefix="crg-local-vectors-") as tmp:
        folder = Path(tmp).resolve()
        repo = folder / "repo"
        repo.mkdir()
        (repo / "billing.py").write_text(SOURCE)
        from sentence_transformers import SentenceTransformer
        base = SentenceTransformer(str(source), device="cpu", local_files_only=True)
        variant = SentenceTransformer(modules=list(base.children())[:2], prompts={"index": "Index: "},
                                      default_prompt_name="index", device="cpu")
        explicit = folder / "mean-pooled-local-model"
        variant.save_pretrained(str(explicit))
        env["CRG_HOME"] = str(folder / "registry")
        pyenv = dict(env, PYTHONPATH=str(upstream), PYTHONDONTWRITEBYTECODE="1")
        invoke(python, repo, pyenv, "build")
        with sqlite3.connect(":memory:") as pristine, sqlite3.connect(repo / ".code-review-graph/graph.db") as conn:
            conn.execute("UPDATE metadata SET value='2099-01-01T00:00:00+00:00' WHERE key='last_updated'")
            conn.commit()
            conn.backup(pristine)
            cache = cold_install(native, repo, env, folder, source)
            shared = dict(HF_HUB_CACHE=str(cache), HF_HUB_OFFLINE="1")
            trace = folder / "oracle-queries.jsonl"
            observer = [sys.executable, "-B", str(Path(__file__).with_name("local_embedding_diagnostics.py").resolve()), str(trace)]
            expected, py_rows, py_scores = scenario(observer, repo, dict(pyenv, **shared), pristine, explicit)
            actual, rs_rows, rs_scores = scenario(native, repo, dict(env, **shared), pristine, explicit)
        assert py_scores.keys() == rs_scores.keys()
        score_errors = []
        for key in expected:
            if key in py_scores:
                left, right = py_scores[key], rs_scores[key]
                finite = all(map(math.isfinite, left + right))
                errors = [abs(a-b) for a,b in zip(left, right)]
                if (expected[key] != actual[key] or len(left) != len(right) or not finite
                        or max(errors, default=0) > 2e-5):
                    snapshot = cache / ("models--" + REPO.replace("/", "--")) / "snapshots" / REV
                    try:
                        explain(key, expected[key], actual[key], left, right, py_rows[0], rs_rows[0], trace, snapshot)
                    except Exception as error:
                        print(f"{key}: additional diagnostics unavailable: {error!r}", file=sys.stderr)
                    raise AssertionError(f"{key}: public search result or score mismatch")
                score_errors.extend(errors)
            else:
                assert expected[key] == actual[key], (key, expected[key], actual[key])
        delta = max(compare_rows(a, b) for a, b in zip(py_rows, rs_rows, strict=True))
        score_delta = max(score_errors)
        print(f"{len(expected)} public operations, 4 nodes × 384 components × 3 snapshots, "
              f"{len(score_errors)} ranked scores; max |Δ| vectors {delta:.3g}, scores {score_delta:.3g}. "
              "Offline, integrity rejection, concurrent cold installation, and cache reuse passed.")


if __name__ == "__main__":
    main()
