# Native code-review-graph

Build at the repository root with the pinned Rust toolchain. Cargo compiles SQLite and the Tree-sitter parsers into the executable. The native build and tests run without Python.

```sh
make build
target/release/code-review-graph build --repo /absolute/path/to/project
target/release/code-review-graph status --json --repo /absolute/path/to/project
```

- [Install, build offline, and register editor clients](../docs/operations/native-installation.md)
- [Verify the Rust build against upstream](../docs/operations/native-verification.md)
- [Enable optional features](../docs/operations/native-optional-features.md)
- [Read the documentation index](../docs/README.md)

The repository also hosts the [native documentation](https://github.com/woud420/code-review-graph/tree/rust-port-proof/docs).
