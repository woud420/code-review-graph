# Native code-review-graph

Build at the repository root with the pinned Rust toolchain. Cargo compiles SQLite and the Tree-sitter parsers into the executable. The native build, formatter, linter, and process tests run without a Python installation.

```sh
make check
make build
target/release/code-review-graph build --repo /absolute/path/to/project
target/release/code-review-graph status --json --repo /absolute/path/to/project
target/release/code-review-graph query callers_of my_function --repo /absolute/path/to/project
target/release/code-review-graph serve --repo /absolute/path/to/project
```

## Install with Homebrew

The [Homebrew tap](https://github.com/woud420/homebrew-tap) supports Apple Silicon and x86-64 Linux. It installs the CLI, daemon, PR comment renderer and full grammar pack. These standard builds run without Python. The optional local embedding builds are separate workflow artifacts.

```sh
brew install woud420/tap/code-review-graph
brew test woud420/tap/code-review-graph
command -v code-review-graph
echo "$(brew --prefix)/bin/code-review-graph"
```

If the last two paths differ, check for an older command earlier on PATH. Use the absolute path from the final command as the Codex MCP server command with the argument `serve`. Restart the server after changing its command or upgrading the package. To upgrade, run `brew update` followed by `brew upgrade woud420/tap/code-review-graph`.

## Publish a native build

From a native commit containing [the release workflow](../.github/workflows/native-release.yml), push a new annotated tag named `native-vMAJOR.MINOR.PATCH.BUILD` to the fork. The first three numbers must match the CLI's `--version`. Start the package build number at 1 for each version and increase it for subsequent native builds. Never move an existing release tag.

The tag runs the full Rust port workflow. Once it passes, the release workflow checks the CLI version on each platform, confirms the tag still points to the tested commit, and publishes the two standard archives and `SHA256SUMS`. Edits to the workflow on `codex/native-*` branches exercise the gate and package checks without publishing. The first release, [native-v2.4.0.1](https://github.com/woud420/code-review-graph/releases/tag/native-v2.4.0.1), used the verified archives from the earlier run on commit `1f20b35`.

The [tap updater](https://github.com/woud420/homebrew-tap/actions/workflows/update-code-review-graph.yml) checks every six hours. To request a check immediately after publication, run `gh workflow run update-code-review-graph.yml --repo woud420/homebrew-tap --ref main`. It verifies checksums and tests both platforms before committing an upgrade. Each repository uses its own workflow token.

## Use a prebuilt binary

Open a successful [Rust workflow run on the fork](https://github.com/woud420/code-review-graph/actions/workflows/rust.yml?query=branch%3Arust-port-proof). Under **Artifacts**, download `code-review-graph-macOS-ARM64` for Apple Silicon or `code-review-graph-Linux-X64` for x86-64 Linux. Unzip the download, then extract its `.tar.gz` in a directory you intend to keep. It contains the CLI, `crg-daemon` and the Action's `crg-render-pr-comment`.

For on-device semantic search, choose the artifact for your platform ending in `-local-embeddings`. It includes the same commands and grammars plus CPU inference for supported models. Run `code-review-graph embed --repo /absolute/path/to/project --provider local` to create the vectors. The first use downloads the pinned MiniLM model. [Model formats and offline use](#local-cpu-embeddings)

From that directory, run the following against your project. The preview shows which launcher Codex will use. Run the same install command without `--dry-run` to apply it, then restart the graph server in your client.

```sh
./code-review-graph build --repo /absolute/path/to/project
./code-review-graph status --json --repo /absolute/path/to/project
./code-review-graph install --platform codex --no-hooks --no-skills --no-instructions --dry-run --repo /absolute/path/to/project
```

The installer records the absolute path of the executable you run. If you move it, repeat the install command from its new directory. GitHub expires Actions artifacts. The Cargo installation in the [project README](../README.md#quick-start) builds the same branch from source.

Run `cargo package --locked -p code-review-graph-rs` to create the Cargo source archive. The Docker image contains the CLI, daemon, Git and CA certificates. Its smoke test indexes a Rust repository and reads the result with Python absent from the image.

The public binary reads the upstream v15 SQLite format. The upgrade tests open indexes created by releases 2.3.7, 2.3.8 and 2.3.9. They compare preserved node IDs, query results, read-only protection, and upgrades triggered by the first status, update, postprocess or forget command. To try a fresh native index alongside an existing one, set `CRG_DATA_DIR` to a separate directory for every command in the session. The public writer uses a second file in that directory to cache parsed facts. Writes use the upstream `write.lock`, and a failed update rolls back its changes to the public graph.

Use `--skip-flows` for a build with signatures and text search. Use `--skip-postprocess` for the raw graph. For MCP over stdio, configure the executable as the command with arguments `["serve", "--repo", "/absolute/path/to/project"]`. Its tool list reports the operations currently implemented.

The earlier `code-review-graph-rs` binary exposes the original proof interface. It stores a separate index in `.code-review-graph-rs/graph.db`. Its `query callers-of` and `query callees-of` commands report distinct symbols. The public binary's `query callers_of` and `query callees_of` also expose the individual call sites.

To index Erlang, Markdown, BibTeX or LaTeX, copy the relevant configuration from the upstream examples into `.code-review-graph/languages.toml` and run `code-review-graph build`. These four grammars ship in the binary. The configuration selects the file extensions and the syntax to index, including Erlang calls and imports, Markdown headings, BibTeX citation keys, and LaTeX sections and commands. Custom languages can also reuse the other grammars compiled into the binary. [Upstream configuration and examples](https://github.com/tirth8205/code-review-graph/blob/7ba9d17ab6fd281026b914d8da4c0dc98d013474/docs/CUSTOM_LANGUAGES.md).

Native Linux and macOS release builds include all 173 custom grammar names provided by the pinned Python language pack. This applies to `make build`, direct `cargo install`, the GitHub Action, the VS Code installer and the container. Each parser is linked into the executable. A repository’s `languages.toml` selects names from that compiled registry. ABI versions 13, 14 and 15 are covered by the native inventory test. [Grammar list and original grammar projects](grammar-pack/UPSTREAM.md).

The first full build reads the pinned 51.4 MB source archive, verifies its SHA-256 and compiles the generated C parsers. It needs a C compiler, Bash, tar, curl and platform binary tools (Xcode Command Line Tools on macOS or binutils and a C toolchain on Linux). The source and compiled archive cache defaults to `$CARGO_HOME/crg-grammar-cache`, or `~/.cargo/crg-grammar-cache`. Set `CRG_GRAMMAR_CACHE` to an absolute path to relocate it. For an offline build, provision the locked Cargo dependencies and point `CRG_GRAMMAR_SDIST` to a local copy of the archive. Its SHA-256 is `032034c5e27b1f6e00730b9e7c2dbc8203b4700d0c681fd019d6defcf61183ec`. [Pinned source archive](https://files.pythonhosted.org/packages/c1/83/d1bc738d6f253f415ee54a8afb99640f47028871436f53f2af637c392c4f/tree_sitter_language_pack-0.13.0.tar.gz).

```sh
CARGO_NET_OFFLINE=true CRG_GRAMMAR_SDIST=/absolute/path/to/tree_sitter_language_pack-0.13.0.tar.gz \
  cargo install --offline --locked --path rust --bin code-review-graph --bin crg-daemon
```

Debug builds use a smaller built-in grammar set. Use `CRG_FULL_GRAMMARS=1 cargo build --locked` to include the full pack in a debug binary or `CRG_FULL_GRAMMARS=0 cargo build --release --locked` to choose a compact release. Updating a compact native index with the full executable rebuilds its cached parser facts once. Continue updating that index with a full executable. Both use the public SQLite v15 schema.

Builds also recognize Svelte script blocks, Astro source through the TypeScript parser, and Laravel Blade import and Livewire directives.

## Platform integrations

Use `code-review-graph install --platform NAME --repo PATH --dry-run` to preview a registration. Both `install` and `init` detect installed clients by default. A named platform can be configured before its client is installed.

The native executable registers itself with Codex, Claude Code, Cursor, Windsurf, Zed, Continue, OpenCode, MiMo Code, Antigravity, Gemini CLI, Qwen Code, Kiro, Qoder, GitHub Copilot, GitHub Copilot CLI, CodeBuddy Code, Hermes Agent and DeepSeek Harness. `install --help` lists their flag spellings. Claude Code and CodeBuddy share the repository’s `.mcp.json`. OpenCode and MiMo Code store the project argument in a command array. Hermes Agent and DeepSeek Harness use a global launcher and take the repository from each request.

The native installer writes project instructions for the selected clients, workflow skills for Claude Code, Codex, Gemini CLI, Hermes Agent, Qoder and CodeBuddy, and hook settings and scripts for the clients that support them. It selects the OpenCode plugin for the installed 1.x or 2.x host. Use `--no-hooks --no-skills --no-instructions` for a registration-only installation.

Cursor and Gemini hooks run in Bash and return their editor protocol messages using the installed native executable and shell builtins. The installer comparison runs these hooks with Python and `jq` absent from the native search path and checks their output and changes to the graph.

Use `uninstall --platform NAME` to remove a binding while retaining the graph. Full `uninstall` previews the repository and user files it will remove or edit. `--keep-data` preserves the index, `--keep-user-configs` limits cleanup to repositories, and `--all-repos` includes repositories in the registry. Registered external graph data directories are preserved.

## Updates and discovery

When run below your home directory, the CLI ignores the home directory's Git checkout and global graph registry during project discovery. This keeps plain projects separate from a dotfiles repository. A nearer Git checkout still works. To work on the home repository itself, start there or specify `--repo "$HOME"`.

Use `detect-changes --data-dir /path/to/index` to read an existing external `graph.db` for a single review. The option overrides registry and environment settings without rewriting them.

The first update of an older native index rebuilds the parser cache so unchanged files pick up the new import rules and distinct identities for same-named Rust functions. The public database stays on schema v15. Older native binaries cannot update the upgraded cache. Use a separate data directory when comparing versions.

Builds and automatic change reviews skip files listed in the repository's `.code-review-graph/install-manifest.json` while they are untracked. Staging a file opts it into the graph. A missing or unreadable record leaves files visible.

Import-cycle reports distinguish immediate dependencies, deferred loads and type-only imports. The TypeScript resolver reads JSONC and follows relative `extends` chains inside the project. It checks the literal path before appending `.json`, so `../../tsconfig.base` can load `../../tsconfig.base.json`. Run `build` once to refresh existing graphs affected by this fix. As in Python, a config-only `update` leaves previously indexed consumers unchanged. The native daemon refreshes aliases during its live indexing pass.

## Registered projects over stdio

Use `code-review-graph register /absolute/path/to/project` for each checkout, then start the server with `code-review-graph serve --multi-repo`. It reads the registry on each request. Repository-specific calls need the absolute registered path in `repo_root`. They never fall back to the editor's working directory. Use `list_repos_tool` to discover the available paths. Leave off `--multi-repo` to keep normal single-project behavior.

## Runtime settings

The [environment variables](../README.md#environment-variables) apply to the native CLI, MCP server and daemon. The default impact engine expands each frontier in SQLite. With `CRG_BFS_ENGINE=networkx`, Rust loads a directed graph in memory and combines parallel edges before applying the direct-only filter. This mode can use more memory and can assign a different score when multiple relationships connect the same nodes. Both engines run without Python.

`CRG_TOOL_TIMEOUT` bounds the wait for read-only graph calls. A timed-out worker can finish in the background. The server discards its result. Builds, postprocessing, embedding, wiki generation and refactor application always run to completion.

## Language resolution on this branch

- [Go package calls](https://github.com/tirth8205/code-review-graph/pull/1263) link bare functions across files with the same directory and package. Local bindings, build constraints and test-only declarations limit which targets are eligible. Duplicate candidates remain ambiguous.
- [JavaScript and TypeScript constructors](https://github.com/tirth8205/code-review-graph/pull/1256) contribute callers and test coverage for static names, imports and namespace members. A dynamic expression or an unbound runtime built-in does not establish a project reference.
- [Java records](https://github.com/tirth8205/code-review-graph/pull/1247) own their methods, nested records and compact constructors. Calls inside a compact constructor belong to that constructor.
- Java methods and constructors keep their qualified names when overloads change order. Calls on a shared line belong to the method or constructor that contains them.
- Rust calls through local closures and callable parameters stay unresolved. They carry a byte offset and a local binding marker so a same-named function does not gain callers or test coverage. Calls before a binding and after its block still resolve normally. Calls to same-named functions in different inline modules retain the ambiguity reported by merged upstream.

Run `code-review-graph update --repo .` once to refresh an existing native index. The public SQLite schema stays at v15. Updating an index created with the full grammar pack still requires that pack.

### Native build 2.4.0.3

- Go uses declared receivers and constructor returns across packages. Python
  follows annotated returns and C3 method order when the hierarchy is known.
  Incomplete or ambiguous evidence can leave a call unresolved.
- C#, Java and C++ bind base types using scope and generic identity. C# also
  recognizes more test attributes, explicit constructors and signature types.
  Local `var` inference requires a named type in `new Type(...)`.
- An inline JavaScript arrow keeps the enclosing caller. JSX handlers and
  Python callbacks can prevent false dead-code reports without adding calls.
  Test callers do not disqualify a frontend flow root.
- Helm templates using `.Values` link to the closest chart's defaults.
  PostgreSQL procedures include the closing dollar quote in their span.

Run `code-review-graph update` after upgrading. The first update refreshes
outdated native facts. The public SQLite schema stays at version 15.

Rename stages all writes before replacement. If replacement fails, it tries to
restore prior files and keeps the preview. Check `files_not_restored` for
concurrent edits before retrying. A crash or a concurrent writer can still
interrupt a multi-file rename.

## Verification

The gate checks the [registered stdio transport](https://github.com/tirth8205/code-review-graph/pull/1239) against the released HTTP behavior and the [external review directory](https://github.com/tirth8205/code-review-graph/pull/1248) against the released `CRG_DATA_DIR` behavior. Their help pages and the additional flag are reported separately. Native tests cover [home-directory discovery](https://github.com/tirth8205/code-review-graph/pull/1264) and [dotted TypeScript configuration names](https://github.com/tirth8205/code-review-graph/pull/1200).

The default reference is merged Python. The Java corpus uses the parser from [#1247](https://github.com/tirth8205/code-review-graph/commit/6c28fca8a5ddfd294fa6bd5b13228f661f597fc8). The multilingual and script fixture comparisons use [#1256](https://github.com/tirth8205/code-review-graph/commit/010ce86332d6b74bb931852dfaef08c67747001c). The inline arrow cases use [#1238](https://github.com/tirth8205/code-review-graph/commit/4e60c080319e507119907a4e2af7077c43ab446d). Signed token reports use [#1249](https://github.com/tirth8205/code-review-graph/commit/2e074c466f256d9db6d0394004a4568c7597cc95). The gate applies selected upstream diffs from `rust/tests/proposals` to temporary copies of the verified package and checks the resulting files by SHA-256. The reference checkout stays unchanged. The patches and Python tests are excluded from native archives.

Run `make native-regressions` for the four native suites included in `make cutover`.
They exercise the CLI and MCP directly, including retry after a failed write,
checkout-independent scores, search under test-heavy results and incremental
edits. For graph changes ahead of upstream, `python_callback_reference.py`
derives callback and return evidence from Python's AST. `language_reference.py`
specifies the expected type and span changes in the pinned fixtures. These
inputs go through the reference writer before comparing graph projections.
The released CLI contract still runs against the unmodified Python package.

Directory-based communities break naming ties in clean-build file order, preserving
declaration order within each file. The TSX and unversioned fixtures compare all
nine graph projections after an edit with a fresh build. The C/C++ and Spring
event fixtures also build a fresh Python graph because Python's incremental
labels can follow insertion order. The gate checks that only names differ
between the Python graphs and requires Rust to match the clean graph exactly.

Go keeps package and lexical evidence in the private cache where possible to preserve the released metadata contract. The Go comparison still uses merged Python. Native tests cover the additional behavior from #1263. Run `make compare-language_resolution_parity` to adopt a merged Python database, delete and restore definitions, compare incremental updates against fresh native builds, and check CLI and MCP answers.

The runtime comparisons cover serial and parallel parsing, mixed-edge impact scores, MCP timeouts and recovery, cache invalidation, watch plans and real daemon worker exits. Run `make compare-parser_settings_parity compare-impact_engines_parity compare-timeout_parity compare-embedding_parity compare-watch_settings_parity` to focus on these cases. The daemon comparison waits for three 30-second health checks. The macOS embeddings job also compares cached searches against the reference with NumPy installed.

The comparison uses upstream commit `7ba9d17ab6fd281026b914d8da4c0dc98d013474`. The Make targets use a sibling checkout named `../crg-reference` and its virtual environment by default. From the native repository root, provision that checkout once and run the comparisons.

```sh
git worktree add --detach ../crg-reference 7ba9d17ab6fd281026b914d8da4c0dc98d013474
uv sync --project ../crg-reference --python 3.12 --frozen --group dev
make cutover
```

For an existing reference checkout elsewhere, set `REFERENCE=/path/to/checkout`. The comparison uses that checkout’s `.venv/bin/python`. Set `PYTHON=/path/to/python` to select a different oracle environment. Native builds and Rust tests run without either.

- `make check` runs rustfmt, Clippy with warnings denied, type checks, and native tests. Process tests launch the public binary with an empty executable search path.
- `make grammar-pack-parity` verifies all 173 grammar descriptors against pinned Python and compares fresh, edited, deleted and adopted graphs for additional languages, including an ABI-13 parser.
- `make compare-custom_grammar_parity` compares the four documented custom grammars with the pinned Python release, including edits, deletion and updating an index originally built by Python.
- `make parity` compares the proof binary with pinned Python on rebuild, incremental rename, duplicate notification, deletion, restoration, and direct caller queries. It also checks the official MCP client, public build tool, language-specific fixtures, graph queries, search ranking, and the context history writer and reader. It exercises actual MCP rename previews and edits, adopted multilingual databases, visualization file bytes and evaluation reports from upstream CSVs. The whole-package check requires exact equality of the distinct bound caller–callee pairs across all 95 upstream Python modules.
- `make graph-parity` builds two independent public v15 databases from those 95 modules. It compares file hashes, symbol spans, declarations, duplicate edges, certainty attributes, flow members and scores, and community assignments. Timestamps and storage-specific row IDs are excluded from this graph comparison.
- `make compare-symbol_identity_parity` exercises Java method and record constructor edits against merged Python and the #1247 parser respectively. It checks same-line ownership directly. Rust fixtures use different call arities checked by `rustc`, then compare a Python index adopted by Rust with fresh builds and verify CLI and MCP queries.
- `make rust-parity` records the comparison with merged Python in `rust-source-merged.json`. Python can bind a local callback to an unrelated function. A separate test-only reference walks from each Rust call up through its enclosing scopes and supplies local binding evidence to the pinned Python writer. The gate checks that only matching call and test sites change, verifies their offsets and emitted counts, then requires all nine graph comparisons to match that reference in `rust-source.json`.
- `make public-parity` runs both public command lines in separate processes on an identical fixture path. It compares stdout, stderr, exit codes, reads from a Python-built database, MCP protocol responses, prompts and tool descriptions. Its operation inventory reports entry points that still need behavioral fixtures.
- `make upstream-surface` exercises the pinned upstream release’s command and flag scenarios through both installed executables in an isolated home and repository. It records stdout, stderr and exit codes.
- `make fixture-parity` compares independently built graphs across the full upstream multilingual fixture directory, including file hashes, symbols, edges and their attributes.
- `make released-contract` runs the pinned release’s own CLI assertions against both executables, including corrupt indexes, permissions, environment overrides and usage errors. It reports reference failures and skips separately.
- `make cutover` runs the default differential suite, the Action comparisons and the released CLI assertions. It fails on a comparison or coverage regression and writes public and database reports to `target/parity/` by default. The workflow runs optional backends in separate jobs.

The pinned graph fixtures exercise 95 upstream production modules and all 77 files the Python indexer accepts in its multilingual fixture directory. Both comparisons check every recorded node, edge and their metadata. The test suite also starts real native filesystem watchers, HTTP clients, and concurrent MCP sessions in linked Git worktrees. The replacement gate tracks remaining command-line, installer and optional integration differences. Keep the pinned Python reference for differential verification. The public and upstream CLI comparisons check the Claude install and Codex init previews against the pinned Python output. They account for the native executable, the built-in read-only helper and its managed-file manifest. They compare the remaining preview bytes, file paths, exit status and stderr exactly.

For Claude Code and Codex, `install --platform claude` and `install --platform codex` write the path to the native executable into the MCP config. Run `--dry-run` to preview the changes. Their launcher and hook paths intentionally differ from a Python installation. The preview checks start the MCP commands printed by both implementations, compare their tool catalogs and query callers of a function in the fixture. For Codex, they run the printed read-only status example and verify that the helper rejects a build. The installer comparison also checks the resulting config, Markdown, hooks, reruns and scoped uninstall in temporary homes.

The default embedding comparison uses local HTTP servers for the OpenAI-compatible and Voyage formats. `make minimax-parity` compares the built-in MiniMax transport with the release provider on loopback, including 100-document batching, query vectors and retry behavior. The optional enrichment and community backends can change inferred relationships or community assignments.

For an architecture check, run `make architecture` with `deslop-please` and `rust-analyzer` on the executable search path. CI uses deslop-please 0.1.4 and checks all Cargo features.

### Local CPU embeddings

Build with `cargo build --release --locked --features local-embeddings` and run `code-review-graph embed --repo .`. The native binary tokenizes code descriptions, runs BERT inference with Candle and stores the 384-dimensional vectors in the graph database. On first use it downloads the ten model assets for revision `1110a243fdf4706b3f48f1d95db1a4f5529b4d41` of [all-MiniLM-L6-v2](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/tree/1110a243fdf4706b3f48f1d95db1a4f5529b4d41), including the 91 MB weights. Downloads are serialized and verified against pinned SHA-256 checksums. Set `HF_HUB_CACHE` to select the cache and `HF_HUB_OFFLINE=1` to require its use. Code and queries stay on the local machine.

Use `--provider local --model /path/to/model` or `CRG_EMBEDDING_MODEL` for another local model. A compatible Sentence Transformers directory contains a BERT encoder with safetensors weights, a serialized tokenizer, mean-token pooling and optional L2 normalization. Other architectures, custom Python modules, quantized weights and automatic downloads of other models are outside this implementation.

`make local-embedding-parity REFERENCE=/path/to/reference PYTHON=/path/to/embedding-oracle/bin/python` compares the CLI, stored floats, MCP search scores, model changes and refreshes against the pinned Python release with its embeddings extra. Set `LOCAL_EMBEDDING_MODEL_DIR` to an existing copy of the pinned snapshot to run offline.

### Optional Google embeddings

Build with `cargo build --release --locked --features google-embeddings` for the Gemini Developer API. Select it with `embed --provider google` and set `GOOGLE_API_KEY`. The native client supports `GOOGLE_GEMINI_BASE_URL`, batches of 100 documents, query embeddings, transient retries and cache refreshes.

`make google-embedding-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python` compares the Google protocol and SQLite rows using a loopback server and a fixture key. Install the pinned reference’s Google extra or set `GOOGLE_REFERENCE_PACKAGES` to its SDK directory.

### Optional token verification

Build with `cargo build --release --locked --features tokenizer` to measure `update --brief --verify` and `detect-changes --brief --verify` with the bundled cl100k_base vocabulary. Token counting runs offline inside the native binary. `make tokenizer-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python TOKENIZER_REFERENCE_PACKAGES=/path/to/tiktoken-packages` compares the default and feature-enabled builds. CI installs `tiktoken==0.14.0` into this separate directory and uses the checksum-verified vocabulary from Cargo’s registry cache.

### Optional SVG export

Build the native renderer with `cargo build --release --locked --features svg`. The resulting `code-review-graph visualize --format svg` command writes `.code-review-graph/graph.svg` entirely offline. It draws directed edges, colors nodes by kind and shows labels on graphs of up to 100 nodes. Below 500 nodes it uses the reference spring layout with seed 42. Starting at 500 nodes it minimizes the NetworkX layout energy with L-BFGS-B and the same seed. The native SVG uses its own markup, typefaces and margins.

`make svg-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python` compares rendered XML, normalized node positions and repeatability on six graph sizes, including the 500-node switch from the force layout to the energy minimizer. Building the optional native solver requires a C compiler and libclang. The comparison needs Matplotlib, NumPy and SciPy in the reference environment. Set `SVG_REFERENCE_PACKAGES` if these are installed in a separate site-packages directory.


### Leiden community detection

Build with `cargo build --release --locked --features leiden` while the igraph 1.0.0 development headers are visible to `pkg-config`. The native binary loads libigraph on the first community operation. For installations outside the system loader path, set `CRG_IGRAPH_LIBRARY` to the absolute shared library path. Set `CRG_LEIDEN_SEED` to select a reproducible partition (default `42`). When the optional backend is unavailable, community detection groups symbols by directory.

To compare community assignments against Python, install the reference's locked `communities` extra and run `make leiden-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python`. The test compares memberships, IDs, scores, names, nested splits and file-group fallback across multiple seeds. For Subversion, `make svn-parity` compares full builds, updates and review reports against an isolated repository created with `svnadmin`.


### Optional Python call resolution

Put the native Pyrefly 1.5.3 executable on PATH and pass `build --enrich` or set `CRG_ENABLE_ENRICHMENT=1`. The indexer traces calls on lowercase Python receivers, including factory results across imports. For untyped parameters it follows argument bindings across project calls and accepts a method when the incoming class evidence identifies one project class. It skips interpreter discovery. The SQLite resolver label remains `jedi` for consumers of the released graph format.

`make enrichment-parity` compares opt-in CLI and MCP builds with upstream Jedi, including incremental factory changes, import aliases, argument forwarding, comprehension scopes and ignored targets. Set `PYREFLY` to the native executable and install the reference's `enrichment` extra.

The package comparison runs the pinned release's ordered Jedi queries. It checks every enriched caller, line and target, then compares every stored call's endpoints, source location, resolution, confidence and evidence. It checks the raw graph, deferred postprocessing and an ordinary full build, including the reported counts of resolved endpoints. The Rust resolver accounts for earlier container writes, typed dictionary operations and conditional assignments. Differential fixtures check when a later query still resolves and when the reference's inference budget runs out. Run `code-review-graph build --enrich` to refresh an index created with an earlier resolver.
