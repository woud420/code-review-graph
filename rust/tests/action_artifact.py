"""Exercise the trusted comment step from each checkout against the same local artifact."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

import yaml


def validator(source):
    workflow = yaml.safe_load((source / ".github/workflows/pr-review-comment.yml").read_text())
    return next(step for step in workflow["jobs"]["comment"]["steps"]
                if step.get("name") == "Validate and wrap untrusted report")


def compare_validators(source, upstream, rendered):
    reference, native = validator(upstream), validator(source)
    assert reference["env"] == native["env"]
    marker = native["env"]["TRUSTED_MARKER"].encode()
    report_cap = int(native["env"]["MAX_REPORT_BYTES"])
    body_cap = int(native["env"]["MAX_BODY_BYTES"])
    heading = b"## code-review-graph review\n"
    footer = b"\n*Powered by [code-review-graph]*\n"
    valid = heading + "Résumé @reviewer".encode() + footer
    windows = marker + b"\r\n\r\n" + valid.replace(b"\n", b"\r\n") + marker
    report_boundary = heading + b"x" * (report_cap - len(heading + footer)) + footer
    body_boundary = heading + b"@" * 2000 + footer
    body_boundary += b"x" * (body_cap - len(marker) - 2 - len(body_boundary.replace(b"@", b"&#64;")))

    cases = [  # An empty error denotes an accepted artifact.
        ("native renderer", rendered, b"7\n", ""),
        ("mentions and markers", windows, b"9999999999", ""),
        ("exact report cap", report_boundary, b"7", ""),
        ("exact body cap", body_boundary, b"7", ""),
        ("empty", b"", b"7", "Report artifact is empty or too large"),
        ("report overflow", report_boundary + b"x", b"7", "Report artifact is empty or too large"),
        ("body overflow", body_boundary + b"x", b"7", "Wrapped comment exceeds the GitHub body limit"),
        ("invalid UTF-8", valid + b"\xff", b"7", "Report must be valid UTF-8"),
        ("control", valid + b"\x1f", b"7", "Report contains disallowed control characters"),
        ("DEL", valid + b"\x7f", b"7", "Report contains disallowed control characters"),
        ("BOM before heading", b"\xef\xbb\xbf" + valid, b"7", "Report has an unexpected heading"),
        ("missing heading", footer, b"7", "Report has an unexpected heading"),
        ("missing footer", heading, b"7", "Report is missing its expected footer"),
        ("number overflow", valid, b"1"*13, "PR number artifact is too large"),
        ("number encoding", valid, b"\xb1", "PR number must be ASCII"),
    ]
    for number in (b"", b"0", b"07", b"+7", b"7\n\n", b"7\r\n", b"12345678901"):
        cases.append((f"number {number!r}", valid, number, "PR number must contain only a positive integer"))
    paths = {
        "missing root": "Artifact extraction root is not a safe directory",
        "linked root": "Artifact extraction root is not a safe directory",
        "missing entry": "Artifact must contain exactly the expected files",
        "extra entry": "Artifact must contain exactly the expected files",
        "linked entry": "Artifact entries must be regular files",
        "nested entry": "Artifact entries must be regular files",
        "FIFO entry": "Artifact entries must be regular files",
    }
    cases.extend((case, valid, b"7", message) for case, message in paths.items())

    with tempfile.TemporaryDirectory(prefix="crg-comment-validator-") as tmp:
        base = Path(tmp)
        # Each workflow gets only its declared interpreter. No GitHub credentials or network calls.
        tools = [base / "reference-tools", base / "native-tools"]
        for folder, name, binary in zip(tools, ("python", "node"), (sys.executable, shutil.which("node"))):
            folder.mkdir()
            (folder / name).symlink_to(Path(binary).resolve())
        bash = shutil.which("bash")
        for index, (name, report, number, error) in enumerate(cases):
            folder = base / str(index)
            download = folder / "download"
            download.mkdir(parents=True)
            artifact = download / "crg-comment.md"
            artifact.write_bytes(report)
            (download / "pr-number.txt").write_bytes(number)
            if name == "missing root":
                download = folder / "missing"
            elif name == "linked root":
                (folder / "link").symlink_to(download, target_is_directory=True)
                download = folder / "link"
            elif name == "extra entry":
                (download / "third").touch()
            elif name in ("missing entry", "linked entry", "nested entry", "FIFO entry"):
                artifact.unlink()
                if name == "linked entry":
                    artifact.symlink_to(download / "pr-number.txt")
                elif name == "nested entry":
                    artifact.mkdir()
                elif name == "FIFO entry":
                    os.mkfifo(artifact)
            outputs = []
            for step, path in zip((reference, native), tools):
                body, pr_number = folder / f"body-{path.name}", folder / f"number-{path.name}"
                env = dict(step["env"], PATH=str(path), DOWNLOAD_DIR=str(download),
                           COMMENT_BODY=str(body), VALIDATED_PR_NUMBER=str(pr_number))
                proc = subprocess.run([bash, "-c", step["run"]], cwd=folder, env=env,
                                      capture_output=True, timeout=10)
                outputs.append((proc.returncode, proc.stdout, proc.stderr,
                                body.read_bytes() if body.exists() else None,
                                pr_number.read_bytes() if pr_number.exists() else None))
            assert outputs[0] == outputs[1], name
            code, stdout, stderr, body, pr_number = outputs[1]
            if error:
                assert (code, stdout, stderr, body, pr_number) == (1, b"", error.encode()+b"\n", None, None), name
            else:
                assert code == 0 and not (stdout or stderr) and pr_number == number.rstrip(b"\n"), name
                assert body.startswith(marker + b"\n\n" + heading) and body.count(marker) == 1, name
                assert b"@" not in body and len(body) <= body_cap, name
                if name == "exact body cap":
                    assert len(body) == body_cap
    print(f"{len(cases)} trusted comment validator cases matched the pinned workflow byte for byte.")
