"""Build and stage the same locked Assist feature set for both native installers."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

from assist_inventory import write_inventory


def stage(work, target):
    # The release workflow forces color, but the inventory parses Cargo's output.
    os.environ["CARGO_TERM_COLOR"] = "never"
    if Path("dist/assist-native").exists():
        raise SystemExit("Move dist/assist-native aside before packaging again.")
    host = subprocess.check_output(["rustc", "-vV"], encoding="utf-8").splitlines()
    if f"host: {target}" not in host:
        raise SystemExit(f"Use a native {target} Rust toolchain.")
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]
    ))
    version = next(p["version"] for p in metadata["packages"] if p["name"] == "mage")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise SystemExit("Native installers require a numeric major.minor.patch version.")
    if os.environ.get("GITHUB_REF_NAME", f"v{version}") != f"v{version}":
        raise SystemExit(f"Expected the release tag v{version}.")

    args = ["--target", target, "--features", "assist-audio"]
    build = ["cargo", "rustc", "--locked", "--release", "-p", "mage", "--bin", "mage", *args]
    payload = work / "payload"
    if target.endswith("-apple-darwin"):
        contents = payload / "MAGE Assist.app" / "Contents"
        binary = contents / "MacOS" / "mage"
        resources = contents / "Resources"
        # ONNX Runtime's Core ML backend needs Clang's platform version checks.
        clang = subprocess.check_output(["xcrun", "clang", "-print-resource-dir"], text=True)
        runtime = Path(clang.strip()) / "lib/darwin/libclang_rt.osx.a"
        build.extend(["--", "-C", f"link-arg={runtime}"])
    else:
        binary = payload / "mage.exe"
        resources = payload
    subprocess.run(build, check=True)
    binary.parent.mkdir(parents=True)
    resources.mkdir(parents=True, exist_ok=True)
    shutil.copy2(Path(metadata["target_directory"]) / target / "release" / binary.name, binary)
    shutil.copy2("LICENSE", resources)
    shutil.copy2("README.md", resources)
    shutil.copytree("docs", resources / "docs")
    write_inventory(resources, version, ["--frozen", *args])
    (work / "version").write_text(version, encoding="ascii")


if __name__ == "__main__":
    stage(Path(sys.argv[1]), sys.argv[2])
