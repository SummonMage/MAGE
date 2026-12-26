#!/usr/bin/env bash
# Package a trusted, native default + assist binary without building or publishing.
set -euo pipefail

if [[ $# != 2 || $1 != --assist ]]; then
    echo "Usage: bash packaging/assist-linux.sh --assist PATH_TO_MAGE" >&2
    exit 2
fi
case "$(uname -sm)" in
    "Linux x86_64"|"Linux aarch64") ;;
    *) echo "Only native Linux x86_64 and aarch64 are supported." >&2; exit 1 ;;
esac

bin=$(realpath "$2")
cd "$(dirname "$0")/.."
name="mage-assist-$(uname -m)-linux"
mkdir -p dist
archive="dist/$name.tar.gz"
if [[ -e $archive || -L $archive ]]; then
    echo "Refusing to overwrite $archive." >&2
    exit 1
fi
tmp=$(mktemp -d dist/.assist.XXXXXXXX)
trap 'rm -r -- "$tmp"' EXIT
root="$tmp/$name"
install -Dm755 "$bin" "$root/mage"
python3 -B - "$root" "$(uname -m)" <<'PY'
import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, "packaging")
from assist_inventory import write_inventory

root, arch = Path(sys.argv[1]), sys.argv[2]
output = subprocess.check_output([root / "mage", "assist", "--json", "--diagnostics"])
events = [json.loads(line) for line in output.splitlines()]
if [event.get("type") for event in events] != ["diagnostics", "done"]:
    sys.exit("Expected a MAGE binary with Assist diagnostics.")
report = events[0]["report"]
if report.get("os") != "linux" or report.get("arch") != arch:
    sys.exit(f"Expected a native Linux {arch} binary.")

features = ["assist"]
for option in ("audio", "ocr", "webm"):
    # Older binaries predate optional WebM recording.
    if option == "webm" and "webm_build" not in report:
        continue
    enabled = report.get(option + "_build")
    if not isinstance(enabled, bool):
        sys.exit(f"Missing or invalid {option} build flag.")
    if enabled:
        features.append("assist-" + option)

target = arch + "-unknown-linux-gnu"
print(f"Packaging {target} with defaults and {', '.join(features)}.", flush=True)
args = ["--frozen", "--target", target, "--features", " ".join(features)]
write_inventory(root, report.get("version"), args)
PY
cp -r LICENSE README.md docs "$root/"
install -Dm644 packaging/mage.desktop "$root/share/applications/mage.desktop"
install -Dm644 assets/logo.png "$root/share/pixmaps/mage.png"
install -Dm644 completions/mage.bash "$root/share/bash-completion/completions/mage"
tar -C "$tmp" -cf - "$name" | gzip -1 >"$tmp/$name.tar.gz"
tar -C "$tmp" --compare -zf "$tmp/$name.tar.gz"
ln -T "$tmp/$name.tar.gz" "$archive"
sha256sum "$archive"
