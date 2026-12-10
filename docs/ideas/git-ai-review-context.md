# Combine Git AI evidence with code structure

Status — proposal. The Rust `commit-context` command is a local [integration prototype](../contracts/commit-context-prototype.md).

- **Git AI** owns attestations, AI blame, prompts, and observed tool calls. The local Entire CLI importer already makes checkpoint context available through Git AI's SQLite backend and `git-ai import --read <sha>`. Git Meta would need an importer that preserves source and scope. The proposal puts the standalone commit view in Git AI.
- **Code Review Graph** owns symbols and relationships among code and tests. It supplies impact, caller, and test queries for the revision under review.
- **A review skill or program** reads both by commit SHA and combines evidence for the question being asked. It can show the agent's activity alongside the affected code and tests.

| Example | Inputs |
| --- | --- |
| Explain a change and focus review | Commit diff, linked prompt and session evidence, and caller relationships for the changed symbols. |
| Suggest tests to run | Graph links from changed symbols to tests and any observed test target and result from tool activity or CI. |
| Compare review signals across commits | Graph impact metrics, observed session, turn and tool-call counts, stable IDs for deduplication, and source provenance. Comparing these signals with outcomes also needs review or CI results. |

Preserve missing values as unknown. Keep display-only checkpoint anchors visible as context, and keep imported session evidence separate from line-level authorship claims.
