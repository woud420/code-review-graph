"""Run new-code checks against the pull request or push base."""

import json
import os
import re
import subprocess
import tempfile
from collections import defaultdict
from collections.abc import Iterator
from pathlib import Path

Diagnostic = tuple[str, int, str, str]
Findings = defaultdict[tuple[str, str, str], list[tuple[int, int, str]]]


def git(*args: str) -> str:
    return subprocess.check_output(["git", *args], text=True).rstrip("\n")


def base_commit() -> str:
    ref = os.getenv("LINT_BASE")
    event = os.getenv("GITHUB_EVENT_NAME")
    if not ref and event in {"pull_request", "merge_group", "push"}:
        payload = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
        if event == "pull_request":
            ref = payload["pull_request"]["base"]["sha"]
        elif event == "merge_group":
            ref = payload["merge_group"]["base_sha"]
        else:
            ref = payload["before"]
            if ref == "0" * 40:
                raise SystemExit("Initial push has no baseline. Set LINT_BASE to a known clean commit.")
    if not ref:
        remote = "refs/remotes/origin/main"
        ref = remote if git("for-each-ref", "--format=%(refname)", remote) else "HEAD^"
    return git("merge-base", "--", ref, "HEAD")


def check_clones(base: str) -> None:
    subprocess.run(
        [
            "npx",
            "--yes",
            "jscpd@5.5.0",
            "--baseline-from-ref",
            base,
            "--new-only",
            "--fail-on-new-clones",
            "--min-lines",
            "5",
            "--min-tokens",
            "50",
            "--format",
            "rust,python,javascript,typescript,tsx,jsx,bash",
            "--ignore",
            (
                "**/node_modules/**,**/.tools/**,**/.venv/**,**/dist/**,**/target/**,"
                "**/vendor/**,**/fixtures/**,**/tests/**,**/test/**,**/__tests__/**,"
                "**/tests.rs,**/test_*.py,**/*_test.py,**/*.test.*,**/*.spec.*"
            ),
            "--no-tips",
            ".",
        ],
        check=True,
    )


def output(root: Path, *command: str | Path) -> str:
    result = subprocess.run(command, cwd=root, text=True, stdout=subprocess.PIPE, check=False)
    if result.returncode not in (0, 1) or (result.returncode and not result.stdout.strip()):
        raise SystemExit(f"{command[0]} failed to produce diagnostics ({result.returncode})")
    return result.stdout


def snapshot(base: str, target: Path) -> None:
    # Materialize committed sources without switching branches or running checkout hooks.
    with tempfile.TemporaryFile() as archive:
        subprocess.run(["git", "archive", base], stdout=archive, check=True)
        archive.seek(0)
        subprocess.run(["tar", "-xf", "-"], cwd=target, stdin=archive, check=True)


def findings(root: Path, paths: set[str]) -> Findings:
    # Match occurrences by rule, path and source text. Line numbers are for reporting only.
    grouped: Findings = defaultdict(list)
    for path, line, code, message in diagnostics(root, paths):
        source = (root / path).read_text(encoding="utf-8").splitlines()[line - 1].strip()
        score = re.search(r"(?:complexity (?:of |is )?\(?|too complex \()(\d+)", message, re.I)
        value = int(score[1]) if score else 0
        grouped[path, code, source].append((value, line, message))
    return grouped


def compare(base: str) -> None:
    changed = set(git("diff", "--name-only", "--no-renames", "-z", base).split("\0")) - {""}
    if not any(
        path.endswith((".py", ".ts", ".mjs", ".js", ".rs", "Cargo.toml", "Cargo.lock")) for path in changed
    ):
        return
    # Rust diagnostics cover whole crates. An addition or deletion must trigger
    # both scans, even when no changed Rust path exists in one revision.
    rust = {p for p in changed if p.endswith((".rs", "Cargo.toml", "Cargo.lock"))}
    with tempfile.TemporaryDirectory() as folder:
        old = Path(folder).resolve()
        snapshot(base, old)
        before = findings(old, rust | {path for path in changed if (old / path).is_file()})
    after = findings(Path.cwd(), rust | {path for path in changed if Path(path).is_file()})
    errors = []
    for key, entries in after.items():
        path, code, _ = key
        prior = sorted(before[key], reverse=True)
        for index, (score, line, message) in enumerate(sorted(entries, reverse=True)):
            if index >= len(prior) or score > prior[index][0]:
                errors.append(f"{path}:{line} [{code}] {message}")
    if errors:
        raise SystemExit("\n".join(sorted(errors)))


def python_checks(root: Path, paths: set[str]) -> Iterator[Diagnostic]:
    files = sorted("./" + path for path in paths if path.endswith(".py"))
    if not files:
        return
    result = output(
        root,
        "ruff",
        "check",
        "--isolated",
        "--target-version",
        "py312",
        "--preview",
        "--select",
        "ASYNC221,B905,C901,PLW1510,BLE001,PLW1514",
        "--output-format",
        "json",
        *files,
    )
    for item in json.loads(result):
        yield (
            str(Path(item["filename"]).relative_to(root)),
            item["location"]["row"],
            item["code"],
            item["message"],
        )


def javascript_checks(root: Path, paths: set[str]) -> Iterator[Diagnostic]:
    files = sorted("./" + path for path in paths if path.endswith((".ts", ".mjs", ".js")))
    if not files:
        return
    rules = [
        "@typescript-eslint/no-floating-promises",
        "@typescript-eslint/no-misused-promises",
        "@typescript-eslint/no-non-null-assertion",
        "@typescript-eslint/no-unnecessary-type-assertion",
        "@typescript-eslint/no-unsafe-argument",
        "@typescript-eslint/no-unsafe-assignment",
        "@typescript-eslint/no-unsafe-member-access",
        "@typescript-eslint/no-unsafe-type-assertion",
        "complexity",
    ]
    if root != Path.cwd():
        for folder in ["node_modules", "code-review-graph-vscode/node_modules"]:
            (root / folder).symlink_to(Path.cwd() / folder, target_is_directory=True)
    # Parser samples are outside the extension's type program.
    typed = [f for f in files if f.startswith("./code-review-graph-vscode/") and f.endswith(".ts")]
    other = sorted(set(files) - set(typed))
    if typed:
        yield from eslint(root, typed, rules)
    if other:
        yield from eslint(root, other, ["complexity"])


def eslint(root: Path, files: list[str], rules: list[str]) -> Iterator[Diagnostic]:
    config = Path.cwd() / "ci/lint/eslint.config.mjs"
    settings: dict[str, object] = {rule: "error" for rule in rules}
    promises = "@typescript-eslint/no-floating-promises"
    if promises in rules:
        # node:test owns the promise returned by suite and test registration.
        registration = {"from": "package", "package": "node:test", "name": ["describe", "it"]}
        settings[promises] = ["error", {"allowForKnownSafeCalls": [registration]}]
    result = output(
        root,
        Path.cwd() / "node_modules/.bin/eslint",
        "--config",
        config,
        "--format",
        "json",
        "--rule",
        json.dumps(settings),
        *files,
    )
    for report in json.loads(result):
        path = str(Path(report["filePath"]).relative_to(root))
        for item in report["messages"]:
            if item.get("fatal") or item["ruleId"] is None:
                raise SystemExit(f"{path}: {item['message']}")
            if item["ruleId"] in rules:
                yield path, item["line"], item["ruleId"], item["message"]


def rust_checks(root: Path, paths: set[str]) -> Iterator[Diagnostic]:
    if not any(path.endswith((".rs", "Cargo.toml", "Cargo.lock")) for path in paths):
        return
    # Cargo defaults to libraries and binaries, excluding test-only code.
    production = [
        "clippy::unwrap_used",
        "clippy::expect_used",
        "clippy::print_stdout",
        "clippy::exit",
    ]
    rules = ["clippy::cognitive_complexity", "clippy::let_underscore_must_use", "clippy::unused_result_ok"]
    if not (root / "Cargo.toml").exists():
        return
    # Default builds include fallbacks that all-features builds compile out.
    for selected, targets in [
        (rules, ["--all-targets", "--all-features"]),
        (production, []),
        (production, ["--all-features"]),
    ]:
        command = [
            "cargo",
            "clippy",
            "--locked",
            "--workspace",
            *targets,
            "--message-format=json",
            "--target-dir",
            root / "target",
            "--",
            *(flag for rule in selected for flag in ("-W", rule)),
        ]
        result = subprocess.run(command, cwd=root, text=True, stdout=subprocess.PIPE, check=False)
        mode = "all-features" if "--all-features" in targets else "default"
        for path, line, rule, message in clippy_messages(result.stdout, selected):
            yield path, line, f"{rule} {mode}", message
        result.check_returncode()


def clippy_messages(report: str, rules: list[str]) -> Iterator[Diagnostic]:
    for row in report.splitlines():
        record = json.loads(row)
        if record["reason"] != "compiler-message":
            continue
        message = record["message"]
        if message["level"] == "error":
            raise SystemExit(message["rendered"])
        rule = (message["code"] or {}).get("code")
        if rule in rules:
            span = next(span for span in message["spans"] if span["is_primary"])
            yield span["file_name"], span["line_start"], rule, message["message"]


def diagnostics(root: Path, paths: set[str]) -> Iterator[Diagnostic]:
    yield from python_checks(root, paths)
    yield from javascript_checks(root, paths)
    yield from rust_checks(root, paths)


def main() -> None:
    base = base_commit()
    print(f"Lint baseline: {base}", flush=True)
    check_clones(base)
    report = subprocess.run(
        ["complexipy", "--diff", base, "-mx", "15", "--failed", "."],
        text=True,
        stdout=subprocess.PIPE,
        check=False,
    )
    if report.returncode:
        raise SystemExit(report.stdout or "complexipy failed")
    compare(base)


if __name__ == "__main__":
    main()
