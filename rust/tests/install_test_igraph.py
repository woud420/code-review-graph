"""Build the exact reference wheel's C library into a private test prefix."""

import argparse
import hashlib
from pathlib import Path
import subprocess
import tarfile
import tempfile
import tomllib
import urllib.request


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True)
    parser.add_argument("--prefix", type=Path, required=True)
    args = parser.parse_args()
    with (args.upstream / "uv.lock").open("rb") as f:
        package = next(p for p in tomllib.load(f)["package"] if p["name"] == "igraph")
    assert package["version"] == "1.0.0"
    artifact = package["sdist"]
    with tempfile.TemporaryDirectory(prefix="crg-build-igraph-") as t:
        base = Path(t)
        archive = base / "igraph.tar.gz"
        urllib.request.urlretrieve(artifact["url"], archive)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != artifact["hash"].removeprefix(
            "sha256:"
        ):
            raise ValueError("igraph source archive differs from pinned lock")
        with tarfile.open(archive) as tar:
            tar.extractall(base, filter="data")
        src = base / "igraph-1.0.0/vendor/source/igraph"
        build = base / "build"
        subprocess.run(
            [
                "cmake",
                "-S",
                src,
                "-B",
                build,
                "-DCMAKE_BUILD_TYPE=Release",
                f"-DCMAKE_INSTALL_PREFIX={args.prefix.resolve()}",
                "-DCMAKE_INSTALL_LIBDIR=lib",
                "-DBUILD_SHARED_LIBS=ON",
                "-DBUILD_TESTING=OFF",
                "-DIGRAPH_ENABLE_LTO=OFF",
                "-DIGRAPH_GLPK_SUPPORT=OFF",
                "-DIGRAPH_GRAPHML_SUPPORT=OFF",
                *(
                    f"-DIGRAPH_USE_INTERNAL_{dep}=ON"
                    for dep in ("BLAS", "LAPACK", "ARPACK", "GMP", "PLFIT")
                ),
            ],
            check=True,
        )
        subprocess.run(["cmake", "--build", build, "--parallel", "4"], check=True)
        subprocess.run(["cmake", "--install", build], check=True)


if __name__ == "__main__":
    main()
