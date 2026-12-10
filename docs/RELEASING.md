# Native release artifacts

From the repository root, build the native release with the pinned toolchain.

```sh
make check
make cutover
make build
cargo package --locked -p code-review-graph-rs
```

Provision the pinned upstream reference before running the differential gate. The Rust workflow archives the CLI, daemon and Action renderer for Linux and macOS. Cargo produces a separate source archive. This branch builds downloadable artifacts. Publishing a release is a separate operation.

[Native build](operations/native-installation.md) · [Reference setup](operations/native-verification.md) · [Release workflow for the original Python distribution](https://github.com/tirth8205/code-review-graph/blob/7ba9d17ab6fd281026b914d8da4c0dc98d013474/docs/RELEASING.md)
