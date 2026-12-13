"""Use a reviewed upstream parser in a disposable copy of the verified release."""

from hashlib import sha256
from pathlib import Path
import shutil
import subprocess


PARSERS = {
    1247: "c8018cb51423dbb52cb34018e4e7b4fb67c7486a2bd91b4ecc9bf4aea9f0f39e",
    1256: "9f5ce09bcb43cbb81ef65d8b986afd37dcf8490bb6b43f8e1182ddf5a0bc377b",
}


def proposal_reference(source, directory, number):
    root = directory / f"reference-{number}"
    package = root / "code_review_graph"
    shutil.copytree(source / package.name, package, ignore=shutil.ignore_patterns("__pycache__"))
    patch = Path(__file__).resolve().with_name("proposals") / f"{number}.patch"
    subprocess.run(["git", "apply", "--unidiff-zero", "--include=code_review_graph/parser.py",
                    str(patch)], cwd=root, check=True)
    if sha256((package / "parser.py").read_bytes()).hexdigest() != PARSERS[number]:
        raise ValueError(f"parser differs from the pinned upstream proposal #{number}")
    print(f"Fixture reference uses the verified upstream parser from #{number}", flush=True)
    return root
