"""Native search, JSX call ownership, communities, entry points and Helm regressions."""
import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile

from canonical_parity import read_graph
from differential import git


class Project:
    def __init__(self, binary, root):
        self.binary = binary
        self.root = root / "repo"
        self.data = root / "data"
        self.root.mkdir()
        git(self.root, "init", "-q")
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("CRG_")}
        self.env.update(CRG_HOME=str(root / "home"), CRG_DATA_DIR=str(self.data))

    def write(self, path, source):
        full = self.root / path
        full.parent.mkdir(parents=True, exist_ok=True)
        full.write_text(source, encoding="utf-8")
        return full

    def run(self, *args):
        if args[0] in ("build", "update"):
            git(self.root, "add", "-A")
            git(self.root, "commit", "-qm", "fixture", "--allow-empty")
        return subprocess.check_output(
            [self.binary, *args, "--repo", self.root], env=self.env, cwd=self.root,
            text=True, timeout=30,
        )

    def rows(self, query):
        db = sqlite3.connect(self.data / "graph.db")
        try:
            return db.execute(query).fetchall()
        finally:
            db.close()


def search(project):
    project.write("src/long_component_path/session.py", "def auth(): return True\n")
    for i in range(60):
        project.write(f"tests/auth/test_auth_{i}.py", "def test_auth(): assert True\n")
    project.run("build", "-q")

    def hits(query, *args):
        result = json.loads(project.run("search", query, "--limit", "3", *args))
        assert result["search_mode"] == "fts"
        return [row["name"] for row in result["results"]]

    assert hits("auth") == ["auth", "test_auth", "test_auth"], hits("auth")
    assert hits("auth test")[0] == "test_auth"
    assert hits("auth", "--kind", "Test") == ["test_auth"] * 3


def callbacks(project):
    project.write("save.ts", "export function save() {}\n")
    project.write("cart.tsx", """import { save as persist } from './save';
function handleSave() {}
function unusedHelper() {}
function label() {}
function formatPrice(item) { return item.price; }
export function Cart(items) {
  const entries = items.map(r => formatPrice(r));
  return <button onClick={handleSave} onBlur={persist}>{label}</button>
}
export function Other({handleSave}) {
  return <button onClick={handleSave} onBlur={event => formatPrice(event)}/>
}
export const total = rows => rows.length;
""")
    project.run("build", "-q")
    edges = set(project.rows(
        "SELECT kind,source_qualified,target_qualified FROM edges WHERE kind IN ('CALLS','REFERENCES')"
    ))
    cart = f"{project.root}/cart.tsx::"
    assert ("CALLS", cart + "Cart", cart + "formatPrice") in edges, edges
    assert ("CALLS", cart + "Other", cart + "formatPrice") in edges
    refs = {(src, dst) for kind, src, dst in edges if kind == "REFERENCES"}
    assert refs == {(cart + "Cart", cart + "handleSave"),
                    (cart + "Cart", f"{project.root}/save.ts::save")}, refs
    names = {row[0] for row in project.rows("SELECT name FROM nodes WHERE kind='Function'")}
    assert "total" in names and not {"r", "event", "rows"} & names, names
    report = json.loads(project.run("refactor", "dead_code"))
    dead = {row["name"] for row in report["dead_code"]}
    assert "unusedHelper" in dead and not {"handleSave", "save"} & dead, dead


def tsx_communities(project):
    # Exercise directory grouping even on hosts with optional Leiden support.
    project.env["CRG_IGRAPH_LIBRARY"] = str(project.data / "absent")
    cart = """function subtotal() { return 42; }
export function Cart() { return <p>{subtotal()}</p>; }
"""
    project.write("app/cart.tsx", cart)
    project.write("app/order.tsx", """function discount() { return 10; }
export function Order() { return <p>{discount()}</p>; }
""")
    project.write("lib/tax.ts", "export function tax() { return 5; }\n")
    project.run("build", "-q")

    for helper in ("total", "subtotal"):
        project.write("app/cart.tsx", cart.replace("subtotal", helper))
        # Each clean build registers its data directory for subsequent commands.
        summary = project.run("update", "--data-dir", project.data)
        assert "Incremental: 1 files updated" in summary, summary
        fresh = project.data.parent / helper
        project.run("build", "-q", "--data-dir", fresh)
        updated = read_graph(project.data / "graph.db", project.root)
        clean = read_graph(fresh / "graph.db", project.root)
        for group, expected in clean.items():
            actual = updated[group]
            assert actual == expected, (helper, group, actual - expected, expected - actual)
        names = project.rows("SELECT name, size FROM communities")
        assert names == [(f"app-{helper}", 4)], names
        project.run("postprocess", "--data-dir", project.data)
        refreshed = read_graph(project.data / "graph.db", project.root)
        assert refreshed["communities"] == clean["communities"]


def flows(project):
    project.write("Checkout.tsx", """function CheckoutForm() { return <form />; }
export function CheckoutPage() { return <CheckoutForm />; }
""")
    def roots():
        return project.rows(
            "SELECT n.name,f.node_count FROM flows f JOIN nodes n ON n.id=f.entry_point_id"
        )
    project.run("build", "-q")
    assert roots() == [("CheckoutPage", 2)], roots()
    project.write("checkout.test.tsx", """import { CheckoutPage } from './Checkout';
test('renders checkout', () => render(<CheckoutPage />));
""")
    for command in ("update", "build"):
        project.run(command, "-q")
        assert roots() == [("CheckoutPage", 2)], roots()
    project.write("App.tsx", """import { CheckoutPage } from './Checkout';
export function App() { return <CheckoutPage />; }
""")
    project.run("update", "-q")
    assert roots() == [("App", 3)], roots()
    (project.root / "App.tsx").unlink()
    project.run("update", "-q")
    assert roots() == [("CheckoutPage", 2)], roots()


def helm(project):
    metadata = "apiVersion: v2\nname: chart\nversion: 1.0.0\n"
    parent = "site"
    child = "site/charts/worker"
    for chart in (parent, child):
        project.write(f"{chart}/values.yaml", "replicas: 2\n")
        project.write(f"{chart}/Chart.yaml", metadata)
    page = project.write("site/templates/ui.yaml", "copies: {{ .Values.replicas }}\n")
    task = project.write(f"{child}/templates/job/run.yml", "kind: Job\ncopies: {{- $.Values.replicas }}\n")
    project.write("site/templates/plain.yaml", """a: .Values
b: {{ printf ".Values }}" }}
c: {{/* .Values */}}
d: {{ .ValuesExtra }}
e: {{ $context.Values }}
f: {{ .Values.replicas
""")
    def links():
        return set(project.rows(
            "SELECT source_qualified,target_qualified,line FROM edges WHERE kind='IMPORTS_FROM'"
        ))
    project.run("build", "-q")
    owner = (str(page), str(project.root / parent / "values.yaml"), 1)
    nested = (str(task), str(project.root / child / "values.yaml"), 2)
    assert links() == {owner, nested}, links()
    impact = json.loads(project.run("impact", "--files", f"{child}/values.yaml"))
    assert str(task) in impact["impacted_files"] and str(page) not in impact["impacted_files"], impact
    for file, text in (("Chart.yaml", metadata), ("values.yaml", "replicas: 4\n")):
        (project.root / child / file).unlink()
        project.run("update", "-q")
        assert links() == {owner}, links()
        project.write(f"{child}/{file}", text)
        project.run("update", "-q")
        assert links() == {owner, nested}, links()
    project.write("site/templates/ui.yaml", "copies: 3\n")
    project.run("update", "-q")
    assert links() == {nested}, links()
    project.write("site/templates/ui.yaml", "copies: {{ .Values.replicas }}\n")
    project.run("update", "-q")
    assert links() == {owner, nested}, links()
    project.run("forget", "site/Chart.yaml")
    assert links() == {nested}, links()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    binary = parser.parse_args().binary.resolve()
    for case in (search, callbacks, tsx_communities, flows, helm):
        with tempfile.TemporaryDirectory() as name:
            case(Project(binary, Path(name).resolve()))
            print(f"{case.__name__} passed")
