#!/usr/bin/env bash
# Run inside the dev shell with the desktop binary and mock_provider example built.
set -euo pipefail
if [[ ${1:-} != --isolated ]]; then
    exec env -i PATH="$PATH" LD_LIBRARY_PATH="${LD_LIBRARY_PATH:-}" \
        XDG_DATA_DIRS="${XDG_DATA_DIRS:-}" FONTCONFIG_FILE="${FONTCONFIG_FILE:-/etc/fonts/fonts.conf}" \
        VK_ICD_FILENAMES="${VK_ICD_FILENAMES:-}" bash "$0" --isolated
fi
umask 077
d=$(mktemp -d /tmp/mage-continuous-window.XXXXXX)
echo "Window test artifacts: $d"
mkdir -p "$d"/{project,home,config,data}
printf 'auto_title = false\nlearning = false\ngoal_max_turns = 3\n' >"$d/config/config.toml"
if ! command -v xdotool >/dev/null; then
    for path in /nix/store/*-xdotool-*/bin/xdotool; do
        if [[ -x $path ]]; then
            export PATH="${path%/*}:$PATH"
            break
        fi
    done
fi
command -v xdotool >/dev/null
Xvfb -displayfd 3 -screen 0 1280x800x24 -nolisten tcp 3>"$d/display" >"$d/xlog" 2>&1 & xp=$!
trap 'kill ${mp:-} ${ap:-} "$xp" 2>/dev/null || :; wait 2>/dev/null || :' EXIT
for i in {1..50}; do test -s "$d/display" && break; sleep .1; done
export DISPLAY=:$(cat "$d/display")
if [[ -z $VK_ICD_FILENAMES && -r /run/opengl-driver/share/vulkan/icd.d/lvp_icd.x86_64.json ]]; then
    export VK_ICD_FILENAMES=/run/opengl-driver/share/vulkan/icd.d/lvp_icd.x86_64.json
fi
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
MOCK_ADDR=127.0.0.1:$port MOCK_DELAY_MS=1500 target/debug/examples/mock_provider >"$d/mock" 2>&1 & mp=$!
export MAGE_BASE_URL=http://127.0.0.1:$port/v1 MAGE_CONFIG_DIR="$d/config" MAGE_DATA_DIR="$d/data"
export HOME="$d/home" XDG_CONFIG_HOME="$d/home/.config" XDG_DATA_HOME="$d/home/.local/share" RUST_LOG=error

submit() { xdotool type --clearmodifiers --delay 0 "$1"; xdotool key Return; }
requests() { awk '/^POST .*\/chat\/completions/ {n++} END {print n+0}' "$d/mock"; }
count_entry() {
    python3 - "$d/data/mage.db" "$1" <<'PY'
import json, sqlite3, sys
with sqlite3.connect('file:' + sys.argv[1] + '?mode=ro', uri=True) as db:
    entries = [json.loads(row[0]) for row in db.execute('select data from entries')]
print(sum(sys.argv[2] in entry.get('text', '') and entry.get('type') != 'user' for entry in entries))
PY
}
await_value() {
    local expected=$1
    shift
    for i in {1..100}; do
        [[ $("$@") == "$expected" ]] && return 0
        sleep .1
    done
    echo "Expected $expected, got $("$@"): $*" >&2
    cat "$d/mock" "$d/app" >&2
    return 1
}
unchanged() {
    sleep 2
    local actual
    actual=$(requests)
    if [[ $actual != "$1" ]]; then
        printf 'Expected requests to stay at %s; got %s\n' "$1" "$actual" >&2
        return 1
    fi
}

target/debug/mage -C "$d/project" --model custom/mock >"$d/app" 2>&1 & ap=$!
wid=''
for i in {1..100}; do
    wid=$(xdotool search --onlyvisible --name mage | head -1) && test -n "$wid" && break
    sleep .2
done
test -n "$wid" || { cat "$d/app"; exit 1; }
xdotool windowfocus "$wid" windowmove "$wid" 0 0 windowsize "$wid" 1280 800
sleep .7
submit '/goal continuous say: Checked an optimization candidate.'
await_value 3 count_entry 'Checked an optimization candidate.'
await_value 1 count_entry 'Continuous goal stopped at its budget of 3 passes.'
unchanged 3
echo 'PASS: Final answers continued; exactly three requests for three passes, with no judge.'

submit '/goal continuous say: Checkpoint.\nGOAL_BLOCKED: Need the benchmark fixture'
await_value 1 count_entry 'Continuous goal paused: Need the benchmark fixture'
unchanged 4
submit '/goal resume'
await_value 2 count_entry 'Continuous goal paused: Need the benchmark fixture'
unchanged 5
echo 'PASS: A blocker pauses the goal; explicit resume runs one more pass.'

submit '/goal continuous say: This should not finish.'
await_value 6 requests
submit '/goal stop'
unchanged 6
[[ $(count_entry 'This should not finish.') == 0 ]]
echo 'PASS: Stop cancels the running pass and does not start another.'

submit '/goal continuous say: Pause after this checkpoint.'
await_value 7 requests
submit '/goal pause'
await_value 1 count_entry 'Pause after this checkpoint.'
unchanged 7
echo 'PASS: Pause lets the active pass finish but does not schedule another.'

submit '/goal continuous say: Continue when the tab is selected.'
await_value 8 requests
xdotool key ctrl+shift+x t
await_value 1 count_entry 'Continue when the tab is selected.'
unchanged 8
xdotool key ctrl+shift+x 1
await_value 3 count_entry 'Continue when the tab is selected.'
await_value 2 count_entry 'Continuous goal stopped at its budget of 3 passes.'
unchanged 10
echo 'PASS: The next pass waits for the tab to be selected again.'
