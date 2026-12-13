# Architecture

The native Code Review Graph CLI and MCP server extract symbols and relationships from source with Tree-sitter and language-specific fallbacks. The SQLite graph drives search, change impact, and test queries. Git, Subversion, and filesystem changes can trigger index updates.

For storage and grammar boundaries, see [native compatibility](../contracts/native-compatibility.md). The [upstream Python architecture](../architecture.md) describes the reference implementation.

## Layout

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

The VS Code client reads SQLite directly. CI creates a database with the native release binary and checks that its schema version matches the reader.
