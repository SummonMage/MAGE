"""Write notices and the resolved Cargo inventory for one Assist build."""

import json
import re
import subprocess
from urllib.parse import quote


def write_inventory(root, version, args):
    tree = subprocess.check_output(
        ["cargo", "tree", *args, "--edges", "normal,build", "--prefix", "none"],
        encoding="utf-8",
    )
    packages = set()
    for line in tree.splitlines():
        # Cargo separates workspace roots with a blank line.
        if not line.strip():
            continue
        name, resolved, *_ = line.split()
        packages.add((name, resolved.removeprefix("v")))
    if ("mage", version) not in packages:
        raise SystemExit("Binary version does not match this checkout.")

    notices = root / "THIRD-PARTY-NOTICES"
    subprocess.run(["cargo", "about", "generate", *args, "--fail", "about.hbs", "-o", notices],
                   check=True)
    text = notices.read_text(encoding="utf-8")
    if "Copyright (c) 2026 Saad Kamal and Opensky contributors" not in text:
        raise SystemExit("Missing OpenSky credit.")
    # about.hbs lists one crate and version per line in each Used by block.
    listed = set()
    for block in text.split("\nUsed by:\n")[1:]:
        listed.update(re.findall(r"^- (\S+) (\S+)", block.split("\n\n", 1)[0], re.M))
    # Match about.toml's private.ignore for unpublished workspace crates only.
    workspace = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--frozen", "--no-deps", "--format-version", "1"]
    ))
    private = {(p["name"], p["version"]) for p in workspace["packages"] if p["publish"] == []}
    external = packages - private
    if listed != external:
        raise SystemExit(f"Notice mismatch. Missing: {sorted(external - listed)}. "
                         f"Unexpected: {sorted(listed - external)}.")

    # This is a flat inventory, not a claim about which crates survived linking.
    inventory = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "components": [
            {"type": "application" if name == "mage" else "library",
             "name": name, "version": resolved,
             "purl": f"pkg:cargo/{name}@{quote(resolved, safe='')}"}
            for name, resolved in sorted(packages)
        ],
    }
    (root / "sbom.cdx.json").write_text(json.dumps(inventory, indent=2) + "\n", encoding="utf-8")
