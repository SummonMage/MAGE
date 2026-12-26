"""Compare CLI exit statuses with real OpenSky inside assist-form.sh's isolated display."""
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import subprocess
import termios


assert Path.cwd() == Path(os.environ['HOME']) and str(Path.cwd()).startswith('/tmp/mage-form.')


def run(command, lines, one_shot, master=None, **kwargs):
    args = lines if one_shot else []
    stdin = '' if one_shot else ''.join(line + '\n' for line in lines)
    with subprocess.Popen(command + ['--json', *args], text=True, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kwargs) as proc:
        try:
            proc.stdin.write(stdin)
            proc.stdin.close()
            proc.stdin = None
            if master is not None:
                for _ in range(lines.count(local)):
                    card = b''
                    while not (match := re.search(b"Type '(yes [0-9a-f]+)' to approve", card)):
                        assert select.select([master], [], [], 5)[0], (lines, card)
                        card += os.read(master, 4096)
                    assert b'home' in card.lower(), card
                    os.write(master, match[1] + b'\n')
            stdout, stderr = proc.communicate(timeout=10)
        finally:
            if proc.poll() is None:
                proc.kill()
    events = [event for event in map(json.loads, stdout.splitlines())
              if event['type'] in ('done', 'error')]
    assert len(events) == sum(bool(line.strip()) for line in lines), (lines, stdout, stderr)
    return proc.returncode, events


upstream = ['node', os.path.join(os.environ['OPENSKY_REFERENCE'], 'bin/opensky-cli.js')]
mage = [os.environ['BIN'], 'assist', '--control']

# Detach even when the test runner itself has a terminal.
status, events = run(mage, ['key home'], True, start_new_session=True)
assert status == 2 and len(events) == 1, (status, events)
assert events[0]['code'] == 'terminal_required' and events[0]['exit_code'] == 2, events
print('PASS: detached control refuses input without a review terminal')


def controlled(lines, one_shot):
    # Only MAGE reviews the built-in Home key. Keep approval separate from stdin.
    master, slave = pty.openpty()

    def attach():
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    try:
        command = mage if one_shot else mage + ['--lines']
        return run(command, lines, one_shot, master, preexec_fn=attach, pass_fds=(slave,))
    finally:
        os.close(slave)
        os.close(master)


def compare(lines, expected, one_shot=False):
    status, reference = run(upstream, lines, one_shot)
    actual, events = controlled(lines, one_shot)
    # OpenSky remembers the last failure, even if a later request succeeds.
    last_error = next((code for code in reversed(expected) if code), 0)
    assert actual == status == last_error, (lines, reference, events, status, actual)
    assert [0 if e['type'] == 'done' else e['exit_code'] for e in events] == expected, events
    for event, code in zip(reference, expected):
        assert event['type'] == ('error' if code else 'done'), event
        if code:
            reason = 'No provider configured' if code == 2 else 'Workflows and numbered controls'
            assert reason in event['message'], event


planner = 'ask describe this window'
numbered = 'click 99'
workflow = 'run workflow missing'
local = 'press home'
os.environ['PATH'] = str(Path(os.environ['XD']).parent) + os.pathsep + os.environ['PATH']
for request, code in [(planner, 2), (numbered, 1), (workflow, 1), (local, 0)]:
    compare([request], [code], one_shot=True)

for lines, expected in [
    ([], []),
    (['', ' \t'], []),
    ([local], [0]),
    ([planner], [2]),
    ([numbered], [1]),
    ([workflow], [1]),
    ([planner, numbered], [2, 1]),
    ([workflow, planner], [1, 2]),
    ([planner, local], [2, 0]),
    ([numbered, local], [1, 0]),
    ([local, workflow, '', planner, local], [0, 1, 2, 0]),
    ([planner, ' \t', local, numbered, local], [2, 0, 1, 0]),
]:
    compare(lines, expected)
