"""Check which imports actually load modules and how they affect paths and cycles."""

import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

from differential import new_repo, verify_source
from query_parity import probe


FILES = {
    "literal.js": "require(`'b'`);\n",
    "lib/quoted.rb": "def load_it\n  require_relative %q(b)\nend\n",
    "lib/computed.rb": 'require "path\\tfile"\nautoload :A, ""\n',
    "one.py": "import typing as t\nif t.TYPE_CHECKING:\n    from two import Y\nclass X: pass\n",
    "two.py": "from typing import TYPE_CHECKING as TC\nif TC:\n    from one import X\nclass Y: pass\n",
    "shadow.py": "import typing as t\nt = object()\nif t.TYPE_CHECKING:\n    from two import Y\n",
    "condition.py": "from typing import TYPE_CHECKING as TC\nif DEBUG and TC:\n    from two import Y\n",
    "parameter.py": "from typing import TYPE_CHECKING as TC\ndef read(TC):\n    if TC:\n        from two import Y\n",
    "dead.js": "if (false) { require('./b'); }\n",
    "hex.py": "if 0xb:\n    from two import Y\nelse:\n    from one import X\n",
    "module.py": "import typing as t\nif (t).TYPE_CHECKING:\n    from two import Y\n",
    "a.js": "function lazy() { return require('./b'); }\nconst b = require('./b.js');\n",
    "b.js": "require('./a');\nrequire('./a');\n",
    "dynamic.js": "import('./later');\nrequire('package');\nrequire(`./commands/${name}`);\n",
    "later.js": "require(`./dynamic`);\n",
    "types.ts": "export type X = number;\nexport type Y = string;\nexport const y = 1;\n",
    "only.ts": "import { type X, type Y } from './types';\n",
    "mixed.ts": "import { type X, y } from './types';\n",
    "lazy.ts": "import type { X } from './types';\nexport const load = () => import('./types');\n",
    "sync.ts": "import type { X } from './types';\nconst b = require('./types');\n",
    "keep/tsconfig.json": '{"compilerOptions":{"verbatimModuleSyntax":true}}',
    "keep/inline.ts": "import { type X } from '../types';\n",
    "keep/explicit.ts": "import type { X } from '../types';\n",
    "base.json": """{
        // A config chain may declare paths and options in different directories.
        "compilerOptions": {
            "paths": {"@lib/*": ["missing/*", "lib/*",],},
            "importsNotUsedAsValues": "preserve",
        },
    }""",
    "lib/model.ts": "export type X = number;\n",
    "app/jsconfig.json": '{"compilerOptions":{"baseUrl":"unused"}}',
    "app/tsconfig.app.json": '{"extends":"../base", /* inherited */ "compilerOptions":{},}',
    "app/use.ts": "import {type X} from '@lib/model';\n",
    "app/nested/tsconfig.json": '{"extends":"../tsconfig.app.json","compilerOptions":{"baseUrl":"src"}}',
    "app/nested/tsconfig.app.json": '{"compilerOptions":{"baseUrl":"unused"}}',
    "app/nested/src/lib/model.ts": "export type X = string;\n",
    "app/nested/use.ts": "import {type X} from '@lib/model';\n",
    "chain/tsconfig.json": '{"extends":"./parent"}',
    "chain/parent.json": '{"extends":"./tsconfig", "compilerOptions":{"baseUrl":"..","paths":{"types":["missing"]}}}',
    "chain/use.ts": "import 'lib/model';\nimport 'types';\n",
    "lib/a.rb": "class A\n  def self.load!\n    require_relative 'b'\n  end\nend\n",
    "lib/b.rb": "require_relative 'a'\n",
    "lib/c.rb": "module C\n  autoload :D, 'c/d'\nend\n",
    "lib/c/d.rb": "module C\n  class D\n  end\nend\n",
}


def imports(database, root):
    with closing(sqlite3.connect(database)) as db:
        rows = db.execute("""
            SELECT source_qualified, target_qualified, line, extra
            FROM edges WHERE kind='IMPORTS_FROM' ORDER BY 1,2,3
        """)
        prefix = str(root) + os.sep
        return [(src.removeprefix(prefix), dst.removeprefix(prefix), line, json.loads(extra or "{}"))
                for src, dst, line, extra in rows]


def check(source, binary):
    verify_source(source)
    with tempfile.TemporaryDirectory(prefix="import-cycles-") as tmp:
        base = Path(tmp).resolve()
        root = base / "project"
        new_repo(root, FILES)
        env = {k: v for k, v in os.environ.items() if not k.startswith(("PYTHON", "CRG_", "FASTMCP_"))}
        env.update(CRG_HOME=str(base / "home"), PYTHONDONTWRITEBYTECODE="1", NO_COLOR="1")
        reference = [sys.executable, "-m", "code_review_graph"]
        native = [str(binary)]
        python_env = dict(env, PYTHONPATH=str(source), CRG_DATA_DIR=str(base / "python"))
        rust_env = dict(env, CRG_DATA_DIR=str(base / "rust"))
        for cmd, options in ((reference, python_env), (native, rust_env)):
            subprocess.run(cmd + ["build", "--repo", str(root)], env=options, cwd=root,
                           check=True, timeout=60, capture_output=True, text=True)
        expected = imports(base / "python/graph.db", root)
        actual = imports(base / "rust/graph.db", root)
        assert expected and expected == actual, (
            [row for row in expected if row not in actual], [row for row in actual if row not in expected],
        )
        cases = [("get_knowledge_gaps_tool", {})]
        cases.extend(("query_graph_tool", {"pattern": "path_to", "target": src, "to": dst})
                     for src, dst in (("one.py", "two.py"), ("only.ts", "types.ts"),
                                      ("keep/inline.ts", "types.ts"), ("lazy.ts", "types.ts")))
        # Query the same database so provenance and unrelated graph analysis agree.
        with closing(sqlite3.connect(base / "python/graph.db")) as db, db:
            db.execute("UPDATE metadata SET value='2099-01-01T00:00:00+00:00' WHERE key='last_updated'")
        expected_reports = probe(reference, root, python_env, cases)
        actual_reports = probe(native, root, dict(rust_env, CRG_DATA_DIR=python_env["CRG_DATA_DIR"]), cases)
        for (name, args, want), (_, _, got) in zip(expected_reports, actual_reports, strict=True):
            body = want["response"]["result"]["structuredContent"]
            assert body["status"] == "ok", body
            if name == "get_knowledge_gaps_tool":
                assert {cycle["load_time"] for cycle in body["gaps"]["import_cycles"]} == {False, True}
            assert want == got, (name, args, want, got)
        # A config edit alone does not reparse consumers until the next build.
        (root / "keep/tsconfig.json").write_text('{"compilerOptions":{"verbatimModuleSyntax":false}}')
        for operation in ("update", "build"):
            reports = []
            for cmd, options in ((reference, python_env), (native, rust_env)):
                result = subprocess.run(cmd + [operation, "--repo", str(root)], env=options, cwd=root,
                                        check=True, timeout=60, capture_output=True, text=True)
                reports.append(result.stdout)
            if operation == "update":
                assert reports[0] == reports[1] and "1 files updated" in reports[0], reports
            current = imports(base / "python/graph.db", root)
            assert current == imports(base / "rust/graph.db", root), operation
            assert (current == expected) == (operation == "update"), operation
        print(f"{len(actual)} import edges, {len(cases)} cycle and route responses and config updates matched")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--upstream", type=Path, required=True)
    options = parser.parse_args()
    check(options.upstream.resolve(), options.binary.resolve())
