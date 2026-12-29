# Contributing to Code Review Graph

## Development setup

Install Rust through rustup, a C compiler and Git. The workspace pins the Rust toolchain in `rust-toolchain.toml`. From the repository root run:

```sh
make install
make dev
make check
make build
```

`make install` fetches locked Cargo dependencies. `make dev` runs the public CLI. Native release builds on macOS and Linux compile the full grammar pack. For an offline build, supply its verified source archive or a populated grammar cache. See the [native build inputs](docs/operations/native-installation.md#build-the-grammar-pack) and [optional features](docs/operations/native-optional-features.md).

## Running tests

```sh
make test
make format-check
make lint
make typecheck
```

`make check` runs these checks together. `make architecture` runs the architecture check with deslop-please and rust-analyzer.

### Running the lint suite locally

`make lint-all` runs Clippy, the extension type check, the Rust module-cycle check and
the repository checks from CI. Use Node 26, npm, jq and deslop-please 0.3.0. Install
the versions of actionlint, ShellCheck, Ruff and mypy listed in the
[static checks workflow](.github/workflows/static-checks.yml). In a fresh checkout,
prepare the extension and the separate lint dependencies once.

```sh
npm ci --ignore-scripts --prefix code-review-graph-vscode
make lint-js-tools
make lint-all
```

The repository checks use npx to fetch the pinned Markdown and dependency tools
on the first run. Run `make static-checks` for that subset alone.

When changing public behavior, compare the executable against the pinned Python release. The Python code and test dependencies live in a separate checkout:

```sh
git worktree add --detach ../crg-reference 7ba9d17ab6fd281026b914d8da4c0dc98d013474
uv sync --project ../crg-reference --python 3.12 --frozen --group dev
make cutover
```

`make graph-parity` compares independently built databases. `make public-parity` checks the actual commands and MCP wire protocol. `make action-render-parity` compares Markdown bytes, exit codes, and the composite Action’s analysis and rendering steps. The [verification guide](docs/operations/native-verification.md) lists focused gates and optional backends.

## Making changes

1. Branch from the change’s target. In the `staging` → `testing` → `main` workflow, feature and fix PRs target `staging`.
2. Keep changes scoped. Add a regression test for new or corrected behavior, including older stored data when relevant.
3. Use rustfmt and Clippy. Parameterize SQL values. Preserve the distinction between a missing graph, a failed analysis and a genuinely empty result.
4. Update affected documentation and the changelog. Describe changes in terms of what users can observe. Keep installation commands and feature descriptions consistent with the release artifacts.
5. Link the issue, explain what changed, and record the commands you actually ran and their results in the pull request.

## Branching and promotion

The long-lived promotion path is `staging` → `testing` → `main`. A maintainer reviews and merges each promotion PR. Use a merge commit for promotions so contributors retain authorship. Squash or rebase merges can be appropriate for single-author feature PRs into `staging`. Changes to released code, including hotfixes, follow the same reviewed path.

The manual `Promote` workflow can open or update the promotion PR. A maintainer may also open it with `gh pr create --base testing --head staging` or `gh pr create --base main --head testing`. Review the commits, wait for the checks and merge by hand. Forks using different target branches should name the intended base explicitly.

Native CI checks Linux and macOS builds, package contents, the container, architecture and the compatibility gates. The promotion gate calls the same workflow for commits on `testing`. CI uploads native binaries and the Cargo source package as downloadable workflow artifacts. A release remains a maintainer decision.

## Project structure

| Path | Contents |
| --- | --- |
| `rust/src/parser/`, `rust/src/model/` | Language parsers and reusable syntax data. |
| `rust/src/canonical/` | Production graph schema, migrations, read/write logic and postprocessing. |
| `rust/src/cli/`, `rust/src/daemon/` | Public commands, MCP transports, client bindings and watcher. |
| `rust/src/pr_comment/` | Markdown rendering and risk gating for pull requests. |
| `rust/tests/` | Rust integration tests and cross-process compatibility harnesses. |
| `tests/fixtures/` | Small language examples for contributors. |
| `rust/assets/`, `rust/grammar-pack/` | Embedded resources and pinned grammar build inputs. |
| `code-review-graph-vscode/` | VS Code extension, distributed separately. |
| `docs/`, `skills/` | User documentation and agent workflows. |

## Adding language support

For a repository-specific language, configure `.code-review-graph/languages.toml` with the extension and node types you want to index. See the [custom language guide](docs/CUSTOM_LANGUAGES.md).

For built-in support, add the extension and grammar to the native parser dispatch, emit the corresponding syntax facts, and verify the persisted nodes and edges with a small real source fixture. Include source spans, calls, imports and any language-specific fallback. Exercise a fresh build, edit, deletion and incremental update. Changes to how existing indexes are interpreted need a migration or explicit invalidation strategy.

## Adding a platform target

1. Open a platform request with the client’s official MCP documentation and a tested client version.
2. Document the configuration path, server key, entry shape and any platform-specific fields. Extend the platform table and registration code in `rust/src/cli/install/`.
3. Preserve unrelated settings and comments, merge existing server entries, and scope uninstall to content the installer owns. Report a malformed configuration without overwriting it.
4. Exercise dry-run, install, reinstall and uninstall in an isolated home. Verify the real installed command starts the server and returns the expected tool catalog. Update the platform list, instructions and repository ignore entries for generated files when applicable.

## Reporting issues and security problems

For a bug report, include the native CLI version (`code-review-graph --version`), the operating system, the steps to reproduce and the relevant output. Use the repository issue forms for bugs, features and platform requests. Follow [the security policy](SECURITY.md) when reporting a vulnerability.

## License

Contributions are licensed under the MIT License.
