#!/usr/bin/env bash
# Run with nix-shell --run 'bash tests/assist-reparent.sh' after building mage.
# Simulate a reparenting manager on a private X server, without desktop input.
# To use real managers instead, enter nix-shell -p openbox i3 tab-window-manager xwininfo xprop
# and run nix-shell --run 'bash tests/assist-reparent.sh --managers'.
set -euo pipefail
BIN=$(realpath "${BIN:-target/debug/mage}")
test -x "$BIN"
if [[ ${1:-} == --managers ]]; then
    exec unshare -Urnm env -i PATH="$PATH" LD_LIBRARY_PATH="${LD_LIBRARY_PATH:-}" \
        BIN="$BIN" FONTCONFIG_FILE="${FONTCONFIG_FILE:-/etc/fonts/fonts.conf}" \
        bash -es -- "$0" <<'SH'
mount -t tmpfs -o mode=1777 tmpfs /tmp
for wm in openbox i3 twm; do bash "$1" "$wm"; done
SH
fi
work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT
cd "$work"
export BIN HOME="$work" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
export XDG_RUNTIME_DIR="$work" XDG_SESSION_TYPE=x11
export MAGE_CONFIG_DIR="$work/config" MAGE_DATA_DIR="$work/data"
mkdir "$MAGE_CONFIG_DIR" "$MAGE_DATA_DIR"
printf '[desktop]\nenabled = true\nbackend = "assist"\n' >"$MAGE_CONFIG_DIR/config.toml"
unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS XAUTHORITY I3SOCK
Xvfb -displayfd 3 -screen 0 1280x800x24 -nolisten tcp 3>display >xvfb.log 2>&1 &
server=$!
manager=
cleanup() {
    if [[ -n $manager ]]; then
        kill "$manager" 2>/dev/null || :
        wait "$manager" || :
    fi
    kill "$server" 2>/dev/null || :
    wait "$server" || :
    rm -r -- "$work"
}
trap cleanup EXIT
for _ in {1..100}; do [[ -s display ]] && break; kill -0 "$server"; sleep .05; done
read -r n <display
[[ $n =~ ^[0-9]+$ ]]
export DISPLAY=":$n"
if [[ -n ${1:-} ]]; then
    case $1 in
        openbox) openbox --sm-disable & ;;
        i3) echo 'font pango:monospace 8' >i3config; i3 -c i3config & ;;
        twm) echo RandomPlacement >twmrc; twm -f twmrc & ;;
        *) exit 2 ;;
    esac
    manager=$!
    for _ in {1..100}; do
        kill -0 "$manager"
        [[ $(xwininfo -root -events) == *SubstructureRedirect* ]] && break
        sleep .05
    done
    [[ $(xwininfo -root -events) == *SubstructureRedirect* ]]
fi
python3 - "${1:-}" <<'PY'
import ctypes as c
import os, pty, re, select, subprocess, sys, time

x = c.CDLL('libX11.so.6')
x.XOpenDisplay.restype = c.c_void_p
d = c.c_void_p(x.XOpenDisplay(None))
assert d
root = x.XDefaultRootWindow(d)

def delete(window, key):
    x.XDeleteProperty(d, window, x.XInternAtom(d, key, 0))
    x.XSync(d, 0)

def property(window, key, kind, values):
    atom = lambda name: x.XInternAtom(d, name, 0)
    data = values if isinstance(values, bytes) else (c.c_ulong * len(values))(*values)
    x.XChangeProperty(d, window, atom(key), atom(kind), 8 if isinstance(values, bytes) else 32,
                      0, data, len(values))
    x.XSync(d, 0)

def window(parent, left, title=None):
    w = x.XCreateSimpleWindow(d, parent, left, 20, 400, 350, 0, 0, 0xffffff)
    if title:
        property(w, b'_NET_WM_NAME', b'UTF8_STRING', title)
        property(w, b'_NET_WM_PID', b'CARDINAL', [os.getpid()])
    x.XMapWindow(d, w)
    return w

def run(command, count, focus, error=None, change=None):
    pid, fd = pty.fork()
    if not pid:
        os.execv(os.environ['BIN'], ['mage', 'assist', '--control', command])
    deadline = time.monotonic() + 20
    output = b''
    approved = 0
    try:
        while True:
            assert select.select([fd], [], [], max(0, deadline-time.monotonic()))[0], output
            try:
                part = os.read(fd, 4096)
            except OSError:
                break
            if not part:
                break
            output += part
            tokens = re.findall(b"Type '(yes [0-9a-f]+)' to approve", output)
            if len(tokens) > approved:
                assert approved < count, output
                assert f'XID {target}, PID {os.getpid()}'.encode() in output, output
                if change:
                    change()
                    x.XSync(d, 0)
                os.write(fd, tokens[-1] + b'\n')
                approved += 1
    finally:
        os.close(fd)
        status = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
    assert approved == count, output
    assert (status == 1 and error in output) if error else status == 0, output
    current, revert = c.c_ulong(), c.c_int()
    x.XGetInputFocus(d, c.byref(current), c.byref(revert))
    assert current.value == focus, output

save = 'save workflow framed ["switch window Destination"]'
command = 'run workflow framed'
source = window(root, 20, b'Source')
wm = sys.argv[1]
if wm:
    def wait_for(check):
        for _ in range(100):
            if check():
                return
            time.sleep(.05)
        raise AssertionError(f'{wm} did not finish managing the client')

    def info(w):
        return subprocess.check_output(['xwininfo', '-id', str(w), '-tree', '-stats'], text=True)

    def geometry():
        return re.search(r'-geometry (\S+)', info(target))[1]

    # Let the manager supply the frames, state and client list itself.
    target = window(root, 550, b'Destination')
    x.XSync(d, 0)
    for w in (source, target):
        wait_for(lambda: 'Map State: IsViewable' in info(w))
        parent = int(re.search(r'Parent window id: (\S+)', info(w))[1], 16)
        assert parent not in (0, root), info(w)
    clients = subprocess.check_output(['xprop', '-root', '_NET_CLIENT_LIST'], text=True)
    if wm == 'twm':
        assert 'WINDOW' not in clients, clients
    else:
        assert f'{target:#x}' in clients, clients
    x.XSetInputFocus(d, source, 2, 0)
    x.XSync(d, 0)
    run(save, 0, source)

    def move():
        before = geometry()
        if wm == 'i3':
            subprocess.run(['i3-msg', '-q', 'resize shrink width 30 px'], check=True)
        else:
            x.XMoveWindow(d, target, 710, 330)
            x.XSync(d, 0)
        wait_for(lambda: geometry() != before)

    run(command, 1, source, b'changed', move)
    run(command, 1, target)
    print(f'PASS: {wm} refused changed geometry and switched after fresh review')
    sys.exit()

frame = window(root, 550)
target = window(frame, 4, b'Destination')
widget = window(target, 8, b'Destination')
property(widget, b'WM_STATE', b'WM_STATE', [1, 0])
x.XSetInputFocus(d, source, 2, 0)
property(root, b'_NET_CLIENT_LIST', b'WINDOW', [source, target])
run(save, 0, source)
listing = b'_NET_CLIENT_LIST'
state = b'WM_STATE'
modern = b'_NET_WM_NAME'
legacy = b'WM_NAME'
missing = b'no mapped top-level'

def clients(*extra):
    property(root, listing, b'WINDOW', [source, target, *extra])

def success():
    run(command, 1, target)
    x.XSetInputFocus(d, source, 2, 0)
    x.XSync(d, 0)

# Compare the same tree with an EWMH list and with only ICCCM client markers.
# The same-named widget must never win, even when it advertises normal state.
for listed in (True, False):
    if listed:
        clients()
    else:
        delete(root, listing)
    delete(target, state)
    run(command, 0, source, b'WM_STATE')
    property(target, state, state, [3, 0])
    run(command, 0, source, b'WM_STATE')
    property(target, state, state, [1, 0])
    run(command, 1, source, b'changed', lambda: x.XMoveWindow(d, frame, 650, 20))
    x.XMoveWindow(d, frame, 550, 20)
    duplicate = window(root, 30)
    property(duplicate, state, state, [1, 0])
    property(duplicate, legacy, b'STRING', b'Destination')
    if listed:
        clients(duplicate)
    run(command, 0, source, b'ambiguous')
    x.XDestroyWindow(d, duplicate)
    if listed:
        clients()
    x.XSync(d, 0)
    success()
    property(target, legacy, b'STRING', b'Destination')
    property(target, modern, b'UTF8_STRING', b'Other')
    run(command, 0, source, missing)
    property(target, modern, b'STRING', b'Destination')
    run(command, 0, source, missing)
    delete(target, modern)
    delete(target, b'_NET_WM_PID')
    run(command, 0, source, b'invalid switch target')
    property(target, b'_NET_WM_PID', b'CARDINAL', [os.getpid()])
    success()
    run(command, 1, source, b'changed',
        lambda: property(target, modern, b'UTF8_STRING', b'Destination'))
    delete(target, legacy)
    print('PASS:', 'EWMH' if listed else 'ICCCM', 'identity, title, state and review guards')

run(command, 1, source, b'changed', clients)
clients(widget)
run(command, 0, source, b'ambiguous')
property(root, listing, b'WINDOW', [])
run(command, 0, source, missing)
property(root, listing, b'CARDINAL', [target])
run(command, 0, source, b'invalid or oversized window list')
delete(root, listing)
property(frame, state, state, [1, 0])
run(command, 0, source, missing)
print('PASS: authoritative client list and ICCCM client boundaries')
PY
