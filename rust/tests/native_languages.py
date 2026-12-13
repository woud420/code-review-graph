#!/usr/bin/env python3
"""Independently check native type bindings and SQL spans on the public graph."""

import argparse
import json
import os
import sqlite3
import subprocess
import tempfile
from pathlib import Path

from differential import git, new_repo

ATTRIBUTES = ("Test", "Fact", "TestMethod", "Theory", "DataTestMethod", "TestCase(1)",
              "TestCaseSource(\"data\")", "Xunit.Fact", "FactAttribute")
FILES = {
    "containers.hpp": """
        namespace util { template<class T> class Base {}; class Plain {}; }
        namespace other { class Child : public util::Base<int>, protected util::Plain {}; }
        template<class T> class Outer { template<class U> class Inner {}; };
        class Nested : public Outer<int>::Inner<double> {};
        class Parent {};
        class Global : public ::Parent {};
    """,
    "elsewhere.hpp": "namespace elsewhere { template<class T> class Base {}; }",
    "unrelated.cpp": "namespace third { class Unbound : public Base<int> {}; }",
    "Repo.java": "package app; public interface Store<T> { T get(); }",
    "Other.java": "package other; public interface Store<T> {}",
    "Impl.java": "package service; import app.Store; class Strings implements Store<String> {}",
    "Wildcard.java": "package service; import app.*; class All implements Store<Integer> {}",
    "Missing.java": "package service; import app.*; class No implements missing.Store<Integer> {}",
    "Conflict.java": "package service; import app.*; import other.*; class Two implements Store<Integer> {}",
    "Arities.cs": """namespace Shared;
        interface Contract {}
        interface Contract<T> {}
        class Basic : Contract {}
        class Typed : Contract<string> {}
    """,
    "Plain.cs": "namespace Shop; public interface I {}",
    "Types.cs": """namespace Shop;
        public interface I<T> {}
        public class Order {}
        public class Basket { public int Count() => 0; }
        public class Box<T> { public void Clear() {} }
    """,
    "More.cs": "namespace Other; public class Basket {} public class Plain {}",
    "MoreDerived.cs": "namespace Other; public class Derived : Plain {}",
    "Unused.cs": "namespace Shop; public class Plain {}",
    "Client.cs": """using Shop;
        namespace Client;
        public class Handler : I<int>, I<string> {
            public List<Order?[]> Read() => null;
            public void Write(Order value) {}
            private Order field;
            public Order Current { get; set; }
            public void Make() { var x = new Basket(); new Shop.Basket(); x.Count(); }
            public void Skip() { Basket b = new(); }
        }
    """,
    "Constructors.cs": """using Shop;
        class Scope {
            private Other.Basket b;
            void Generic() { var box = new Box<int> { }; box.Clear(); }
            void Local() { { var b = new Basket(); b.Count(); } b.Count(); }
            void External() { new Missing<int>(); }
        }
    """,
    "Ambiguous.cs": """using Shop; using Other;
        class Both { public void SkipBoth(Basket b) { var x = new Basket(); x.Count(); } }
    """,
    "Checks.cs": "using Shop; class Checks {\n" + "".join(
        f"[{attr}] void Case{i}() {{ var b = new Basket(); b.Count(); }}\n"
        for i, attr in enumerate(ATTRIBUTES)
    ) + "[OtherTest] void Ordinary() {} }",
    "procedure.sql": """CREATE OR REPLACE PROCEDURE app.refresh() LANGUAGE plpgsql AS $body$
BEGIN
  PERFORM 'CREATE TABLE not_a_statement';
  PERFORM 42;
END;
$body$;
CREATE PROCEDURE refresh_more() AS $$
BEGIN
  PERFORM 1;
END;
$$
LANGUAGE plpgsql;
CREATE TABLE tail(id int);
""",
}


def check(repo, db, run):
    def names(pattern, target):
        data = json.loads(run("query", pattern, target))
        assert data["status"] == "ok", data
        return sorted(row["name"] for row in data["results"])

    for target, expected in {
        "containers.hpp::Base": ["Child"], "elsewhere.hpp::Base": [],
        "containers.hpp::Plain": ["Child"], "Inner": ["Nested"],
        "Parent": ["Global"], "Repo.java::Store": ["All", "Strings"], "Other.java::Store": [],
        "Arities.cs::Shared.Contract": ["Basic"], "Arities.cs::Shared.Contract`1": ["Typed"],
        "Types.cs::Shop.I": ["Handler"], "Plain.cs::Shop.I": [],
        "Unused.cs::Shop.Plain": [], "More.cs::Other.Plain": ["Derived"],
    }.items():
        found = names("inheritors_of", target)
        assert found == expected, (target, expected, found)
    checks = [f"Case{i}" for i in range(len(ATTRIBUTES))]
    assert names("tests_for", "Types.cs::Shop.Basket.Count") == checks
    assert names("tests_for", "Types.cs::Shop.Basket") == checks
    assert names("references_to", "Order") == ["Handler", "Handler", "Read", "Write"]
    assert names("references_to", "Types.cs::Shop.Basket") == []
    assert names("callers_of", "More.cs::Other.Basket") == []
    assert names("callers_of", "Types.cs::Shop.Basket") == checks + ["Local", "Make", "Make"]
    assert names("callers_of", "Types.cs::Shop.Basket.Count") == checks + ["Local", "Make"]
    assert names("callers_of", "Types.cs::Shop.Box") == ["Generic"]
    assert names("callers_of", "Types.cs::Shop.Box.Clear") == ["Generic"]
    with sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True) as conn:
        constructors = conn.execute("""
            SELECT COUNT(*) FROM edges WHERE kind='CALLS' AND target_qualified=?
                AND json_extract(extra,'$.csharp_call_kind')='constructor'
            """, (str(repo / "Types.cs::Shop.Basket"),)).fetchone()[0]
        assert constructors == len(ATTRIBUTES) + 3, constructors
        bases = conn.execute("""
            SELECT json_extract(extra,'$.base_type') FROM edges
            WHERE kind='INHERITS' AND target_qualified=? ORDER BY 1
            """, (str(repo / "Types.cs::Shop.I"),)).fetchall()
        assert bases == [("I<int>",), ("I<string>",)], bases
        spans = conn.execute("""
            SELECT name,line_start,line_end FROM nodes WHERE language='sql'
            AND kind!='File' ORDER BY line_start
            """).fetchall()
        assert spans == [("refresh", 1, 6), ("refresh_more", 7, 12), ("tail", 13, 13)], spans


def main(binary):
    with tempfile.TemporaryDirectory() as folder:
        base = Path(folder).resolve()
        repo, data = base / "repo", base / "data"
        env = {k: v for k, v in os.environ.items() if not k.startswith("CRG_")}
        env.update(CRG_HOME=str(base / "home"), CRG_DATA_DIR=str(data))

        def run(*args):
            return subprocess.check_output([binary, *args, "--repo", str(repo)],
                                           env=env, cwd=repo, text=True, timeout=45)

        new_repo(repo, FILES)
        run("build", "-q")
        db = data / "graph.db"
        check(repo, db, run)
        sql = repo / "procedure.sql"
        sql.write_text(FILES[sql.name].replace("42;", "43;"))
        changes = json.loads(run("detect-changes", "--base", "HEAD"))
        assert [n["name"] for n in changes["changed_functions"]] == ["refresh"], changes
        sql.write_text(FILES[sql.name])
        for name in ["Types.cs", "Repo.java"]:
            (repo / name).unlink()
        git(repo, "commit", "-qam", "remove declaration files")
        run("update", "-q")
        with sqlite3.connect(db) as conn:
            stale = conn.execute("""
                SELECT source_qualified,target_qualified FROM edges
                WHERE target_qualified LIKE '%/Types.cs::%' OR target_qualified LIKE '%/Repo.java::%'
                OR source_qualified LIKE '%/Types.cs::%'
                """).fetchall()
            assert not stale, stale
        git(repo, "revert", "--no-edit", "HEAD")
        run("update", "-q")
        check(repo, db, run)
        assert "Incremental: 0 files updated" in run("update")
        print("C++, Java, C# and PostgreSQL passed fresh, removed, restored and no-op checks.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    main(parser.parse_args().binary.resolve())
