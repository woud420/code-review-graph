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
- `make rust-parity` runs the same nine graph comparisons on the native implementation’s own Cargo project.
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
