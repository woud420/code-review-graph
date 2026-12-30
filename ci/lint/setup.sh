#!/usr/bin/env bash
set -euo pipefail

python3 ci/lint/pins.py

# Install only in this checkout. Each row pins the archive and its binary member.
platform=$(uname -s)-$(uname -m)
dest=ci/lint/.tools
mkdir -p "$dest/bin"
archive=$(mktemp)
trap 'rm -f "$archive"' EXIT
found=false
while read -r target digest url member; do
  [[ "$target" == "$platform" ]] || continue
  found=true
  tool=${member##*/}
  echo "Installing $tool"
  curl -fsSL --retry 3 "$url" -o "$archive"
  printf '%s  %s\n' "$digest" "$archive" | shasum -a 256 -c -
  tar -xzOf "$archive" "$member" > "$dest/bin/$tool"
  chmod +x "$dest/bin/$tool"
done < ci/lint/tools.lock
if ! $found; then
  echo "No pinned binaries for $platform. Install the tools on PATH." >&2
  exit 1
fi

python3 -m venv "$dest"
"$dest/bin/python" -m pip install --disable-pip-version-check ruff==0.17.8 complexipy==7.0.0 mypy==2.5.0

npm ci --ignore-scripts --prefix code-review-graph-vscode
npm install --ignore-scripts --no-save --no-package-lock \
  eslint@10.17.0 typescript-eslint@8.79.0 typescript@6.0.3 \
  @eslint-community/eslint-plugin-eslint-comments@4.8.1 oxlint@1.100.0 @types/node@26.6.12 \
  @types/d3@7.4.3
