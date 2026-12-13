# Native compatibility

## Graph storage

The public binary reads the upstream v15 SQLite format. The upgrade tests open indexes created by releases 2.3.7, 2.3.8 and 2.3.9. They compare preserved node IDs, query results, read-only protection, and upgrades triggered by the first status, update, postprocess or forget command. To try a fresh native index alongside an existing one, set `CRG_DATA_DIR` to a separate directory for every command in the session. The public writer uses a second file in that directory to cache parsed facts. Writes use the upstream `write.lock`, and a failed update rolls back its changes to the public graph.

## CLI identities

The earlier `code-review-graph-rs` binary exposes the original proof interface. It stores a separate index in `.code-review-graph-rs/graph.db`. Its `query callers-of` and `query callees-of` commands report distinct symbols. The public binary's `query callers_of` and `query callees_of` also expose the individual call sites.

## Grammar coverage

Native Linux and macOS release builds include all 173 custom grammar names provided by the pinned Python language pack. This applies to `make build`, direct `cargo install`, the GitHub Action, the VS Code installer and the container. Each parser is linked into the executable. A repository’s `languages.toml` selects names from that compiled registry. ABI versions 13, 14 and 15 are covered by the native inventory test. [Grammar list and original grammar projects](../../rust/grammar-pack/UPSTREAM.md).

Builds also recognize Svelte script blocks, Astro source through the TypeScript parser, and Laravel Blade import and Livewire directives.

See [native installation](../operations/native-installation.md#build-the-grammar-pack) for full, compact, and offline builds. The [verification runbook](../operations/native-verification.md) describes how compatibility is tested against the pinned Python release.

## Language resolution

- [Go package calls](https://github.com/tirth8205/code-review-graph/pull/1263) link bare functions across files with the same directory and package. Local bindings, build constraints and test-only declarations limit which targets are eligible. Duplicate candidates remain ambiguous.
- [JavaScript and TypeScript constructors](https://github.com/tirth8205/code-review-graph/pull/1256) contribute callers and test coverage for static names, imports and namespace members. A dynamic expression or an unbound runtime built-in does not establish a project reference.
- [Java records](https://github.com/tirth8205/code-review-graph/pull/1247) own their methods, nested records and compact constructors. Calls inside a compact constructor belong to that constructor.
- Java methods and constructors keep their qualified names when overloads change order. Calls on a shared line belong to the method or constructor that contains them.
- Rust calls through local closures and callable parameters stay unresolved. They carry a byte offset and a local binding marker so a same-named function does not gain callers or test coverage. Calls before a binding and after its block still resolve normally. Calls to same-named functions in different inline modules retain the ambiguity reported by merged upstream.

Run `code-review-graph update --repo .` once to refresh an existing native index. The public SQLite schema stays at v15. Updating an index created with the full grammar pack still requires that pack.

### Native build 2.4.0.3

- Go uses declared receivers and constructor returns across packages. Python
  follows annotated returns and C3 method order when the hierarchy is known.
  Incomplete or ambiguous evidence can leave a call unresolved.
- C#, Java and C++ bind base types using scope and generic identity. C# also
  recognizes more test attributes, explicit constructors and signature types.
  Local `var` inference requires a named type in `new Type(...)`.
- An inline JavaScript arrow keeps the enclosing caller. JSX handlers and
  Python callbacks can prevent false dead-code reports without adding calls.
  Test callers do not disqualify a frontend flow root.
- Helm templates using `.Values` link to the closest chart's defaults.
  PostgreSQL procedures include the closing dollar quote in their span.

Run `code-review-graph update` after upgrading. The first update refreshes
outdated native facts. The public SQLite schema stays at version 15.

Rename stages all writes before replacement. If replacement fails, it tries to
restore prior files and keeps the preview. Check `files_not_restored` for
concurrent edits before retrying. A crash or a concurrent writer can still
interrupt a multi-file rename.
