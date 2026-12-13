# Native installation

Build and install the Rust CLI, register it with an editor, or prepare an offline build.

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

## Use a prebuilt binary

Open a successful [CI run on the fork’s main branch](https://github.com/woud420/code-review-graph/actions/workflows/ci.yml?query=branch%3Amain). Under **Artifacts**, download `code-review-graph-macOS-ARM64` for Apple Silicon or `code-review-graph-Linux-X64` for x86-64 Linux. Unzip the download, then extract its `.tar.gz` in a directory you intend to keep. It contains the CLI, `crg-daemon` and the Action's `crg-render-pr-comment`.

For on-device semantic search, choose the artifact for your platform ending in `-local-embeddings`. It includes the same commands and grammars plus CPU inference for supported models. Run `code-review-graph embed --repo /absolute/path/to/project --provider local` to create the vectors. The first use downloads the pinned MiniLM model. [Model formats and offline use](native-optional-features.md#local-cpu-embeddings)

From that directory, run the following against your project. The preview shows which launcher Codex will use. Run the same install command without `--dry-run` to apply it, then restart the graph server in your client.

```sh
./code-review-graph build --repo /absolute/path/to/project
./code-review-graph status --json --repo /absolute/path/to/project
./code-review-graph install --platform codex --no-hooks --no-skills --no-instructions --dry-run --repo /absolute/path/to/project
```

The installer records the absolute path of the executable you run. If you move it, repeat the install command from its new directory. GitHub expires Actions artifacts. The Cargo installation in the [project README](../../README.md#quick-start) builds the same branch from source.

Run `cargo package --locked -p code-review-graph-rs` to create the Cargo source archive. The Docker image contains the CLI, daemon, Git and CA certificates. Its smoke test indexes a Rust repository and reads the result with Python absent from the image.

## Configure indexing and MCP

Use `--skip-flows` for a build with signatures and text search. Use `--skip-postprocess` for the raw graph. For MCP over stdio, configure the executable as the command with arguments `["serve", "--repo", "/absolute/path/to/project"]`. Its tool list reports the operations currently implemented.

To index Erlang, Markdown, BibTeX or LaTeX, copy the relevant configuration from the upstream examples into `.code-review-graph/languages.toml` and run `code-review-graph build`. These four grammars ship in the binary. The configuration selects the file extensions and the syntax to index, including Erlang calls and imports, Markdown headings, BibTeX citation keys, and LaTeX sections and commands. Custom languages can also reuse the other grammars compiled into the binary. [Upstream configuration and examples](https://github.com/tirth8205/code-review-graph/blob/7ba9d17ab6fd281026b914d8da4c0dc98d013474/docs/CUSTOM_LANGUAGES.md).

## Build the grammar pack

See the [native compatibility contract](../contracts/native-compatibility.md#grammar-coverage) for the compiled grammar inventory.

The first full build reads the pinned 51.4 MB source archive, verifies its SHA-256 and compiles the generated C parsers. It needs a C compiler, Bash, tar, curl and platform binary tools (Xcode Command Line Tools on macOS or binutils and a C toolchain on Linux). The source and compiled archive cache defaults to `$CARGO_HOME/crg-grammar-cache`, or `~/.cargo/crg-grammar-cache`. Set `CRG_GRAMMAR_CACHE` to an absolute path to relocate it. For an offline build, provision the locked Cargo dependencies and point `CRG_GRAMMAR_SDIST` to a local copy of the archive. Its SHA-256 is `032034c5e27b1f6e00730b9e7c2dbc8203b4700d0c681fd019d6defcf61183ec`. [Pinned source archive](https://files.pythonhosted.org/packages/c1/83/d1bc738d6f253f415ee54a8afb99640f47028871436f53f2af637c392c4f/tree_sitter_language_pack-0.13.0.tar.gz).

```sh
CARGO_NET_OFFLINE=true CRG_GRAMMAR_SDIST=/absolute/path/to/tree_sitter_language_pack-0.13.0.tar.gz \
  cargo install --offline --locked --path rust --bin code-review-graph --bin crg-daemon
```

Debug builds use a smaller built-in grammar set. Use `CRG_FULL_GRAMMARS=1 cargo build --locked` to include the full pack in a debug binary or `CRG_FULL_GRAMMARS=0 cargo build --release --locked` to choose a compact release. Updating a compact native index with the full executable rebuilds its cached parser facts once. Continue updating that index with a full executable. Both use the public SQLite v15 schema.

## Platform integrations

Use `code-review-graph install --platform NAME --repo PATH --dry-run` to preview a registration. Both `install` and `init` detect installed clients by default. A named platform can be configured before its client is installed.

The native executable registers itself with Codex, Claude Code, Cursor, Windsurf, Zed, Continue, OpenCode, MiMo Code, Antigravity, Gemini CLI, Qwen Code, Kiro, Qoder, GitHub Copilot, GitHub Copilot CLI, CodeBuddy Code, Hermes Agent and DeepSeek Harness. `install --help` lists their flag spellings. Claude Code and CodeBuddy share the repository’s `.mcp.json`. OpenCode and MiMo Code store the project argument in a command array. Hermes Agent and DeepSeek Harness use a global launcher and take the repository from each request.

The native installer writes project instructions for the selected clients, workflow skills for Claude Code, Codex, Gemini CLI, Hermes Agent, Qoder and CodeBuddy, and hook settings and scripts for the clients that support them. It selects the OpenCode plugin for the installed 1.x or 2.x host. Use `--no-hooks --no-skills --no-instructions` for a registration-only installation.

Cursor and Gemini hooks run in Bash and return their editor protocol messages using the installed native executable and shell builtins. The installer comparison runs these hooks with Python and `jq` absent from the native search path and checks their output and changes to the graph.

Use `uninstall --platform NAME` to remove a binding while retaining the graph. Full `uninstall` previews the repository and user files it will remove or edit. `--keep-data` preserves the index, `--keep-user-configs` limits cleanup to repositories, and `--all-repos` includes repositories in the registry. Registered external graph data directories are preserved.

For development and parity checks, see [native verification](native-verification.md).

## Updates and discovery

When run below your home directory, the CLI ignores the home directory's Git checkout and global graph registry during project discovery. This keeps plain projects separate from a dotfiles repository. A nearer Git checkout still works. To work on the home repository itself, start there or specify `--repo "$HOME"`.

Use `detect-changes --data-dir /path/to/index` to read an existing external `graph.db` for a single review. The option overrides registry and environment settings without rewriting them.

The first update of an older native index rebuilds the parser cache so unchanged files pick up the new import rules and distinct identities for same-named Rust functions. The public database stays on schema v15. Older native binaries cannot update the upgraded cache. Use a separate data directory when comparing versions.

Builds and automatic change reviews skip files listed in the repository's `.code-review-graph/install-manifest.json` while they are untracked. Staging a file opts it into the graph. A missing or unreadable record leaves files visible.

Import-cycle reports distinguish immediate dependencies, deferred loads and type-only imports. The TypeScript resolver reads JSONC and follows relative `extends` chains inside the project. It checks the literal path before appending `.json`, so `../../tsconfig.base` can load `../../tsconfig.base.json`. Run `build` once to refresh existing graphs affected by this fix. As in Python, a config-only `update` leaves previously indexed consumers unchanged. The native daemon refreshes aliases during its live indexing pass.

## Registered projects over stdio

Use `code-review-graph register /absolute/path/to/project` for each checkout, then start the server with `code-review-graph serve --multi-repo`. It reads the registry on each request. Repository-specific calls need the absolute registered path in `repo_root`. They never fall back to the editor's working directory. Use `list_repos_tool` to discover the available paths. Leave off `--multi-repo` to keep normal single-project behavior.

## Runtime settings

The [environment variables](../../README.md#environment-variables) apply to the native CLI, MCP server and daemon. The default impact engine expands each frontier in SQLite. With `CRG_BFS_ENGINE=networkx`, Rust loads a directed graph in memory and combines parallel edges before applying the direct-only filter. This mode can use more memory and can assign a different score when multiple relationships connect the same nodes. Both engines run without Python.

`CRG_TOOL_TIMEOUT` bounds the wait for read-only graph calls. A timed-out worker can finish in the background. The server discards its result. Builds, postprocessing, embedding, wiki generation and refactor application always run to completion.
