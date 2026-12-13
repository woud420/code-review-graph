# Native release artifacts

From the repository root, build the native release with the pinned toolchain.

```sh
make check
make cutover
make build
cargo package --locked -p code-review-graph-rs
```

Provision the pinned upstream reference before running the differential gate. The Rust workflow archives the CLI, daemon and Action renderer for Linux and macOS. Cargo produces a separate source archive. A push to `main` verifies the build. A new native version tag starts publication.

## Publish a native build

From a native commit containing [the release workflow](../.github/workflows/native-release.yml), push a new annotated tag named `native-vMAJOR.MINOR.PATCH.BUILD` to the fork. The first three numbers must match the CLI's `--version`. Start the package build number at 1 for each version and increase it for subsequent native builds. Never move an existing release tag.

The tag runs the full Rust port workflow. Once it passes, the release workflow checks the CLI version on each platform, confirms the tag still points to the tested commit, and publishes the two standard archives and `SHA256SUMS`. Edits to the workflow on `codex/native-*` branches exercise the gate and package checks without publishing. The first release, [native-v2.4.0.1](https://github.com/woud420/code-review-graph/releases/tag/native-v2.4.0.1), used the verified archives from the earlier run on commit `1f20b35`.

The [tap updater](https://github.com/woud420/homebrew-tap/actions/workflows/update-code-review-graph.yml) checks every six hours. To request a check immediately after publication, run `gh workflow run update-code-review-graph.yml --repo woud420/homebrew-tap --ref main`. It verifies checksums and tests both platforms before committing an upgrade. Each repository uses its own workflow token.

[Native build](operations/native-installation.md) · [Reference setup](operations/native-verification.md) · [Release workflow for the original Python distribution](https://github.com/tirth8205/code-review-graph/blob/7ba9d17ab6fd281026b914d8da4c0dc98d013474/docs/RELEASING.md)
