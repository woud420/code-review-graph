# Code Review Graph for VS Code

Visualise code dependencies, blast radius, and review context from your code graph -- directly in VS Code.

## Features

- **Code Graph Explorer** -- Browse files, classes, functions, and their relationships in a tree view
- **Blast Radius** -- See which files and symbols are impacted when you change code
- **Review Changes** -- Automatically detect git changes and show their blast radius
- **Find Callers / Callees** -- Trace all callers or callees of any function
- **Find Tests** -- Locate tests for any symbol
- **Query Graph** -- Run semantic queries (callers, callees, imports, inheritance, tests) with 8 patterns
- **Find Large Functions** -- Identify functions or classes exceeding a line-count threshold
- **Interactive Graph** -- Force-directed D3.js visualisation of your code dependencies
- **Live Search** -- Fuzzy search across your entire code graph with instant results
- **Compute Embeddings** -- Generate vector embeddings for semantic search
- **Watch Mode** -- Runs `code-review-graph watch` to keep the graph up to date until you stop it
- **Auto-Update** -- Graph rebuilds in the background when you save files

## Quick Start

### 1. Install the Extension

Download the `code-review-graph-vsix` artifact from a successful run of the fork’s [Rust port workflow](https://github.com/woud420/code-review-graph/actions/workflows/rust.yml?query=branch%3Arust-port-proof). Extract the ZIP, then select **Extensions → … → Install from VSIX** and choose `code-review-graph.vsix`. The stable VS Code test installs that same file.

Open a workspace containing `.code-review-graph/graph.db` to browse an existing graph. The extension uses the editor host’s SQLite reader, including on VS Code 1.85. Install the native backend to build or update a graph.

### 2. Install the Backend

The extension requires the native `code-review-graph` CLI to parse your codebase.

```bash
cargo install --locked --git https://github.com/woud420/code-review-graph --branch rust-port-proof code-review-graph-rs --bin code-review-graph --bin crg-daemon
```

On Linux and macOS, the Cargo installer builds the full 173-grammar backend. For offline installation or an existing backend, see the [native build instructions](../docs/operations/native-installation.md) and set `codeReviewGraph.cliPath` to that executable.

Cargo builds the CLI with the Rust toolchain specified in the repository.

### 3. Build Your Graph

Open the Command Palette (`Ctrl+Shift+P`) and run **Code Graph: Build Graph**.

The graph database is stored locally at `.code-review-graph/graph.db` and updates automatically on file save.

## Commands

| Command | Description |
|---|---|
| `Code Graph: Build Graph` | Parse the codebase and create the graph database |
| `Code Graph: Update Graph` | Incrementally update the graph |
| `Code Graph: Show Blast Radius` | Show the blast radius for a symbol |
| `Code Graph: Review Changes` | Analyse git changes and show impacted files |
| `Code Graph: Find Callers` | Find all callers of a function |
| `Code Graph: Find Callees` | Find all functions called by a target |
| `Code Graph: Find Tests` | Find tests for a symbol |
| `Code Graph: Find Large Functions` | Find functions/classes exceeding a size threshold |
| `Code Graph: Query Graph` | Run semantic queries (8 patterns: callers_of, callees_of, etc.) |
| `Code Graph: Search` | Search the code graph |
| `Code Graph: Show Graph` | Open the interactive graph visualisation |
| `Code Graph: Compute Embeddings` | Generate vector embeddings for semantic search |
| `Code Graph: Watch Mode` | Start `code-review-graph watch`; run it again to stop |

## Settings

| Setting | Default | Description |
|---|---|---|
| `codeReviewGraph.cliPath` | `""` | Path to the CLI binary. Leave empty to run `code-review-graph` from your `PATH`. The extension does not include the CLI. |
| `codeReviewGraph.autoUpdate` | `true` | Auto-update the graph on file save. |
| `codeReviewGraph.blastRadiusDepth` | `2` | Max traversal depth for blast radius (1--10). |
| `codeReviewGraph.graph.maxNodes` | `500` | Max nodes in the graph visualisation (10--5000). |

The graph follows your VS Code theme and shows every edge kind; turn kinds off in its Edges menu.

## Versions

The extension reads `.code-review-graph/graph.db` itself, so it has to know the
graph's schema. Use the extension that goes with your CLI
(`code-review-graph --version`):

| Extension | CLI | Schema |
|---|---|---|
| 0.4.0 | 2.4.0 | 15 |
| 0.3.0 | 2.3.9 | 13 |

When the graph is newer than the extension, 0.2.x, 0.3.0 and later show
"Database was created with a newer version (schema vN). Update the
extension." 0.1.x makes no check, so it gives no warning: update it before you
use it with CLI 2.4.0.

## Requirements

- VS Code 1.85+
- For builds and updates, the native CLI on PATH or its absolute path in `codeReviewGraph.cliPath`
- A workspace with source code to analyse

## Links

- [Main Repository](https://github.com/tirth8205/code-review-graph)
- [Report an Issue](https://github.com/tirth8205/code-review-graph/issues)

## License

MIT
