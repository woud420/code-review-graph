# Native compatibility

## Graph storage

The public binary reads the upstream v15 SQLite format. The upgrade tests open indexes created by releases 2.3.7, 2.3.8 and 2.3.9. They compare preserved node IDs, query results, read-only protection, and upgrades triggered by the first status, update, postprocess or forget command. To try a fresh native index alongside an existing one, set `CRG_DATA_DIR` to a separate directory for every command in the session. The public writer uses a second file in that directory to cache parsed facts. Writes use the upstream `write.lock`, and a failed update rolls back its changes to the public graph.

## CLI identities

The earlier `code-review-graph-rs` binary exposes the original proof interface. It stores a separate index in `.code-review-graph-rs/graph.db`. Its `query callers-of` and `query callees-of` commands report distinct symbols. The public binary's `query callers_of` and `query callees_of` also expose the individual call sites.

## Grammar coverage

Native Linux and macOS release builds include all 173 custom grammar names provided by the pinned Python language pack. This applies to `make build`, direct `cargo install`, the GitHub Action, the VS Code installer and the container. Each parser is linked into the executable. A repository’s `languages.toml` selects names from that compiled registry. ABI versions 13, 14 and 15 are covered by the native inventory test. [Grammar list and original grammar projects](../../rust/grammar-pack/UPSTREAM.md).

Builds also recognize Svelte script blocks, Astro source through the TypeScript parser, and Laravel Blade import and Livewire directives.

See [native installation](../operations/native-installation.md#build-the-grammar-pack) for full, compact, and offline builds. The [verification runbook](../operations/native-verification.md) describes how compatibility is tested against the pinned Python release.
