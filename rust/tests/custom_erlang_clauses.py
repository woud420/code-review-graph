"""Exercise call ownership when a custom grammar emits several declarations named sum."""

import json


PATH = "src/overloads.erl"
SOURCE = """\
-module(overloads).

sum([]) -> 0;
sum([H|T]) when is_number(H) -> H + sum(T).

sum(Items, N) -> lists:foldl(fun(H,A) -> H + A end, N, Items).

'check.version'(X) -> sum(X).
"""
EDITED = SOURCE.replace("sum([H|T])", "\nsum([H|T])").replace("'check.version'", "'check.new.version'")


def verify(graph, stage):
    declarations = [json.loads(row) for row in graph["declarations"]]
    functions = [row for row in declarations if row[0] == "Function" and row[2].startswith(f"{PATH}::")]
    if stage in ("unconfigured", "deleted"):
        assert not functions
        return

    shift = int(stage == "edited")
    quoted = "'check.new.version'" if shift else "'check.version'"
    quoted_key = f"{PATH}::{quoted}"
    assert any(row[1:4] == [quoted, quoted_key, None] for row in functions)
    sums = {row[2] for row in functions if row[1] == "sum"}
    assert len(sums) == 3, sums
    ranges = {(start, end): key for kind, key, start, end in map(json.loads, graph["symbols"]) if key in sums}
    assert set(ranges) == {(3, 3), (4 + shift, 4 + shift), (6 + shift, 6 + shift)}, ranges
    second, third = ranges[4 + shift, 4 + shift], ranges[6 + shift, 6 + shift]
    calls = {(source, target, line) for kind, source, target, path, line in map(json.loads, graph["edges"])
             if kind == "CALLS" and path == PATH}
    assert calls == {(second, second, 4 + shift), (second, "is_number", 4 + shift),
                     (third, "lists:foldl", 6 + shift), (quoted_key, "sum", 8 + shift)}, calls
