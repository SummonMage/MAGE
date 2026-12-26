#!/usr/bin/env bash
# Check local audio on a disposable PulseAudio monitor, not a microphone.
set -euo pipefail
usage() {
    echo "Usage: $0 MAGE_WITH_ASSIST_AUDIO_AND_OCR MODEL.rten SPEECH_WITH_PROJECT.wav" >&2
    echo "       $0 --retake MAGE_CORE_TEST_BINARY" >&2
    echo "       $0 --narrate MAGE_CORE_TEST_BINARY LATENCY_MS" >&2
    exit 2
}
if [[ ${1:-} == --narrate ]]; then
    [[ $# == 3 && -f $2 && -x $2 && $3 =~ ^[1-9][0-9]*$ ]] || usage
    exec unshare -Urnm env -i PATH="$PATH" LD_LIBRARY_PATH="${LD_LIBRARY_PATH:-}" \
        MAGE_VOICE_DIR="${MAGE_VOICE_DIR:-$HOME/.local/share/mage/voice}" \
        MAGE_TEST_VIRTUAL_AUDIO=1 PULSE_LATENCY_MSEC="$3" bash "$0" --isolated "$(realpath "$2")"
fi
if [[ ${1:-} == --retake ]]; then
    [[ $# == 2 && -f $2 && -x $2 ]] || usage
    exec unshare -Urnm env -i PATH="$PATH" LD_LIBRARY_PATH="${LD_LIBRARY_PATH:-}" \
        MAGE_TEST_RETAKE=1 bash "$0" --isolated "$(realpath "$2")"
fi
if [[ ${1:-} != --isolated ]]; then
    [[ $# == 3 && -f $1 && -x $1 && -f $2 && -r $2 && -f $3 && -r $3 ]] || usage
    exec unshare -Urnm env -i PATH="$PATH" LD_LIBRARY_PATH="${LD_LIBRARY_PATH:-}" \
        bash "$0" --isolated "$(realpath "$1")" "$(realpath "$2")" "$(realpath "$3")"
fi
[[ -z ${PULSE_SERVER:-} && -z ${HOME:-} ]]
umask 077
root=$(mktemp -d)
cd "$root"
export HOME="$root" MAGE_CONFIG_DIR="$root/config" MAGE_DATA_DIR="$root/data" XDG_RUNTIME_DIR="$root/run"
mkdir config data run
printf '[desktop]\nenabled=true\nbackend="assist"\n' >config/config.toml
pulse=(/nix/store/*-alsa-plugins-*/lib/alsa-lib/libasound_module_pcm_pulse.so)
export ALSA_PLUGIN_DIR=${pulse[0]%/*} ALSA_CONFIG_PATH="$root/alsa.conf"
printf 'pcm.!default { type pulse }\nctl.!default { type pulse }\n' >alsa.conf
export PULSE_SERVER="unix:$root/socket" PULSE_SINK=private PULSE_SOURCE=private.monitor
export PULSE_LATENCY_MSEC=${PULSE_LATENCY_MSEC:-150}
pulseaudio -n --daemonize=no --exit-idle-time=-1 -L "module-native-protocol-unix socket=$root/socket auth-anonymous=1" \
    -L 'module-null-sink sink_name=private rate=48000' >pulse.log 2>&1 &
server=$!
trap 'kill "$server" 2>/dev/null || :; wait "$server" || :' EXIT
for _ in {1..100}; do [[ -S socket ]] && break; kill -0 "$server"; sleep .05; done
test -S socket
pacat --latency-msec=30 --playback </dev/zero >warm.log 2>&1 &
warm=$!
trap 'kill "$warm" "$server" 2>/dev/null || :; wait || :' EXIT
sleep 2
kill -0 "$warm"
if [[ ${MAGE_TEST_VIRTUAL_AUDIO:-} == 1 ]]; then
    "$2" --ignored --nocapture --exact assist::narrate::tests::offline_narration_reaches_virtual_microphone \
        | rg '^test result: ok\. 1 passed; 0 failed;'
    exit 0
fi
if [[ ${MAGE_TEST_RETAKE:-} == 1 ]]; then
    "$2" private_microphone_retake --ignored --nocapture | rg '1 passed; 0 failed'
    ip link set lo up
    export MAGE_ASSIST_LIVE_PORT=18761
    "$2" actual_declined_voice_reviews --ignored --nocapture | rg '1 passed; 0 failed'
    timeout 25 "$2" private_live_retake --ignored --nocapture | rg '1 passed; 0 failed'
    exit 0
fi
export MAGE_ASSIST_WAV2VEC_MODEL=$3
export MAGE_ASSIST_WAV2VEC_SHA256=d1f15ab24750022d0793a2c6ee97f680386fe94e50056943d4d8a878f2dd851b
printf '%s  %s\n' "$MAGE_ASSIST_WAV2VEC_SHA256" "$3" | sha256sum --check
export MAGE_ASSIST_WAV2VEC_BYTES
MAGE_ASSIST_WAV2VEC_BYTES=$(stat -c %s "$3")
python3 - "$2" "$4" <<'PY'
import os,pty,re,select,subprocess,sys,time
binary,wav=sys.argv[1:]
pid,fd=pty.fork()
if pid==0:
    os.execv(binary,[binary,'assist','--control','transcribe 6'])
out=b''
player=None
approved=False
deadline=time.monotonic()+55
try:
    while True:
        remaining=deadline-time.monotonic()
        assert remaining>0, out
        # Keep reading the CLI while waiting for the model and microphone.
        # A configuration error can end the session before a stream exists.
        if approved and player is None:
            if subprocess.check_output(['pactl','list','short','source-outputs']):
                player=subprocess.Popen(['paplay',wav])
            else:
                remaining=min(.04,remaining)
        if not select.select([fd],[],[],remaining)[0]:
            continue
        try:
            data=os.read(fd,4096)
        except OSError:
            break
        if not data: break
        out+=data
        nonce=re.search(b"Type '(yes [0-9a-f]+)' to approve",out)
        if nonce and not approved:
            assert b'microphone' in out.lower()
            os.write(fd,nonce[1]+b'\n')
            approved=True
finally:
    os.close(fd)
    status=os.waitpid(pid,0)[1]
print(out.decode(errors='replace'))
assert status==0 and player and player.wait()==0
assert b'Voice draft (not executed)' in out and b'project' in out.lower()
PY
