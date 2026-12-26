#!/usr/bin/env bash
# Run inside nix-shell with the Moonshine Base files already installed.
# To compete with one busy worker on two CPUs, run (using two allowed CPUs):
#   MAGE_WAKE_CPUS=0,1 bash tests/assist-wake.sh target/release/mage
# To put the display and audio server under the same sustained load:
#   MAGE_WAKE_ROUNDS=20 taskset -c 0,1 bash tests/assist-wake.sh target/debug/mage
set -euo pipefail
if [[ ${1:-} != --private ]]; then
    rounds=${MAGE_WAKE_ROUNDS:-5}
    [[ $rounds =~ ^[1-9][0-9]?$ && $rounds -ge 5 ]] || {
        echo 'MAGE_WAKE_ROUNDS must be between 5 and 99.' >&2
        exit 2
    }
    bin=$(realpath "${1:-target/release/mage}")
    test -x "$bin"
    voice=$(realpath "${MAGE_VOICE_DIR:-$HOME/.local/share/mage/voice}")
    for file in moonshine_base_{encoder,decoder}.onnx moonshine_tokenizer.json; do
        [[ -s $voice/$file ]] || { echo "Missing $voice/$file" >&2; exit 1; }
    done
    root=$(mktemp -d /tmp/mage-wake.XXXXXX)
    echo "Isolated wake artifacts: $root"
    exec unshare -Urnm env -i HOME="$root" MAGE_VOICE_DIR="$voice" PATH="$PATH" \
        LD_LIBRARY_PATH="${LD_LIBRARY_PATH:-}" XDG_DATA_DIRS="${XDG_DATA_DIRS:-}" \
        FONTCONFIG_FILE="${FONTCONFIG_FILE:-/etc/fonts/fonts.conf}" \
        XDG_RUNTIME_DIR="$root/runtime" XDG_CONFIG_HOME="$root/config" XDG_DATA_HOME="$root/data" \
        dbus-run-session -- bash "$0" --private "$bin" "${MAGE_WAKE_CPUS:-}" "$rounds" 2>"$root/session.log"
fi
rounds=$4
[[ -z ${DISPLAY:-} && -z ${WAYLAND_DISPLAY:-} && $HOME == /tmp/mage-wake.* ]]
cd "$HOME"
umask 077
mount -t tmpfs -o mode=1777 tmpfs /tmp/.X11-unix
ip link set lo up
mkdir config data runtime project
export MAGE_CONFIG_DIR="$HOME/config" MAGE_DATA_DIR="$HOME/data" XDG_SESSION_TYPE=x11
export MAGE_BASE_URL=http://127.0.0.1:9/v1 OMP_THREAD_LIMIT=1
icd=/run/opengl-driver/share/vulkan/icd.d/lvp_icd.x86_64.json
if [[ -r $icd ]]; then export VK_ICD_FILENAMES="$icd"; fi
for tool in Xvfb xdotool xwd magick tesseract espeak-ng; do
    if ! command -v "$tool" >/dev/null; then
        paths=(/nix/store/*/bin/"$tool")
        export PATH="${paths[0]%/*}:$PATH"
    fi
    command -v "$tool" >/dev/null
done
eng=(/nix/store/*-tesseract-*/share/tessdata/eng.traineddata)
export TESSDATA_PREFIX="${eng[0]%/*}"
pulse=(/nix/store/*-alsa-plugins-*/lib/alsa-lib/libasound_module_pcm_pulse.so)
test -r "${pulse[0]}"
export ALSA_PLUGIN_DIR=${pulse[0]%/*} ALSA_CONFIG_PATH="$HOME/alsa.conf"
printf 'pcm.!default { type pulse }\nctl.!default { type pulse }\n' >alsa.conf
export PULSE_SERVER="unix:$HOME/socket" PULSE_SINK=private PULSE_SOURCE=private.monitor PULSE_LATENCY_MSEC=150
cleanup() {
    local pid
    while read -r pid; do kill "$pid" 2>/dev/null || :; done < <(jobs -pr)
    wait || :
}
trap cleanup EXIT
trap 'echo "Failed at line $LINENO: $BASH_COMMAND. See $HOME/session.log."' ERR
pulseaudio -n --daemonize=no --exit-idle-time=-1 -L "module-native-protocol-unix socket=$HOME/socket auth-anonymous=1" \
    -L 'module-null-sink sink_name=private rate=48000' >pulse.log 2>&1 &
for _ in {1..100}; do [[ -S socket ]] && break; sleep .05; done
test -S socket
pacat --latency-msec=30 --playback </dev/zero >warm.log 2>&1 &
Xvfb -displayfd 3 -screen 0 1344x880x24 -nolisten tcp -noreset 3>display >xvfb.log 2>&1 &
for _ in {1..100}; do [[ -s display ]] && break; sleep .05; done
read -r n <display
export DISPLAY=":$n"
cat >config/config.toml <<'EOF'
auto_title = false
update_check = false
desktop_integration = false
[desktop]
enabled = true
backend = "assist"
wake_word = false
EOF
for phrase in 'Please show the desktop' 'Hey Mage, help' 'Hey Mage' Help; do
    espeak-ng -v en-us -s 145 -w "$phrase.wav" "$phrase"
done
# Restrict only MAGE and the worker so the synthetic microphone can still feed
# real-time audio when both application CPUs are busy.
pin=()
if [[ -n $3 ]]; then pin=(taskset -c "$3"); fi
"${pin[@]}" "$2" --dir "$HOME/project" -m custom/mock >mage.log 2>&1 &
mage=$!
bar() { xdotool search --onlyvisible --name 'MAGE Desktop Assist'; }
mic() { pactl list short source-outputs | cut -f1; }
armed() {
    local id
    for _ in {1..150}; do
        id=$(mic)
        if [[ $id =~ ^[0-9]+$ && $id != "${1:-}" ]]; then
            sleep .35
            if [[ $(mic) == "$id" ]]; then echo "$id"; return; fi
        fi
        sleep .1
    done
    echo 'Expected one new capture stream.' >&2
    return 1
}
expect() {
    for _ in {1..15}; do
        xwd -root -silent | magick xwd:- -crop "$2" +repage -resize 200% "$1.png"
        tesseract "$1.png" stdout --psm 6 >"$1.txt" 2>/dev/null
        if rg -iq "$3" "$1.txt"; then return; fi
        sleep .15
    done
    echo "Expected $3 in $1."
    cat "$1.txt"
    return 1
}
for _ in {1..240}; do
    if main=$(xdotool search --onlyvisible --name 'MAGE|project'); then break; fi
    kill -0 "$mage"
    sleep .25
done
xdotool windowfocus "$main" windowmove "$main" 0 0 windowsize "$main" 1344 880
composer=760x42+276+638
panel=800x124+150+199
expect ready "$composer" 'talk'
[[ -z $(mic) ]]
echo 'PASS no microphone without opt-in'
xdotool key ctrl+comma
expect settings 190x470+120+100 'Assist'
xdotool mousemove 166 350 click 1
expect assist 700x140+320+120 'Listen for'
xdotool mousemove 1176 229 click 1
for _ in {1..50}; do rg -q '^wake_word = true' config/config.toml && break; sleep .1; done
rg '^wake_word = true' config/config.toml
xdotool key Escape
id=$(armed)
# Bound the work to one competing process and fail if it exits before the last round.
"${pin[@]}" timeout "$((24 * rounds))" yes >/dev/null &
load=$!
for ((round=1; round<=rounds; round++)); do
    xdotool windowfocus "$main"
    paplay 'Please show the desktop.wav'
    id=$(armed "$id")
    if bar; then echo 'Unrelated speech opened Assist.' >&2; exit 1; fi
    echo "PASS $round: ignored unrelated speech and rearmed"
    if (( round % 5 )); then
        paplay 'Hey Mage, help.wav'
    else
        paplay 'Hey Mage.wav'
        expect "greeting-$round" "$composer" 'listening'
        armed "$id" >/dev/null
        paplay Help.wav
    fi
    for _ in {1..100}; do
        if aid=$(bar); then break; fi
        sleep .1
    done
    if [[ -z $aid ]]; then
        echo "FAIL $round: no Assist bar after wake"
        xwd -root -silent | magick xwd:- "miss-$round.png"
        exit 1
    fi
    xdotool windowfocus "$aid" windowmove "$aid" 160 200
    expect "draft-$round" "$panel" '^help[.!]? +Run$'
    streams=$(mic)
    [[ -z $streams ]]
    xdotool key Return
    expect "result-$round" "$panel" 'display N|press enter'
    xdotool key Escape
    id=$(armed)
    echo "PASS $round: Help draft, microphone released, Return ran help and Escape rearmed"
done
kill "$load"
wait "$load" || :
sed -i 's/wake_word = true/wake_word = false/' config/config.toml
for _ in {1..50}; do [[ -z $(mic) ]] && break; sleep .1; done
sleep .5
kill -0 "$mage"
streams=$(mic)
[[ -z $streams ]]
echo 'PASS turning wake off released the microphone'
