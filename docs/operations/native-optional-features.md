# Native optional features

These feature flags and parity commands supplement the [native installation](native-installation.md) and [verification](native-verification.md) guides.

## Local CPU embeddings

Build with `cargo build --release --locked --features local-embeddings` and run `code-review-graph embed --repo .`. The native binary tokenizes code descriptions, runs BERT inference with Candle and stores the 384-dimensional vectors in the graph database. On first use it downloads the ten model assets for revision `1110a243fdf4706b3f48f1d95db1a4f5529b4d41` of [all-MiniLM-L6-v2](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/tree/1110a243fdf4706b3f48f1d95db1a4f5529b4d41), including the 91 MB weights. Downloads are serialized and verified against pinned SHA-256 checksums. Set `HF_HUB_CACHE` to select the cache and `HF_HUB_OFFLINE=1` to require its use. Code and queries stay on the local machine.

Use `--provider local --model /path/to/model` or `CRG_EMBEDDING_MODEL` for another local model. A compatible Sentence Transformers directory contains a BERT encoder with safetensors weights, a serialized tokenizer, mean-token pooling and optional L2 normalization. Other architectures, custom Python modules, quantized weights and automatic downloads of other models are outside this implementation.

`make local-embedding-parity REFERENCE=/path/to/reference PYTHON=/path/to/embedding-oracle/bin/python` compares the CLI, stored floats, MCP search scores, model changes and refreshes against the pinned Python release with its embeddings extra. Set `LOCAL_EMBEDDING_MODEL_DIR` to an existing copy of the pinned snapshot to run offline.

## Optional Google embeddings

Build with `cargo build --release --locked --features google-embeddings` for the Gemini Developer API. Select it with `embed --provider google` and set `GOOGLE_API_KEY`. The native client supports `GOOGLE_GEMINI_BASE_URL`, batches of 100 documents, query embeddings, transient retries and cache refreshes.

`make google-embedding-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python` compares the Google protocol and SQLite rows using a loopback server and a fixture key. Install the pinned reference’s Google extra or set `GOOGLE_REFERENCE_PACKAGES` to its SDK directory.

## Optional token verification

Build with `cargo build --release --locked --features tokenizer` to measure `update --brief --verify` and `detect-changes --brief --verify` with the bundled cl100k_base vocabulary. Token counting runs offline inside the native binary. `make tokenizer-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python TOKENIZER_REFERENCE_PACKAGES=/path/to/tiktoken-packages` compares the default and feature-enabled builds. CI installs `tiktoken==0.14.0` into this separate directory and uses the checksum-verified vocabulary from Cargo’s registry cache.

## Optional SVG export

Build the native renderer with `cargo build --release --locked --features svg`. The resulting `code-review-graph visualize --format svg` command writes `.code-review-graph/graph.svg` entirely offline. It draws directed edges, colors nodes by kind and shows labels on graphs of up to 100 nodes. Below 500 nodes it uses the reference spring layout with seed 42. Starting at 500 nodes it minimizes the NetworkX layout energy with L-BFGS-B and the same seed. The native SVG uses its own markup, typefaces and margins.

`make svg-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python` compares rendered XML, normalized node positions and repeatability on six graph sizes, including the 500-node switch from the force layout to the energy minimizer. Building the optional native solver requires a C compiler and libclang. The comparison needs Matplotlib, NumPy and SciPy in the reference environment. Set `SVG_REFERENCE_PACKAGES` if these are installed in a separate site-packages directory.


## Leiden community detection

Build with `cargo build --release --locked --features leiden` while the igraph 1.0.0 development headers are visible to `pkg-config`. The native binary loads libigraph on the first community operation. For installations outside the system loader path, set `CRG_IGRAPH_LIBRARY` to the absolute shared library path. Set `CRG_LEIDEN_SEED` to select a reproducible partition (default `42`). When the optional backend is unavailable, community detection groups symbols by directory.

To compare community assignments against Python, install the reference's locked `communities` extra and run `make leiden-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python`. The test compares memberships, IDs, scores, names, nested splits and file-group fallback across multiple seeds. For Subversion, `make svn-parity` compares full builds, updates and review reports against an isolated repository created with `svnadmin`.


## Optional Python call resolution

Put the native Pyrefly 1.5.3 executable on PATH and pass `build --enrich` or set `CRG_ENABLE_ENRICHMENT=1`. The indexer traces calls on lowercase Python receivers, including factory results across imports. For untyped parameters it follows argument bindings across project calls and accepts a method when the incoming class evidence identifies one project class. It skips interpreter discovery. The SQLite resolver label remains `jedi` for consumers of the released graph format.

`make enrichment-parity` compares opt-in CLI and MCP builds with upstream Jedi, including incremental factory changes, import aliases, argument forwarding, comprehension scopes and ignored targets. Set `PYREFLY` to the native executable and install the reference's `enrichment` extra.

The package comparison runs the pinned release's ordered Jedi queries. It checks every enriched caller, line and target, then compares every stored call's endpoints, source location, resolution, confidence and evidence. It checks the raw graph, deferred postprocessing and an ordinary full build, including the reported counts of resolved endpoints. The Rust resolver accounts for earlier container writes, typed dictionary operations and conditional assignments. Differential fixtures check when a later query still resolves and when the reference's inference budget runs out. Run `code-review-graph build --enrich` to refresh an index created with an earlier resolver.
