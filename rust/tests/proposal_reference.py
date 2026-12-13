"""Use reviewed upstream changes in a disposable copy of the verified release."""

from hashlib import sha256
from pathlib import Path
import shutil
import subprocess


PARSERS = {
    1238: "604f3eddd962acf9d4b950aecfbcb39cf32a9fd3dce39e3edc9b4289f4551619",
    1247: "c8018cb51423dbb52cb34018e4e7b4fb67c7486a2bd91b4ecc9bf4aea9f0f39e",
    1256: "9f5ce09bcb43cbb81ef65d8b986afd37dcf8490bb6b43f8e1182ddf5a0bc377b",
}


SIGNED_REPORTS = {
    "code_review_graph/context_history.py": "83f7fdcb9be07155946bbac525bfacdac108f55e050214302b7bdbf3b4229b02",
    "code_review_graph/context_savings.py": "8443a4e811b058acccc34bd67b0075cd7c33e8232f91fc6dfb1ab58af89b6a68",
    "scripts/render_pr_comment.py": "d39b3682f164650f3028a9c1ad1a5757480e643e792ed31805e2270ed80c0c0e",
}


def proposal_reference(source, directory, number):
    root = directory / f"reference-{number}"
    package = root / "code_review_graph"
    shutil.copytree(source / package.name, package, ignore=shutil.ignore_patterns("__pycache__"))
    if number == 1249:
        (root / "scripts").mkdir()
        shutil.copyfile(source / "scripts/render_pr_comment.py", root / "scripts/render_pr_comment.py")
        expected = SIGNED_REPORTS
    else:
        expected = {"code_review_graph/parser.py": PARSERS[number]}
    patch = Path(__file__).resolve().with_name("proposals") / f"{number}.patch"
    includes = [f"--include={path}" for path in expected]
    subprocess.run(["git", "apply", "--unidiff-zero", *includes, str(patch)], cwd=root, check=True)
    for path, digest in expected.items():
        if sha256((root / path).read_bytes()).hexdigest() != digest:
            raise ValueError(f"{path} differs from the pinned upstream proposal #{number}")
    print(f"Fixture reference uses verified upstream proposal #{number}", flush=True)
    return root
