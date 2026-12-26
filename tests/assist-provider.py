"""Exercise three native planner protocols on the disposable GTK display only."""
import http.server
import json
import os
from pathlib import Path
import pty
import re
import select
import stat
import subprocess
import threading
import time


assert Path.cwd() == Path(os.environ['HOME']) and str(Path.cwd()).startswith('/tmp/mage-form.')
binary = os.environ['BIN']
catalog = Path(__file__).resolve().parents[1] / 'src/assist/fixtures'
phrases = [s.split('|')[0] for s in (catalog/'opensky-shortcuts.txt').read_text().splitlines()
           if not s.startswith('#')]
for row in json.loads((catalog/'opensky-phrases.json').read_text()).values():
    for field in ('up', 'down', 'browser', 'calculator'):
        words = row[field]
        phrases.extend(words if isinstance(words, list) else [words])
assert len(phrases) == 444


def other(*args):
    return subprocess.run([binary, 'assist', *args], timeout=5, capture_output=True)


profiles = {
    'lab': ('chat', '/v1/chat/completions', 'base'),
    'bench': ('responses', '/v1/responses', 'alternate'),
    'sky': ('gemini', '/v1/models/mock:generateContent', 'mock'),
}


def exercise(profile, override=None, *, probe=False):
    protocol, route, default = profiles[profile]
    model = override or default
    requests = []
    headers = []
    catalogs = []
    mode = 'success'
    pending = threading.Event()
    disconnected = threading.Event()

    class Mock(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            catalogs.append((self.path, self.headers.get('authorization'),
                             self.headers.get('x-goog-api-key')))
            assert not self.headers.get('content-length') and not self.headers.get('transfer-encoding')
            if protocol == 'gemini':
                reply = {'models': [{'name': 'models/catalog-model'}]}
            else:
                reply = {'data': [{'id': 'catalog-model'}]}
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(json.dumps(reply).encode())

        def do_POST(self):
            headers.append((self.path, self.headers.get('Authorization'), self.headers.get('x-goog-api-key')))
            requests.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
            if mode == 'stall':
                # Do not send a response. Stop must close the transport itself.
                self.connection.settimeout(8)
                pending.set()
                if not self.connection.recv(1):
                    disconnected.set()
                return
            answer = 'reply' + str(len(requests)) if mode == 'success' else 'PRIVATE-ERROR'
            cached = {2: 20, 3: 40}.get(len(requests), 0)
            if protocol == 'gemini':
                content = dict(role='model', parts=[dict(text=answer)])
                reply = dict(candidates=[dict(finishReason='STOP', content=content)],
                             usageMetadata=dict(promptTokenCount=46, cachedContentTokenCount=cached,
                                                candidatesTokenCount=4, totalTokenCount=50))
                if mode == 'native':
                    reply['promptFeedback'] = dict(blockReason='SAFETY')
            elif protocol == 'responses':
                message = dict(type='message', role='assistant', content=[dict(type='output_text', text=answer)])
                usage = dict(input_tokens=46, input_tokens_details=dict(cached_tokens=cached),
                             output_tokens=4, total_tokens=50)
                reply = dict(status='completed', output=[message], usage=usage)
                if mode == 'native':
                    reply.update(status='failed', error=dict(message='PRIVATE-ERROR'))
            else:
                choice = dict(finish_reason='stop', message=dict(role='assistant', content=answer))
                usage = dict(prompt_tokens=46, prompt_tokens_details=dict(cached_tokens=cached),
                             completion_tokens=4, total_tokens=50)
                reply = dict(choices=[choice], usage=usage)
                if mode == 'native':
                    choice['finish_reason'] = 'content_filter'
            self.send_response(429 if mode == 'http' else 200)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(b'{"PRIVATE-ERROR":' if mode == 'malformed' else json.dumps(reply).encode())

    server = http.server.HTTPServer(('127.0.0.1', 0), Mock)
    os.environ.update(MAGE_ASSIST_ENDPOINT='http://127.0.0.1:1/never', MAGE_ASSIST_MODEL='wrong',
                      MAGE_ASSIST_PROTOCOL='chat')
    root = Path(os.environ['MAGE_DATA_DIR'])/'assist'
    assert root.resolve().is_relative_to(Path.cwd())
    root.mkdir(mode=0o700, exist_ok=True)
    for name, (kind, path, configured) in profiles.items():
        prefix = f'MAGE_ASSIST_{name.upper()}_'
        endpoint = f'http://127.0.0.1:{server.server_port}{path}'
        os.environ[prefix+'ENDPOINT'] = endpoint
        os.environ[prefix+'PROTOCOL'] = kind
        os.environ[prefix+'MODEL'] = configured
        os.environ[prefix+'PRICES'] = json.dumps({
            m: dict(input=1, cached_input=0.25, output=1) for m in (configured, 'mock')
        })
        with (root/f'key-{name}').open('x') as key:
            key.write(f'{endpoint}\nprivate-{name}\n')
    args = ['--provider', profile]
    if override:
        args += ['--model', override]
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(binary, [binary, 'assist', *args, '--json', '--control', '--lines'])
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()

    def send(text):
        os.write(fd, (text + '\n').encode())

    def expect(pattern):
        data = b''
        until = time.monotonic() + 10
        while not (match := re.search(pattern, data)):
            assert select.select([fd], [], [], max(0, until-time.monotonic()))[0], data[-800:]
            data += os.read(fd, 8192)
        assert b'PRIVATE-ERROR' not in data and b'private-' not in data, data[-800:]
        return match[0]

    def challenge():
        return expect(b"Type 'yes [0-9a-f]+' to approve").split(b"'")[1].decode()

    def refused():
        error = json.loads(expect(rb'\{[^\r\n]*"request_failed"[^\r\n]*\}'))
        assert error == dict(type='error', code='request_failed', exit_code=1,
                             message='Request failed or declined.'), error

    def check_routing(count):
        assert len(requests) == count
        if protocol == 'gemini':
            expected = (route, None, f'private-{profile}')
            assert route.endswith(f'/{model}:generateContent')
        else:
            expected = (route, f'Bearer private-{profile}', None)
            assert all(r['model'] == model for r in requests)
        assert headers == [expected] * count, headers

    try:
        send('provider models')
        approval = challenge()
        assert not catalogs and not requests
        send(approval)
        expect(rb'catalog-model')
        auth = (None, f'private-{profile}') if protocol == 'gemini' else (f'Bearer private-{profile}', None)
        assert catalogs == [('/v1/models', *auth)], catalogs
        send('ask first-question')
        first = challenge()
        assert not requests and other('displays').returncode == 1
        assert other('--complete', 'dis').returncode == 0
        send(first)
        expect(rb'reply1.*USD 0\.000050')
        check_routing(1)
        if probe:
            print('PASS: switched to', profile, model, 'override' if override else 'configured')
            return
        for phrase in phrases:
            send('dry run ' + phrase)
            expect(b'Dry run only:')
        assert len(requests) == 1 and 'iVBORw0KGgo' in str(requests[0])
        send('follow text second-question')
        second = challenge()
        assert first != second
        send(second)
        expect(rb'reply2.*USD 0\.000085')
        assert all(t in str(requests[1]) for t in ('first-question', 'reply1', 'second-question'))
        send('help')
        expect(b'displays')
        send('displays')
        expect(b'bounds')
        assert other('--dry-run', 'scroll down').returncode == 0
        send('serve text lab')
        send(challenge())
        sock = root/'text-lab.sock'
        # bind(2) creates the name before the owner finishes setting its mode.
        # Never connect just because the name exists.
        deadline = time.monotonic() + 4
        while not (sock.is_socket() and stat.S_IMODE(sock.stat().st_mode) == 0o600):
            assert time.monotonic() < deadline
            time.sleep(.02)
        assert other('--follow', 'lab', 'invalid\nrequest').returncode != 0
        peer = subprocess.Popen([binary, 'assist', '--json', '--follow', 'lab', 'third-question'], stdout=subprocess.PIPE)
        token = challenge()
        assert len(requests) == 2
        send(token)
        answer = peer.communicate(timeout=8)[0]
        assert peer.returncode == 0 and b'reply3' in answer and b'USD 0.000105' in answer, answer
        assert 'third-question' in str(requests[2]) and 'reply1' in str(requests[2])
        for request in requests[1:]:
            assert 'iVBORw0KGgo' not in str(request) and 'tools' not in request
        victim = subprocess.Popen([binary, 'assist', '--follow', 'lab', 'cancelled-question'], stderr=subprocess.PIPE)
        challenge()
        assert other('stop').returncode == 0
        expect(b'request_failed')
        assert victim.wait(timeout=5) != 0 and not sock.exists() and len(requests) == 3
        assert other('displays').returncode == 0
        print('PASS:', protocol, '444 local previews, three priced turns, text-only continuation and Stop')

        send('ask declined-question')
        challenge()
        send('no')
        refused()
        check_routing(3)
        for mode in ('native', 'malformed', 'http', 'stall'):
            before = len(requests)
            send('ask rejected-question')
            send(challenge())
            if mode == 'stall':
                assert pending.wait(5) and other('stop').returncode == 0
                assert disconnected.wait(5), 'Stop did not close the pending connection'
            refused()
            send('follow text stale-question')
            refused()
            check_routing(before + 1)
        mode = 'success'
        send('ask recovered-question')
        send(challenge())
        expect(rb'reply8.*USD 0\.000050')
        check_routing(8)
        assert 'recovered-question' in str(requests[-1]) and 'rejected-question' not in str(requests[-1])
        print('PASS:', protocol, 'decline, native rejection, malformed JSON, HTTP 429, in-flight Stop and recovery')
    finally:
        os.close(fd)
        os.waitpid(pid, 0)
        server.shutdown()
        worker.join()
        server.server_close()
        for name in profiles:
            (root/f'key-{name}').unlink()


exercise('lab', 'mock')
exercise('bench')
exercise('sky')
# Selection is per invocation. Return to earlier profiles both with and
# without an override, checking the endpoint, model and credential on wire.
exercise('lab', probe=True)
exercise('bench', 'mock', probe=True)
exercise('lab', 'mock', probe=True)
