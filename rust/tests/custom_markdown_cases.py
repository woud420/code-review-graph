"""Pinned upstream docs and the Markdown grammar configuration they document."""

import hashlib
import json
import re


DOCS_DIGEST = "313a5365be3ac1052ec7aa57aa6a9d252a3094a5e8aa9a8e25c02702cb22bf98"


def load(source):
    files = {}
    digest = hashlib.sha256()
    for path in sorted((source / "docs").rglob("*.md")):
        name = path.relative_to(source).as_posix()
        contents = path.read_bytes()
        digest.update(name.encode() + b"\0")
        digest.update(hashlib.sha256(contents).digest())
        files[name] = contents.decode("utf-8")
    assert digest.hexdigest() == DOCS_DIGEST, ("pinned docs/**/*.md fingerprint", digest.hexdigest())
    blocks = re.findall(r"^```toml\n(.*?)^```$", files["docs/CUSTOM_LANGUAGES.md"], re.MULTILINE | re.DOTALL)
    config, = (block for block in blocks if "[languages.markdown]" in block)
    return files, config


def verify(graph, files):
    indexed = {(path, language) for path, _, language in map(json.loads, graph["files"])}
    assert indexed == {(path, "markdown") for path in files}
    declarations = {tuple(row[:4]) for row in map(json.loads, graph["declarations"])}
    edges = set(map(tuple, map(json.loads, graph["edges"])))
    for path, title, parent, line in (
        ("docs/FEATURES.md", "v2.4.0 (Current)", "Features", 5),
        ("docs/ROADMAP.md", "Shipped", "Roadmap", 3),
        ("docs/ROADMAP.md", "v2.3.6", "Roadmap.Shipped", 7),
    ):
        container = f"{path}::{parent}"
        qualified = f"{container}.{title}"
        assert ("Class", title, qualified, parent) in declarations, (title, parent)
        assert ("CONTAINS", container, qualified, path, line) in edges, (qualified, line)
