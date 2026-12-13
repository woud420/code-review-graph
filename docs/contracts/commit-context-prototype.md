# Commit-context prototype

The local Rust prototype exercises Git AI's machine-readable commit context. Its proposed long-term placement is documented in the [review workflow idea](../ideas/git-ai-review-context.md).

From the repository, run these with a Git AI build that supports local imports.

```sh
git-ai import --apply <old-tip>..<new-tip>
code-review-graph commit-context <commit>
code-review-graph commit-context <commit> --json
```

`commit-context` defaults to `HEAD` and also accepts a remote-tracking branch
or a full commit SHA present in the clone. Use `--repo` to select a checkout and
`--git-ai` to choose a specific local build. It reads Git AI's local database
through `git-ai import --read` without fetching metadata or building a source
graph. The JSON has `schema_version: 1`, the full `sha`, native line attestations,
Entire checkpoints, and per-session evidence. Known harness aliases are
normalized before matching exact external session IDs. Multiple sources can
retain different model values. Tool calls with the same source ID and name
are counted once within a session. Display-only anchors remain visible as
context and are excluded from linked tool activity.

The [Rust integration tests](../../rust/tests/commit_context.rs) exercise the terminal and JSON outputs.
