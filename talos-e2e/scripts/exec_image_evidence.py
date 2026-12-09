"""Exercise image tool input, HTTP rejection diagnostics and killed exec evidence."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import base64
import json
import os
from pathlib import Path
import subprocess
import shutil
import sys
import threading
import time

import yaml
from model_protocol_fixture import MODEL, chat_chunks, prepare


class Fixture(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        case = self.path.split('/')[1]
        if not body.get('stream'):
            self.send_json({'model': MODEL, 'choices': [{'message': {'role': 'assistant', 'content': 'Fixture'}}]})
            return
        if case == 'stream-idle':
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('x-request-id', 'fixture-stream-idle')
            self.end_headers()
            self.wfile.write(b': heartbeat\n\n')
            self.wfile.flush()
            time.sleep(2)
            return
        results = [m for m in body['messages'] if m['role'] == 'tool']
        if results and case == 'http502':
            self.server.followups.append(body)
            if len(self.server.followups) == 1:
                self.send_json({'error': {'type': 'server_error', 'message': 'fixture rejection'}}, 502)
                return
        if results and case == 'interrupted':
            self.server.waiting.set()
            self.server.release.wait(30)
            return
        done = bool(results)
        if done:
            images = [part['image_url']['url'] for message in body['messages']
                      if isinstance(message.get('content'), list) for part in message['content']
                      if part.get('type') == 'image_url']
            assert images == ['data:image/png;base64,' + self.server.png], images
            self.server.image_seen = True
        chunks = chat_chunks('image-call', 'off', done)
        if not done:
            tool = chunks[0]['choices'][0]['delta']['tool_calls'][0]['function']
            tool.update(name='Bash' if case == 'interrupted' else 'Read', arguments=json.dumps(
                {'command': 'printf EVIDENCE_TOOL_OK'} if case == 'interrupted' else {'path': str(self.server.image)}))
        data = ''.join('data: ' + json.dumps(c) + '\n\n' for c in chunks).encode() + b'data: [DONE]\n\n'
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def send_json(self, body, status=200):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('x-request-id', 'fixture-http-502')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


def exercise(root, work, report):
    sys.path.insert(0, str(root / 'talos-bench/runtime'))
    from run_talos import capture_provider_http_failures
    work.mkdir(parents=True, exist_ok=True)
    report.mkdir(parents=True, exist_ok=True)
    with ThreadingHTTPServer(('127.0.0.1', 0), Fixture) as server:
        server.image = work / 'frame.png'
        server.image.write_bytes((root / 'talos-e2e/fixtures/file-attachment.png').read_bytes())
        server.png = base64.b64encode(server.image.read_bytes()).decode()
        server.followups = []
        server.image_seen = False
        server.waiting, server.release = threading.Event(), threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for case in ('image', 'text-only', 'http502', 'stream-idle', 'interrupted'):
                home = work / case
                config = home / 'conf/talos.yaml'
                config.parent.mkdir(parents=True)
                prepare(root / 'conf/talos-dev.yaml', config, server.server_port, work / 'plan.tsv')
                settings = yaml.safe_load(config.read_text())
                settings['gateway']['auth'] = False
                settings['logging'] = {'level': 'warn', 'format': 'json', 'stdout': False}
                provider = settings['llm']['custom_providers']['chat-protocol-default']
                provider['base_url'] = f'http://127.0.0.1:{server.server_port}/{case}/v1'
                provider['http_timeouts'].update(response_secs=30, stream_idle_secs=30, stream_total_secs=40)
                if case == 'stream-idle':
                    provider['http_timeouts']['stream_idle_secs'] = 1
                    durable = report / case
                    (durable / 'provider-logs').mkdir(parents=True)
                    (home / 'logs').symlink_to(durable / 'provider-logs', target_is_directory=True)
                model = 'chat-protocol-default:' + MODEL
                if case == 'http502':
                    settings['llm']['deepseek'].update(api_key='fixture-key', base_url=provider['base_url'])
                    model = 'deepseek:deepseek-flash'
                provider['models'][0]['input'] = ['text'] if case == 'text-only' else ['text', 'image']
                settings['agent']['kernel']['plugins']['sources'] = []
                config.write_text(yaml.safe_dump(settings))
                env = dict(os.environ, TALOS_HOME=str(home), TALOS_CONFIG=str(config),
                           TALOS_RESOURCE_DIR=str(root), TALOS_TUI_NO_BROWSER='1')
                if case == 'stream-idle':
                    env['TALOS_LOG_UPSTREAM_REQUEST_ID'] = '0'
                else:
                    env.pop('TALOS_LOG_UPSTREAM_REQUEST_ID', None)
                paths = {name: report / (case + '.' + name) for name in ('stdout', 'stderr', 'events.jsonl', 'trajectory.json', 'transcript.json')}
                command = [env['TALOS_E2E_CLI_BIN'], 'exec', '--dangerously-skip-permissions',
                           '--model', model,
                           '--trajectory', str(paths['trajectory.json']), '--transcript', str(paths['transcript.json']),
                           '--events', str(paths['events.jsonl']), case]
                with paths['stdout'].open('w') as out, paths['stderr'].open('w') as err:
                    process = subprocess.Popen(command, cwd=work, env=env, stdout=out, stderr=err)
                    try:
                        if case == 'interrupted':
                            assert server.waiting.wait(20), 'Second request was not reached'
                            deadline = time.monotonic() + 10
                            while time.monotonic() < deadline:
                                if '"toolResult"' in paths['events.jsonl'].read_text():
                                    break
                                time.sleep(0.02)
                            else:
                                raise AssertionError('Completed tool result was not observed by the CLI')
                            process.kill()
                        process.wait(timeout=25)
                    finally:
                        if process.poll() is None:
                            process.kill()
                            process.wait()
                if case == 'image':
                    assert process.returncode == 0 and server.image_seen, paths['stderr'].read_text()
                elif case in ('text-only', 'stream-idle'):
                    assert process.returncode == 1, process.returncode
                if case == 'http502':
                    assert process.returncode == 0, paths['stderr'].read_text()
                    assert len(server.followups) == 2 and server.followups[0] == server.followups[1]
                    capture_provider_http_failures(home, report)
                    captured = json.loads((report / 'provider-http-failures.json').read_text())
                    assert len(captured) == 1 and captured[0]['http_status'] == 502, captured
                    assert captured[0]['provider'] == 'deepseek' and captured[0]['will_retry'], captured
                    assert captured[0]['protocol'] == 'chat' and 'upstream_request_id' not in captured[0], captured
                    private = [json.loads(line)['fields'] for path in (home / 'logs').glob('talos*.log*')
                               for line in path.read_text().splitlines()]
                    assert any(fields.get('upstream_request_id') == 'fixture-http-502' for fields in private)
                if case == 'stream-idle':
                    shutil.rmtree(home)
                    capture_provider_http_failures(None, durable)
                    captured = json.loads((durable / 'provider-http-failures.json').read_text())
                    assert len(captured) == 1 and captured[0]['phase'] == 'stream', captured
                    assert 'upstream_request_id' not in captured[0], captured
                    assert all('fixture-stream-idle' not in path.read_text()
                               for path in (durable / 'provider-logs').glob('talos*.log*'))
                    assert captured[0]['http_status'] == 200 and captured[0]['received_bytes'] == 13, captured
                    assert captured[0]['stream_idle_secs'] == 1 and not captured[0]['will_retry'], captured
                if case == 'interrupted':
                    events = [json.loads(line) for line in paths['events.jsonl'].read_text().splitlines()]
                    blocks = [e['payload']['data']['block']['content']['type'] for e in events if e['payload']['type'] == 'messageBlockCompleted']
                    assert 'userContent' in blocks and 'toolCall' in blocks and 'toolResult' in blocks, blocks
                    assert not any(e['payload']['type'] in ('turnFailed', 'turnCompleted') for e in events)
                print('CASE', case, 'PASS', flush=True)
        finally:
            server.release.set()
            server.shutdown()


if __name__ == '__main__':
    exercise(*(Path(x).resolve() for x in sys.argv[1:]))
