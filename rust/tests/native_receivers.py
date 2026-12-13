"""Exercise language receiver corrections through the packaged native CLI."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import subprocess
import tempfile

from differential import git


class Graph:
    def __init__(self, binary, directory):
        self.binary = binary
        self.repo = directory / "repo"
        self.repo.mkdir()
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("CRG_")}
        self.env.update(HOME=str(directory), CRG_HOME=str(directory / "registry"),
                        CRG_DATA_DIR=str(directory / "graph"))
        git(self.repo, "init", "-q")

    def write(self, filename, source):
        path = self.repo / filename
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source, encoding="utf-8")

    def run(self, *args):
        return subprocess.check_output([self.binary, *args, "--repo", str(self.repo)],
                                       cwd=self.repo, env=self.env, text=True, timeout=30)

    def build(self):
        git(self.repo, "add", ".")
        git(self.repo, "commit", "-qm", "Initial receiver fixture")
        self.run("build", "-q")

    def update(self):
        summary = self.run("update")
        assert "Incremental:" in summary, summary

    def query(self, kind, target):
        return json.loads(self.run("query", kind, target))

    def calls(self, caller, *expected):
        edges = self.query("callees_of", caller)["edges"]
        actual = Counter(row["target"].removeprefix(f"{self.repo}/") for row in edges)
        assert actual == Counter(expected), (caller, actual, expected)
        for row in edges:
            if "::" not in row["target"]:
                assert row["confidence_tier"] == "UNRESOLVED", row


def go(graph):
    graph.write("go.mod", "module example.org/shop\n\ngo 1.22\n")
    graph.write("client.go", """package demo
type Client struct{}
func NewClient() *Client { return &Client{} }
func (c *Client) Close() {}
""")
    graph.write("use.go", """package demo
import ("bytes"; "net/http/httptest")
type Reader struct{}
func (r *Reader) Close() {}
type Flag struct{}
func (f *Flag) String() string { return "" }
func Local() {
    r := &Reader{}
    r.Close()
    c := NewClient()
    c.Close()
}
func External() {
    var buf bytes.Buffer
    _ = buf.String()
    ts := httptest.NewServer(nil)
    defer ts.Close()
}
""")
    service = """package web
type Context struct{}
func (c *Context) String() string { return "" }
type Server struct{}
func New() *Server { return &Server{} }
func (s *Server) NewContext() {}
"""
    graph.write("web/web.go", service)
    other = """package web
type Value struct{}
func (v *Value) String() string { return "" }
type Router struct{}
func (s *Router) NewContext() {}
"""
    graph.write("web/other.go", other)
    graph.write("mw/mw.go", """package mw
import api "example.org/shop/web"
func Handle(c *api.Context) { _ = c.String() }
func Setup() {
    srv := api.New()
    srv.NewContext()
}
""")
    graph.build()
    graph.calls("Local", "use.go::Reader.Close", "client.go::NewClient", "client.go::Client.Close")
    graph.calls("External", "String", "NewServer", "Close")
    graph.calls("Handle", "web/web.go::Context.String")
    graph.calls("Setup", "web/web.go::New", "web/web.go::Server.NewContext")
    graph.write("web/web.go", service.replace("*Server { return &Server{}", "*Router { return &Router{}"))
    graph.update()
    graph.calls("Setup", "web/web.go::New", "web/other.go::Router.NewContext")
    graph.write("web/web.go", service)
    graph.update()
    graph.calls("Setup", "web/web.go::New", "web/web.go::Server.NewContext")

    (graph.repo / "web/web.go").unlink()
    (graph.repo / "web/other.go").unlink()
    graph.update()
    graph.calls("Setup", "New", "NewContext")
    graph.write("web/web.go", service)
    graph.write("web/other.go", other)
    graph.update()
    graph.calls("Setup", "web/web.go::New", "web/web.go::Server.NewContext")


def python(graph):
    pool = """class Pool:
    def send(self): pass
class Proxy:
    def send(self): pass
class Base:
    def request(self): pass
class Manager(Base):
    @classmethod
    def create(cls) -> "Manager":
        return cls()
    def connect(self) -> "Pool":
        return Pool()
    def fetch(self):
        conn = self.connect()
        return conn.send()
"""
    graph.write("pool.py", pool)
    graph.write("client.py", """from pool import Manager
def chained():
    return Manager.create().fetch()
def run_client():
    manager = Manager()
    return manager.request()
""")
    graph.write("order.py", """class A:
    def action(self): pass
class B(A): pass
class C(A):
    def action(self): pass
class Child(B, C):
    def check(self): self.action()
class Partial(Missing, A):
    def uncertain(self): self.action()
class Cycle(Cycle):
    def loop(self): self.action()
class Reverse(C, B): pass
class Invalid(Child, Reverse):
    def inconsistent(self): self.action()
class Dynamic(factory(), A):
    def unknown(self): self.action()
""")
    graph.build()
    graph.calls("run_client", "pool.py::Manager", "pool.py::Base.request")
    graph.calls("Manager.fetch", "pool.py::Manager.connect", "pool.py::Pool.send")
    graph.calls("chained", "pool.py::Manager.create", "pool.py::Manager.fetch")
    graph.calls("Child.check", "order.py::C.action")
    graph.calls("Partial.uncertain", "action")
    graph.calls("Cycle.loop", "action")
    graph.calls("Invalid.inconsistent", "action")
    graph.calls("Dynamic.unknown", "action")
    graph.write("pool.py", pool.replace('"Pool"', '"Proxy"').replace("return Pool()", "return Proxy()"))
    graph.update()
    graph.calls("Manager.fetch", "pool.py::Manager.connect", "pool.py::Proxy.send")
    graph.write("pool.py", pool.replace("class Manager(Base):", "class Manager(Base):\n    def request(self): pass"))
    graph.update()
    graph.calls("run_client", "pool.py::Manager", "pool.py::Manager.request")


def callbacks(graph):
    graph.write("callbacks.py", """def outer(values):
    def parse_it(value): return value
    return list(map(parse_it, values))
def unrelated(parse_it, values):
    return list(map(parse_it, values))
class Source:
    def tidy(self, n): return n
    def start(self, values): return list(map(self.tidy, values))
    def conditional(self, enabled):
        def verify(n): return n
        return register(validator=verify if enabled else None)
""")
    graph.build()
    dead = json.loads(graph.run("refactor", "dead_code"))["dead_code"]
    assert not {"parse_it", "verify", "tidy"}.intersection(row["name"] for row in dead), dead
    for name, caller in [("parse_it", "outer"), ("Source.tidy", "start"), ("Source.verify", "conditional")]:
        refs = graph.query("references_to", name)
        assert [row["name"] for row in refs["results"]] == [caller], refs
        assert all(row["kind"] == "REFERENCES" for row in refs["edges"]), refs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    for check in (go, python, callbacks):
        with tempfile.TemporaryDirectory(prefix="crg-receivers-") as scratch:
            check(Graph(binary, Path(scratch).resolve()))
            print(f"Native {check.__name__} checks passed")


if __name__ == "__main__":
    main()
