# Pull Request

<!-- Base branch: feature and fix PRs target `staging` (the default). Do not open PRs
     against `testing` or `main`; those only receive promotion PRs from the maintainer.
     See CONTRIBUTING.md "Branching and promotion". -->

## Linked issue

<!-- Link the issue this PR addresses, e.g. "Closes #123".
     If there is no issue, briefly say why (e.g. trivial typo fix). -->

Closes #

## What & why

<!-- What does this PR change, and why is the change needed? -->

## How it was tested

<!-- Record the actual commands, scenarios exercised and results. For public behavior
     changes, include the comparison with the pinned reference. -->

```bash
make check
make action-render-parity   # example for PR comment changes
```

## Checklist

<!-- Mirrors the requirements in CONTRIBUTING.md ("Making Changes" and "Code Style"). -->

- [ ] Tests added for new functionality
- [ ] `make check` passes, including formatting, Clippy, type checks and Rust tests
- [ ] Public behavior changes have a comparison against the pinned reference
- [ ] User documentation and changelog updated for changes users will see
