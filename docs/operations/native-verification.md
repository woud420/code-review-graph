# Native verification

Run these commands from the repository root. See [native installation](native-installation.md) for the Rust build and [optional features](native-optional-features.md) for their additional dependencies and parity commands.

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

The local commit-context prototype has [focused integration tests](../../rust/tests/commit_context.rs).

```sh
cargo test --locked -p code-review-graph-rs --test commit_context
```

## What the gate compares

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

The unversioned fixture also removes `repo_root` from an incremental index and reruns postprocessing. Flow scores and community names must match the clean build, and the index must remain unclaimed.
