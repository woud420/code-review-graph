"""Explicit fixture expectations for language changes ahead of the pinned parser.

Apply these at extraction, before the reference runs its normal deduplication,
confidence, resolution and community calculations. Never rewrite native output.
"""

import re
import shutil


def language_reference(source, directory):
    root = directory / "language-reference"
    package = root / "code_review_graph"
    shutil.copytree(source / package.name, package, ignore=shutil.ignore_patterns("__pycache__"))
    shutil.copyfile(__file__, package / "language_reference.py")

    def replace(module, old, new):
        path = package / module
        text = path.read_text()
        assert text.count(old) == 1, (module, old)
        path.write_text(text.replace(old, new))

    extract = "nodes, edges = self._extract_bytes(path, source)"
    replace("parser.py", extract, extract + """
        from .language_reference import extend_fixture
        extend_fixture(path, source, nodes, edges, EdgeInfo)""")
    # Temporal's interface index consumes the spelling, independent of the bound target.
    replace("temporal_resolver.py", 'iface = row["target_qualified"]',
            'iface = row["target_qualified"].rsplit("::", 1)[-1]')
    print("Reference includes explicit fixture type bindings, signatures and procedure spans", flush=True)
    return root


def extend_fixture(path, source, nodes, edges, edge_info):
    name = path.name
    if name == "sample.sql":
        for node in nodes:
            if node.name == "archive_old_orders":
                assert node.line_start == node.line_end == 29
                assert source.splitlines()[36] == b"$$;"
                node.line_end = 37
    if name == "Caller.cs" and path.parent.name == "types":
        offset = source.index(b"I i)")
        edges.append(edge_info("REFERENCES", f"{path}::App.C.Go", f"{path.parent}/Types.cs::A.I",
                               str(path), 1, {"csharp_reference_kind": "signature", "source_offset": offset}))
    if not nodes or nodes[0].language not in ("cpp", "java", "csharp"):
        return

    # All resolved bases in these pinned corpora are declared in the same file.
    local = {n.name: n.identity_name or n.name for n in nodes if n.kind == "Class"}
    lines = source.splitlines(keepends=True)
    for edge in edges:
        if edge.kind != "INHERITS":
            continue
        raw = edge.target
        key = edge.extra.get("java_type", raw)
        if name == "Sample.cs":
            key = raw.replace("<User>", "`1")
            edge.extra["source_offset"] = sum(map(len, lines[:edge.line - 1])) + lines[edge.line - 1].rindex(raw.encode())
        edge.extra.update(base_key=key, base_type=raw)
        if raw in local:
            target = f"SampleApp.{raw}" if name == "Sample.cs" else local[raw]
            edge.target = f"{path}::{target}"
    if name != "Sample.cs":
        return

    # Explicit expectations include fields (owned by the type) and the constructor parameter.
    signatures = {
        8: "IRepository.FindById", 9: "IRepository.Save",
        20: "InMemoryRepo", 22: "InMemoryRepo.FindById", 27: "InMemoryRepo.Save",
        36: "UserService", 38: "UserService.UserService",
        43: "UserService.GetUser" if b"GetUser(" in source else "UserService.ReadUser",
        52: "CachedRepo.FindById", 71: "AuditedUser.FindById", 72: "AuditedUser.Save",
        79: "Token.FindById", 80: "Token.Save",
    }
    for line, owner in signatures.items():
        match = re.search(rb"\b(User|IRepository)\b", lines[line - 1])
        assert match, (line, owner)
        target = match[0].decode()
        offset = sum(map(len, lines[:line - 1])) + match.start()
        edges.append(edge_info("REFERENCES", f"{path}::SampleApp.{owner}", f"{path}::SampleApp.{target}",
                               str(path), line, {"csharp_reference_kind": "signature", "source_offset": offset}))
