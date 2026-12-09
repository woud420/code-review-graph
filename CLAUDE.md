# Project context

Code Review Graph is a local-first Rust CLI and MCP server. It parses source with Tree-sitter and targeted fallbacks, stores the graph in SQLite, and updates it from Git, Subversion or filesystem changes.

## Working with the graph

Start with `get_minimal_context_tool` for an overview. Use `query_graph_tool` with a specific symbol to trace callers, tests or imports. Use standard detail for tools that need to return source snippets. Check the implementation before changing storage, parsing, locking or compatibility behavior.

## Architecture

| Path | Responsibility |
| --- | --- |
| `rust/src/public.rs`, `rust/src/cli/` | Public command-line interface, reports, search, visualization, installers and MCP transport. |
| `rust/src/parser/`, `rust/src/model/` | Language extraction, symbol identities, source spans and syntax facts. |
| `rust/src/canonical/` | Production SQLite schema and migrations, incremental writes, embeddings and postprocessing. |
| `rust/src/daemon/` | Standalone watcher for multiple repositories. |
| `rust/src/pr_comment/`, `action.yml` | Standalone Markdown renderer, risk gate and composite PR review Action. |
| `rust/assets/` | Tool and prompt metadata, browser assets, evaluation configurations and client integration templates. |
| `rust/tests/` | Native integration tests and executable comparisons with the pinned upstream release. |
| `tests/fixtures/` | Language examples. |
| `code-review-graph-vscode/` | VS Code client and its SQLite reader. |

The schema version must match the VS Code reader. CI builds a fresh database with the release binary and reads its schema version. The Rust README documents optional features, compatible local embedding models and grammar-pack build inputs.

## Commands

From the repository root:

```sh
make dev
make check
make build
make cutover
```

`make dev` shows the native CLI help. `make check` runs formatting, Clippy, type checks and Rust tests. `make build` produces release executables. Use `make cutover` after provisioning the pinned external Python oracle as described in [the verification guide](rust/README.md#verification). Focused targets such as `make graph-parity` and `make action-render-parity` exercise specific public interfaces.

## Engineering and security

- Bind values through SQLite parameters. Keep related writes in a transaction and respect the graph write lock.
- Hash and parse the same input bytes. Preserve source locations, qualified names, edge certainty and existing database readers when changing parsers or storage.
- Pass subprocess arguments directly. Keep repository paths inside the selected root, validate MCP request inputs, and preserve Host and Origin checks for local HTTP servers.
- Escape untrusted text in Markdown, HTML and embedded JSON. Keep the report and graph-detail byte limits when changing the PR renderer. The privileged comment publisher validates the artifact independently.
- Keep provider credentials in the environment. Enforce the pinned checksums when downloading model or grammar assets. Use loopback fixtures for tests that exercise cloud protocols.
- Installers must preserve unrelated user configuration and support preview, reinstall and scoped uninstall. Verify generated commands in a temporary home and repository.

## Branching and release checks

Read [the contributor guide](CONTRIBUTING.md) for feature branches, manual promotion, evidence to include in a PR and the native artifact workflow. Maintainers review and merge promotions. CI builds downloadable artifacts and verifies compatibility against a separately pinned upstream checkout.

<!-- code-review-graph MCP tools -->
## MCP Tools: code-review-graph

**This project has a knowledge graph. Start with the code-review-graph
MCP tools to narrow scope, then read the source.** The graph is cheaper than scanning files and
gives you structural context (callers, dependents, test coverage) that file search cannot.

### When to use graph tools FIRST

- **Exploring code**: `semantic_search_nodes_tool(include_source=True, expand_neighbors=True)`
- **Understanding impact**: `get_impact_radius_tool` instead of manually tracing imports
- **Code review**: `detect_changes_tool` + `get_review_context_tool` instead of reading entire files
- **Finding relationships**: `query_graph_tool` with callers_of/callees_of/imports_of/tests_for
- **Architecture questions**: `get_architecture_overview_tool` + `list_communities_tool`

### Verify in the source

- Answer from `include_source=True, expand_neighbors=True`; read a file only if truncated.
- Do not change code from graph output alone: for any non-trivial change,
  read the implementation and the relevant tests before concluding.
- Verify the exact source when touching behavior, database logic, migrations, retries, fallbacks,
  recovery, or compatibility code.
- When the graph and the source disagree, the source wins. The graph may be stale.
- An empty graph result can mean "not indexed" or "not statically visible", not "does not exist".

### Key Tools

| Tool | Use when |
| ------ | ---------- |
| `detect_changes_tool` | Reviewing code changes — gives risk-scored analysis |
| `get_review_context_tool` | Need source snippets for review — token-efficient |
| `get_impact_radius_tool` | Understanding blast radius of a change |
| `get_affected_flows_tool` | Finding which execution paths are impacted |
| `query_graph_tool` | Tracing callers, callees, imports, tests, dependencies |
| `semantic_search_nodes_tool` | Finding functions/classes by name or keyword |
| `get_architecture_overview_tool` | Understanding high-level codebase structure |
| `refactor_tool` | Planning renames, finding dead code |

### Workflow

1. The graph auto-updates on file changes (via hooks).
2. Use `detect_changes_tool` for code review.
3. Use `get_affected_flows_tool` to understand impact.
4. Use `query_graph_tool` pattern="tests_for" to check coverage.
<!-- /code-review-graph MCP tools -->
