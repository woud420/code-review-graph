"""Documented custom BibTeX and LaTeX extraction, including ordered name fields."""

import json

CONFIG = """
[languages.bibtex]
extensions = [".bib"]
grammar = "bibtex"
class_node_types = ["entry"]
name_field = ["key"]

[languages.latex]
extensions = [".tex"]
grammar = "latex"
class_node_types = ["section", "chapter", "subsection"]
function_node_types = ["new_command_definition"]
name_field = ["name", "text", "declaration"]
"""

FILES = {
    "refs.bib": "@article{smith2020,\n  title = {Hello},\n  author = {Smith}\n}\n",
    "paper.tex": "\\section{Introduction}\n\\newcommand{\\foo}{bar}\n",
}
EDITED = {
    "refs.bib": "@book{lee2024,\n  author = {Lee},\n  title = {World}\n}\n",
    "paper.tex": "\\section{Methods}\n\\newcommand{\\render}{body}\n",
}


def verify(graph, stage):
    symbols = [json.loads(row)[:2] for row in graph["symbols"]]
    selected = {
        (kind, qualified.split("::")[-1].rsplit(".", 1)[-1])
        for kind, qualified in symbols
        if qualified.split("::", 1)[0] in FILES and kind != "File"
    }
    expected = {
        "fresh": {("Class", "smith2020"), ("Class", "Introduction"), ("Function", "\\foo")},
        "edited": {("Class", "lee2024"), ("Class", "Methods"), ("Function", "\\render")},
    }
    assert selected == expected.get(stage, set()), (stage, selected)
