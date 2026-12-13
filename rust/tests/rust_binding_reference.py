"""Run the verified Python writer with lexical evidence for bare Rust callbacks."""

from code_review_graph.cli import main
from code_review_graph.parser import CodeParser


def binds(pattern, name):
    if pattern is None or pattern.type in {"scoped_identifier", "scoped_type_identifier"}:
        return False
    if pattern.type in {"identifier", "shorthand_field_identifier"}:
        return pattern.text.removeprefix(b"r#") == name
    return any(binds(c, name) for c in pattern.named_children
               if c not in (pattern.child_by_field_name("type"), pattern.child_by_field_name("condition")))


def local_call(call):
    callee = call.child_by_field_name("function")
    if callee is None or callee.type != "identifier":
        return False
    name = callee.text.removeprefix(b"r#")
    node = call
    while parent := node.parent:
        field = parent.child_by_field_name
        if parent.type in {"function_item", "closure_expression"} and node == field("body"):
            if binds(field("parameters"), name):
                return True
        if parent.type in {"function_item", "const_item", "static_item"}:
            return False
        if parent.type == "match_arm" or parent.type == "for_expression" and node == field("body"):
            if binds(field("pattern"), name):
                return True
        if parent.type == "block":
            if any(c.type == "let_declaration" and c.end_byte <= node.start_byte
                   and binds(c.child_by_field_name("pattern"), name) for c in parent.named_children):
                return True
        if parent.type == "let_chain" or (
            parent.type in {"if_expression", "while_expression"} and node.type == "block"
        ):
            condition = parent if parent.type == "let_chain" else field("condition")
            tests = condition.named_children if condition.type == "let_chain" else [condition]
            if any(c.type == "let_condition" and c.end_byte <= node.start_byte
                   and binds(c.child_by_field_name("pattern"), name) for c in tests):
                return True
        node = parent
    return False


extract, resolve = CodeParser._extract_calls, CodeParser._resolve_call_targets


def extract_calls(self, child, source, language, file_path, nodes, edges, *args, **kwargs):
    before = len(edges)
    result = extract(self, child, source, language, file_path, nodes, edges, *args, **kwargs)
    if language == "rust" and len(edges) > before and local_call(child):
        assert len(edges) == before + 1 and edges[-1].kind == "CALLS"
        edges[-1].extra["local_call"] = (child.child_by_field_name("function").text.decode(), child.start_byte)
    return result


def resolve_calls(self, nodes, edges, file_path):
    # The file resolver can replace bare names. Restore lexical evidence before TESTED_BY is derived.
    resolved = resolve(self, nodes, edges, file_path)
    for edge in resolved:
        if binding := edge.extra.pop("local_call", None):
            edge.target, offset = binding
            edge.extra.update(receiver_binding="local", source_offset=offset)
    return resolved


if __name__ == "__main__":
    CodeParser._extract_calls = extract_calls
    CodeParser._resolve_call_targets = resolve_calls
    main()
