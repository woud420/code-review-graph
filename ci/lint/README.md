# Lint checks

Run `make lint-tools` once and after pin changes. Run `make lint-all` from the repository root.
Stage new files before checking locally so Git can see them.
The Lint job uses the pull request base or the previous push commit.
Local runs use the remote default branch when available, then the first parent.
Use `LINT_BASE=HEAD^ make lint-all` to replay a single commit. Fetch the base first in shallow clones.

## New code

Base and working-tree Clippy runs use separate build directories. Sharing a
target directory can replay diagnostics for a different revision. The first
comparison on a Rust change can take longer to compile.

Typed checks use the VS Code extension project. Parser samples keep syntax and
complexity checks only. The floating-promise rule permits suite and test
registration through `describe` and `it` from `node:test`. New unhandled
promises in the callbacks or extension still fail.

Run the comparison regressions after installing the lint tools.
They use temporary Git repositories and the real Ruff, ESLint and Clippy binaries.

```sh
PATH="$PWD/ci/lint/.tools/bin:$PATH" python3 -m unittest discover -s ci/lint
```

- jscpd compares production clones with the merge base at five lines and 50 tokens.
  Test trees, fixture directories, dependencies and build output are excluded.
- `new_code.py` matches diagnostics by path, rule and source line text, keeping repeated occurrences. A moved line keeps its allowance. Editing that line can require fixing an existing finding.
- Clippy checks `clippy::cognitive_complexity`, `clippy::let_underscore_must_use`, `clippy::unused_result_ok`.
- complexipy fails new or more complex Python functions above 15.
- ESLint checks `@typescript-eslint/no-floating-promises`, `@typescript-eslint/no-misused-promises`, `@typescript-eslint/no-non-null-assertion`, `@typescript-eslint/no-unnecessary-type-assertion`, `@typescript-eslint/no-unsafe-argument`, `@typescript-eslint/no-unsafe-assignment`, `@typescript-eslint/no-unsafe-member-access`, `@typescript-eslint/no-unsafe-type-assertion`, `complexity`.
- Lychee checks all tracked Markdown offline, except the copied `rust/grammar-pack/UPSTREAM.md`.
- Ruff checks `ASYNC221`, `B905`, `C901`, `PLW1510`, `BLE001`, `PLW1514`.

## Production Rust diagnostics

Library and binary builds compare `unwrap_used`, `expect_used`, `print_stdout`
and `exit` with the base. Lint checks the default and all-features configurations
separately so it covers fallback implementations as well as optional providers.
New occurrences fail even when an identical line already exists. Existing calls
can move within their file. Test helpers, integration tests and examples keep the
existing all-target checks. Prefer returning an error or handling it explicitly.
Document exceptional invariants and intentional output at the narrowest site.

Run `python3 -m unittest discover -s ci/lint -p test_production.py` to exercise
the comparison with a temporary crate, including an added test file.

## Updating tools

Update every platform row in `tools.lock` from the same upstream release.
Verify each archive against upstream checksums before changing the recorded SHA-256.
`python3 ci/lint/pins.py` checks coverage and release consistency.
`make lint-tools` verifies the downloaded archive for this machine.
Keep package versions exact, then run `make lint-all` and test a known violation before merging.
