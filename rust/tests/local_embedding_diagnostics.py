"""Observe the unmodified query result in the reference MCP process and explain ranking failures."""
import hashlib
import json
import math
from pathlib import Path
import runpy
import sys


def observe_queries(trace):
    from code_review_graph.embeddings import EmbeddingStore, LocalEmbeddingProvider

    embed = LocalEmbeddingProvider.embed_query
    search = EmbeddingStore.search

    def record(row):
        with trace.open("a", encoding="utf-8") as out:
            print(json.dumps(row), file=out)

    def observed(provider, text):
        vector = embed(provider, text)
        record({"query": text, "device": str(provider._get_model().device), "vector": vector})
        return vector

    def observed_search(store, query, limit=20):
        hits = search(store, query, limit=limit)
        record({"query": query, "pre_rrf": hits})
        return hits

    LocalEmbeddingProvider.embed_query = observed
    EmbeddingStore.search = observed_search


def scalar_scores(vector, documents):
    norm = math.hypot(*vector)
    ranked = []
    for (qualified, _, _), doc in documents.items():
        denom = norm * math.hypot(*doc)
        finite = sum(map(math.isfinite, doc))
        score = None
        if finite == len(doc) and denom > 0 and math.isfinite(denom) and len(vector) == len(doc):
            score = math.fsum(x*y for x, y in zip(vector, doc)) / denom
        label = qualified.rsplit("::", 1)[-1]
        ranked.append((label, score, finite, len(doc)))
    ranked.sort(key=lambda item: -math.inf if item[1] is None else item[1], reverse=True)
    return ", ".join(f"{label}={score:.8f}" if score is not None else f"{label}=undefined(doc finite {n}/{size})"
                     for label, score, n, size in ranked)


def explain(key, expected, actual, py_scores, rs_scores, py_docs, rs_docs, trace, snapshot):
    from sentence_transformers import SentenceTransformer

    query = expected["query"]
    print(f"{key}: {len(query)} characters, sha256={hashlib.sha256(query.encode()).hexdigest()}", file=sys.stderr)
    for side, result, scores in (("Python", expected, py_scores), ("Rust", actual, rs_scores)):
        ids = [(row["qualified_name"], score) for row, score in zip(result["results"], scores, strict=True)]
        print(f"  {side} published {result['search_mode']} results: {ids}", file=sys.stderr)
    observations = [json.loads(line) for line in trace.read_text().splitlines()]
    records = [row for row in reversed(observations) if row["query"] == query]
    hits = next(row["pre_rrf"] for row in records if "pre_rrf" in row)
    print(f"  Python EmbeddingStore.search before rank fusion: {hits}", file=sys.stderr)
    observed = next(row for row in records if "vector" in row)
    device = observed["device"]

    def show(label, vector):
        finite = sum(map(math.isfinite, vector))
        print(f"  {label}: finite={finite}/{len(vector)} norm={math.hypot(*vector):.8g}", file=sys.stderr)
        for name, docs in (("Python", py_docs), ("Rust", rs_docs)):
            print(f"    scalar cosine against {name} docs: {scalar_scores(vector, docs)}", file=sys.stderr)

    show(f"Python MCP query on {device}", observed["vector"])
    model = SentenceTransformer(str(snapshot), device=device, local_files_only=True)
    show(f"offline recalculation on {device}", model.encode([query], show_progress_bar=False)[0].tolist())
    if device.split(":")[0] != "cpu":
        model.to("cpu")
        show("offline recalculation on cpu", model.encode([query], show_progress_bar=False)[0].tolist())


if __name__ == "__main__":
    # The child uses the pinned CLI and its default device selection. The observer
    # retains the actual vector returned by embed_query without performing another inference.
    trace = Path(sys.argv.pop(1))
    observe_queries(trace)
    runpy.run_module("code_review_graph", run_name="__main__", alter_sys=True)
