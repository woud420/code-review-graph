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

The native CI job builds and packages the CLI and `crg-daemon` on Linux and macOS. Its downloadable archives contain both executables. The Cargo package includes the Rust source and bundled assets needed to build them. Build it separately with `cargo package --locked -p code-review-graph-rs`. The root Dockerfile compiles these two binaries with Cargo and ships them in an image with Git and CA certificates. Its smoke test indexes a Rust repository and reads the result in an image without a Python interpreter.

The public binary reads the upstream v15 SQLite format. The upgrade tests open indexes created by releases 2.3.7, 2.3.8 and 2.3.9. They compare preserved node IDs, query results, read-only protection, and upgrades triggered by the first status, update, postprocess or forget command. To try a fresh native index alongside an existing one, set `CRG_DATA_DIR` to a separate directory for every command in the session. The public writer uses a second file in that directory to cache parsed facts. Writes use the upstream `write.lock`, and a failed update rolls back its changes to the public graph.

Use `--skip-flows` for a build with signatures and text search. Use `--skip-postprocess` for the raw graph. For MCP over stdio, configure the executable as the command with arguments `["serve", "--repo", "/absolute/path/to/project"]`. Its tool list reports the operations currently implemented.

The earlier `code-review-graph-rs` binary exposes the original proof interface. It stores a separate index in `.code-review-graph-rs/graph.db`. Its `query callers-of` and `query callees-of` commands report distinct symbols. The public binary's `query callers_of` and `query callees_of` also expose the individual call sites.

To index Erlang, Markdown, BibTeX or LaTeX, copy the relevant configuration from the upstream examples into `.code-review-graph/languages.toml` and run `code-review-graph build`. These four grammars ship in the binary. The configuration selects the file extensions and the syntax to index, including Erlang calls and imports, Markdown headings, BibTeX citation keys, and LaTeX sections and commands. Custom languages can also reuse the other grammars compiled into the binary. [Upstream configuration and examples](https://github.com/tirth8205/code-review-graph/blob/7ba9d17ab6fd281026b914d8da4c0dc98d013474/docs/CUSTOM_LANGUAGES.md).

Builds also recognize Svelte script blocks, Astro source through the TypeScript parser, and Laravel Blade import and Livewire directives. Python's language pack offers additional configurable grammars.

## Platform integrations

Use `code-review-graph install --platform NAME --repo PATH --dry-run` to preview a registration. Both `install` and `init` detect installed clients by default. A named platform can be configured before its client is installed.

The native executable registers itself with Codex, Claude Code, Cursor, Windsurf, Zed, Continue, OpenCode, MiMo Code, Antigravity, Gemini CLI, Qwen Code, Kiro, Qoder, GitHub Copilot, GitHub Copilot CLI, CodeBuddy Code, Hermes Agent and DeepSeek Harness. `install --help` lists their flag spellings. Claude Code and CodeBuddy share the repository’s `.mcp.json`. OpenCode and MiMo Code store the project argument in a command array. Hermes Agent and DeepSeek Harness use a global launcher and take the repository from each request.

The native installer writes project instructions for the selected clients, workflow skills for Claude Code, Codex, Gemini CLI, Hermes Agent, Qoder and CodeBuddy, and hook settings and scripts for the clients that support them. It selects the OpenCode plugin for the installed 1.x or 2.x host. Use `--no-hooks --no-skills --no-instructions` for a registration-only installation.

Use `uninstall --platform NAME` to remove a binding while retaining the graph. Full `uninstall` previews the repository and user files it will remove or edit. `--keep-data` preserves the index, `--keep-user-configs` limits cleanup to repositories, and `--all-repos` includes repositories in the registry. Registered external graph data directories are preserved.

## Verification

The comparison uses upstream commit `7ba9d17ab6fd281026b914d8da4c0dc98d013474`. From the repository root, create the reference environment and run the comparisons. An existing external checkout of that exact revision also works.

```sh
git worktree add --detach ../crg-reference 7ba9d17ab6fd281026b914d8da4c0dc98d013474
uv sync --project ../crg-reference --python 3.12 --frozen --group dev
make cutover REFERENCE=../crg-reference PYTHON=../crg-reference/.venv/bin/python
```

- `make check` runs rustfmt, Clippy with warnings denied, type checks, and native tests. Process tests launch the public binary with an empty executable search path.
- `make compare-custom_grammar_parity` compares the four documented custom grammars with the pinned Python release, including edits, deletion and updating an index originally built by Python. Set `REFERENCE` and `PYTHON` as above.
- `make parity` compares the proof binary with pinned Python on rebuild, incremental rename, duplicate notification, deletion, restoration, and direct caller queries. It also checks the official MCP client, public build tool, language-specific fixtures, graph queries, search ranking, and the context history writer and reader. It exercises actual MCP rename previews and edits, adopted multilingual databases, visualization file bytes and evaluation reports from upstream CSVs. The whole-package check requires exact equality of the distinct bound caller–callee pairs across all 95 upstream Python modules.
- `make graph-parity` builds two independent public v15 databases from those 95 modules. It compares file hashes, symbol spans, declarations, duplicate edges, certainty attributes, flow members and scores, and community assignments. Timestamps and storage-specific row IDs are excluded from this graph comparison.
- `make rust-parity` runs the same nine graph comparisons on the native implementation’s own Cargo project.
- `make public-parity` runs both public command lines in separate processes on an identical fixture path. It compares stdout, stderr, exit codes, reads from a Python-built database, MCP protocol responses, prompts and tool descriptions. Its operation inventory reports entry points that still need behavioral fixtures.
- `make upstream-surface` exercises the pinned upstream release’s command and flag scenarios through both installed executables in an isolated home and repository. It records stdout, stderr and exit codes.
- `make fixture-parity` compares independently built graphs across the full upstream multilingual fixture directory, including file hashes, symbols, edges and their attributes.
- `make released-contract` runs the pinned release’s own CLI assertions against both executables, including corrupt indexes, permissions, environment overrides and usage errors. It reports reference failures and skips separately.
- `make cutover` runs every comparison and returns a failing status while any comparison or coverage requirement fails. The public and database reports are written to `target/parity/` by default. GitHub Actions runs the replacement gate independently of its native build and optional-backend jobs.

The pinned graph fixtures exercise 95 upstream production modules and all 77 files the Python indexer accepts in its multilingual fixture directory. Both comparisons check every recorded node, edge and their metadata. The test suite also starts real native filesystem watchers, HTTP clients, and concurrent MCP sessions in linked Git worktrees. The replacement gate tracks remaining command-line, installer and optional integration differences. Keep the pinned Python reference for differential verification. Two literal installer previews differ because they include the executable path and the Codex read-only command. The strict gate reports these differences even after the native clients start successfully.

For Claude Code and Codex, `install --platform claude` and `install --platform codex` write the path to the native executable into the MCP config. Run `--dry-run` to preview the changes. Their launcher and hook paths intentionally differ from a Python installation. The installer comparison starts both installed servers and checks the resulting config, Markdown, hooks, reruns and scoped uninstall in temporary homes.

The default embedding comparison uses local HTTP servers for the OpenAI-compatible and Voyage formats. `make minimax-parity` compares the built-in MiniMax transport with the release provider on loopback, including 100-document batching, query vectors and retry behavior. The native port still lacks the optional local sentence-transformer inference engine, Jedi type enrichment and igraph Leiden community detection. Graphs built with those Python extras can have additional vectors, relationships or different community assignments.

For an architecture check, run `make architecture` with `deslop-please` and `rust-analyzer` on the executable search path. CI uses deslop-please 0.1.4 and checks all Cargo features.

### Optional Google embeddings

Build with `cargo build --release --locked --features google-embeddings` for the Gemini Developer API. Select it with `embed --provider google` and set `GOOGLE_API_KEY`. The native client supports `GOOGLE_GEMINI_BASE_URL`, batches of 100 documents, query embeddings, transient retries and cache refreshes.

`make google-embedding-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python` compares the Google protocol and SQLite rows using a loopback server and a fixture key. Install the pinned reference’s Google extra or set `GOOGLE_REFERENCE_PACKAGES` to its SDK directory.

### Optional token verification

Build with `cargo build --release --locked --features tokenizer` to measure `update --brief --verify` and `detect-changes --brief --verify` with the bundled cl100k_base vocabulary. Token counting runs offline inside the native binary. `make tokenizer-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python TOKENIZER_REFERENCE_PACKAGES=/path/to/tiktoken-packages` compares the default and feature-enabled builds. CI installs `tiktoken==0.14.0` into this separate directory and uses the checksum-verified vocabulary from Cargo’s registry cache.

### Optional SVG export

Build the native renderer with `cargo build --release --locked --features svg`. The resulting `code-review-graph visualize --format svg` command writes `.code-review-graph/graph.svg` entirely offline. It draws directed edges, colors nodes by kind and shows labels on graphs of up to 100 nodes. Below 500 nodes it uses the reference spring layout with seed 42. Larger graphs use sampled repulsion to bound layout work. SVG elements, typefaces, margins and large-graph positions differ from Matplotlib’s output.

`make svg-parity REFERENCE=/path/to/reference PYTHON=/path/to/reference/.venv/bin/python` compares rendered XML, small-graph normalized node positions and repeatability on five graph sizes. The comparison needs Matplotlib, NumPy and SciPy in the reference environment. Set `SVG_REFERENCE_PACKAGES` if these are installed in a separate site-packages directory.
