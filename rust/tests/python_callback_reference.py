"""Apply Python's AST callback bindings to the pinned graph writer for parity tests."""

import ast
import os
from collections import defaultdict
from pathlib import Path

from code_review_graph.cli import main
from code_review_graph.graph import GraphStore
from code_review_graph.parser import CodeParser, EdgeInfo


def values(node):
    if isinstance(node, ast.Call):
        yield from node.args
        yield from (keyword.value for keyword in node.keywords)
    elif isinstance(node, ast.List):
        yield from node.elts
    elif isinstance(node, ast.Dict):
        yield from node.values
    elif isinstance(node, (ast.Assign, ast.AugAssign, ast.AnnAssign)):
        target = node.targets[-1] if isinstance(node, ast.Assign) else node.target
        if isinstance(target, (ast.Attribute, ast.Subscript)):
            yield node.value


def branches(expr):
    if isinstance(expr, ast.IfExp):
        yield from branches(expr.body)
        yield from branches(expr.orelse)
    elif isinstance(expr, (ast.Name, ast.Attribute)):
        yield expr


def callbacks(tree, functions):
    bindings = defaultdict(lambda: defaultdict(list))
    scopes, candidates = {}, []
    function = (ast.FunctionDef, ast.AsyncFunctionDef)
    for node in ast.walk(tree):
        scope = scopes.get(node)
        if isinstance(node, function + (ast.ClassDef,)):
            bindings[scope][node.name].append(node)
            scope = node
        elif isinstance(node, ast.arg):
            bindings[scope][node.arg].append(node)
        elif isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store):
            bindings[scope][node.id].append(node)
        if isinstance(scope, function) and scope.lineno in functions:
            for value in values(node):
                candidates.extend((scope, expr) for expr in branches(value))
        for child in ast.iter_child_nodes(node):
            scopes[child] = scope

    for scope, expr in candidates:
        owner = functions[scope.lineno]
        if isinstance(expr, ast.Name):
            name = expr.id
            if len(name) < 2 or name.isupper() or name in CodeParser._VALUE_REF_SKIP_NAMES:
                continue
            while isinstance(scope, function) and name not in bindings[scope]:
                scope = scopes[scope]
            if isinstance(scope, ast.ClassDef):
                scope = None
        elif isinstance(expr.value, ast.Name) and expr.value.id == "self":
            name = expr.attr
            while isinstance(scope, function):
                scope = scopes[scope]
            if not isinstance(scope, ast.ClassDef):
                continue
        else:
            continue
        definitions = bindings[scope].get(name, [])
        if len(definitions) == 1 and isinstance(definitions[0], function):
            yield owner, expr.lineno, name, functions.get(definitions[0].lineno)
        elif isinstance(scope, function):
            yield owner, expr.lineno, name, None


resolve = CodeParser._resolve_call_targets


def annotated_chains(tree, path):
    """Independently prove calls like Imported.make().run() from the imported source."""
    imports = {}
    for node in tree.body:
        if isinstance(node, ast.ImportFrom) and node.level == 1 and node.module:
            source = path.parent.joinpath(*node.module.split(".")).with_suffix(".py")
            for alias in node.names:
                imports[alias.asname or alias.name] = source, alias.name
    for node in ast.walk(tree):
        match node:
            case ast.Call(func=ast.Attribute(value=ast.Call(func=ast.Attribute(
                    value=ast.Name(id=name), attr=factory)), attr=method)) if name in imports:
                source, owner = imports[name]
            case _:
                continue
        if not source.is_file():
            continue
        module = ast.parse(source.read_bytes(), filename=str(source))
        classes = [n for n in module.body if isinstance(n, ast.ClassDef) and n.name == owner]
        if len(classes) != 1:
            continue
        definitions = [n for n in classes[0].body if isinstance(n, ast.FunctionDef)]
        factories = [n for n in definitions if n.name == factory]
        if len(factories) != 1 or sum(n.name == method for n in definitions) != 1:
            continue
        producer = factories[0]
        if not any(isinstance(d, ast.Name) and d.id == "classmethod" for d in producer.decorator_list):
            continue
        if isinstance(producer.returns, ast.Constant) and producer.returns.value == owner or (
                isinstance(producer.returns, ast.Name) and producer.returns.id == owner):
            yield (node.lineno, method), owner


def resolve_callbacks(self, nodes, edges, file_path):
    result = resolve(self, nodes, edges, file_path)
    if not file_path.endswith(".py"):
        return result
    functions = {node.line_start: self._node_qualified(node)
                 for node in nodes if node.kind in {"Function", "Test"}}
    path = Path(file_path)
    tree = ast.parse(path.read_bytes(), filename=file_path)
    proven = dict(annotated_chains(tree, path))
    for edge in result:
        owner = proven.get((edge.line, edge.target))
        if edge.kind == "CALLS" and owner and edge.extra.get("receiver_form") == "expression":
            edge.extra.update(receiver_binding="class", receiver_class=owner)
    corrections = list(callbacks(tree, functions))
    sites = {(caller, line, name) for caller, line, name, _ in corrections}
    kept = [edge for edge in result if edge.kind != "REFERENCES"
            or (edge.source, edge.line, edge.target.split("::")[-1]) not in sites]
    kept.extend(EdgeInfo("REFERENCES", caller, target, file_path, line)
                for caller, line, _, target in corrections if target)
    return kept


settle = GraphStore._settle_collision_endpoints


def settle_callbacks(self):
    changes = settle(self)
    # The merged writer flattens nested functions into their enclosing class.
    # A unique callback definition inside the caller identifies the correct twin.
    rows = self._conn.execute("""
        SELECT e.id, min(t.qualified_name)
        FROM edges e JOIN nodes s ON e.source_qualified=s.qualified_name
        JOIN nodes t ON t.file_path=s.file_path AND t.qualified_name IN (
            SELECT value FROM json_each(e.extra, '$.ambiguous_targets'))
        WHERE e.kind='REFERENCES' AND s.language='python' AND e.confidence_tier='AMBIGUOUS'
            AND t.line_start > s.line_start AND t.line_end <= s.line_end
        GROUP BY e.id HAVING COUNT(*)=1
    """).fetchall()
    self._conn.executemany("""
        UPDATE edges SET target_qualified=?, extra='{}', confidence=1.0,
            confidence_tier='EXTRACTED', target_resolution='direct' WHERE id=?
    """, [(target, edge) for edge, target in rows])
    return changes + len(rows)


def install():
    # Spawned parser processes would lose the in-process AST oracle.
    os.environ["CRG_SERIAL_PARSE"] = "1"
    CodeParser._resolve_call_targets = resolve_callbacks
    GraphStore._settle_collision_endpoints = settle_callbacks


if __name__ == "__main__":
    install()
    main()
