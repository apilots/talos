"""Controlled Auth/model upstreams; all sessions/files use real product APIs and storage."""
import json
from pathlib import Path
import sys
import threading
import time
from http.server import ThreadingHTTPServer
import yaml

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'computer_workspace'))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'workspace_resources'))
from e2e_net import JsonFixtureHandler
from deletion_auth_fixture import ContractAuthCluster
from fixture import data, http, free_port, require, wait_for


class ModelReply(JsonFixtureHandler):
    text = 'Preview acceptance response.'
    tool_plans = {}

    def do_GET(self):
        body = b'<!doctype html><title>Local website</title><h1>Local preview website</h1>'
        self.send_bytes(200, body, 'text/html')

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers.get('Content-Length', 0))))
        if not request.get('stream', False):
            # Auxiliary memory reflection has its own typed model response.
            reflection = any('currentMemory' in str(message.get('content', '')) for message in request.get('messages', []))
            content = '{"operation":"noop"}' if reflection else self.text.splitlines()[0]
            self.send_json(200, {'id': 'preview-title', 'model': 'preview-model', 'choices': [
                {'index': 0, 'message': {'role': 'assistant', 'content': content}, 'finish_reason': 'stop'}],
                'usage': {'prompt_tokens': 10, 'completion_tokens': 3, 'total_tokens': 13}})
            return
        messages = request.get('messages', [])
        user_index = next((index for index in range(len(messages) - 1, -1, -1)
                           if messages[index].get('role') == 'user'), -1)
        user_text = str(messages[user_index].get('content', '')) if user_index >= 0 else ''
        plan = next((steps for prompt, steps in self.tool_plans.items() if prompt in user_text), [])
        completed = sum(message.get('role') == 'tool' for message in messages[user_index + 1:])
        if completed < len(plan):
            name, arguments = plan[completed]
            available = {tool.get('function', {}).get('name') for tool in request.get('tools', [])}
            if name not in available:
                raise AssertionError(f'Expected model tool {name} in {available}')
            chunks = [
                {'choices': [{'index': 0, 'delta': {'role': 'assistant', 'tool_calls': [{
                    'index': 0, 'id': f'preview-tool-{completed}', 'type': 'function',
                    'function': {'name': name, 'arguments': json.dumps(arguments)},
                }]}, 'finish_reason': None}]},
                {'choices': [{'index': 0, 'delta': {}, 'finish_reason': 'tool_calls'}]},
            ]
        else:
            chunks = [
                {'choices': [{'index': 0, 'delta': {'role': 'assistant', 'content': self.text}, 'finish_reason': None}]},
                {'choices': [{'index': 0, 'delta': {}, 'finish_reason': 'stop'}]},
            ]
        body = ''.join('data: ' + json.dumps({'id': 'preview-acceptance', 'object': 'chat.completion.chunk',
            'created': int(time.time()), 'model': 'preview-model', **chunk}) + '\n\n' for chunk in chunks) + 'data: [DONE]\n\n'
        encoded = body.encode()
        self.send_bytes(200, encoded, 'text/event-stream')


class PreviewCluster(ContractAuthCluster):
    def __init__(self, *, format_opt_ins=True):
        self.format_opt_ins = format_opt_ins
        super().__init__()
        self.model = {'provider': 'preview-upstream', 'id': 'preview-model'}
        self.upstream = ThreadingHTTPServer(('127.0.0.1', 0), ModelReply)
        self.upstream_thread = threading.Thread(target=self.upstream.serve_forever, daemon=True)
        self.upstream_thread.start()

    def config(self, home, node_config=None, *, port=None, copy_env=True):
        env = super().config(home, node_config, port=port, copy_env=copy_env)
        path = Path(env['TALOS_CONFIG'])
        config = yaml.safe_load(path.read_text())
        config['agent']['inner_model'] = self.model
        config['storage']['files']['preview_base_url'] = f'http://preview.localhost:{self.http_port}/'
        # Explicit disposable opt-in; product deployment defaults stay unchanged.
        if self.format_opt_ins:
            cases = json.loads((Path(__file__).resolve().parents[2] / 'fixtures/resource-preview/manifest.json').read_text())
            config['storage']['files']['allowed_mime_types'] = sorted(set(config['storage']['files']['allowed_mime_types']) | {case['mime'] for case in cases})
        config['llm'].update(provider=self.model['provider'], model=self.model['id'], custom_providers={
            self.model['provider']: {'name': 'Preview acceptance upstream', 'protocol': 'chat',
                'api_key': 'loopback-fixture', 'base_url': f'http://127.0.0.1:{self.upstream.server_port}/v1',
                'models': [{'id': self.model['id'], 'name': 'Preview model', 'context_window': 131072,
                    'reasoning': False, 'reasoning_effort': 'medium', 'speed': 'standard', 'input': ['text', 'image', 'file'],
                    'cost': {'input': 0, 'output': 0, 'cache_read': 0, 'cache_write': 0}}]}})
        path.write_text(yaml.safe_dump(config, sort_keys=False))
        return env

    def session(self, text, file_ids=(), node="preview"):
        ModelReply.text = text
        node_id = self.nodes[node]['node_id']
        session, response = self.start_turn('alice', text.splitlines()[0], file_ids=file_ids, node_id=node_id)
        ack = data(response)
        events = self.events('alice', session, ack['turnId'], timeout=60, node_id=node_id)
        require(events[-1]['payload']['type'] == 'turnCompleted', 'Controlled resource Turn failed: ' + repr(events[-1]['payload']))
        wait_for(lambda: data(http(self.url + '/v1/sessions/' + session,
            token=self.users['alice']['access_token'], computer_id=node_id))['session']['title'] == text.splitlines()[0],
            'Generated preview Session title')
        return session

    def start_preview_node(self, name="preview", transport="outbound"):
        require(transport == "outbound", "Only outbound WSS Relay transport is supported")
        display_name = 'Preview Computer' if name == 'preview' else f'Preview Computer {name}'
        node_id, token, _ = self.enroll_node('alice', display_name)
        self.start_node(name, owner='alice', node_id=node_id, credential_token=token)
        require(self.info(name)['available'], 'Preview execution Computer did not register')

    def close(self):
        try:
            super().close()
        finally:
            self.upstream.shutdown()
            self.upstream.server_close()
            self.upstream_thread.join(timeout=5)
