#!/usr/bin/env bash
set -euo pipefail

python3 ci/lint/pins.py
python3 -B -m unittest discover -s ci/lint -p test_production.py

tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT

actionlint -shellcheck= -pyflakes=

git ls-files -z -- '*.md' | xargs -0 npx --yes markdownlint-cli@0.50.1 --config ci/lint/markdown.json
# The upstream attribution document links to its own source tree.
git ls-files -z -- '*.md' ':!rust/grammar-pack/UPSTREAM.md' | xargs -0 lychee --offline --include-fragments --no-progress

git ls-files -z -- '*.sh' '.beads/hooks/*' 'rust/assets/install/git-hooks/*' ':!tests/fixtures/**' |
  while IFS= read -r -d '' file; do
    case "$(head -n 1 "$file")" in
      *"/sh"|*" sh") sh -n "$file" ;;
      *) bash -n "$file" ;;
    esac
    shellcheck --include=2148,2164,3010,3040,2086,2337 "$file"
  done

# F401 belongs to parser fixtures, outside this selection. Keep its noqa markers.
git ls-files -z -- '*.py' | xargs -0 ruff check --isolated --target-version py312 \
  --select ANN401,ASYNC210,ASYNC220,ASYNC222,ASYNC230,ASYNC251,B006,B904,DTZ001,DTZ003,DTZ005,DTZ006,PGH003,PGH004,RUF100,S110,S112,S113 --config 'lint.external = ["F401"]'
files=()
while IFS= read -r -d '' file; do
  files+=("$file")
done < <(git ls-files -z -- '*.py')
report="$tmp/mypy.jsonl"
status=0
mypy --python-version 3.13 --follow-imports=skip --explicit-package-bases \
  --disallow-any-explicit --output json "${files[@]}" >"$report" || status=$?
if (( status != 0 )); then
  # Other type errors are outside the explicit-Any check.
  [[ $status == 1 && -s "$report" ]] || exit "$status"
  jq -s -e 'map(select(.code == "explicit-any" or .code == "syntax")) | . == [] or error(tostring)' "$report"
fi

git ls-files -z -- '*.ts' '*.mjs' | xargs -0 node_modules/.bin/eslint --config ci/lint/eslint.config.mjs
git ls-files -z -- '*.ts' '*.mjs' | xargs -0 node_modules/.bin/oxlint --import-plugin -A all -D import/no-cycle

cd code-review-graph-vscode
npx --yes --package=typescript@6.0.3 --package=dependency-cruiser@18.9.1 depcruise --config ../ci/lint/dependency-cruiser.cjs src/webview/graph.ts
