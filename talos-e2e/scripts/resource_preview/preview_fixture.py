"""Controlled Auth/model upstreams; all sessions/files use real product APIs and storage."""
import json
import os
import shlex
from pathlib import Path
import sys
import threading
from http.server import ThreadingHTTPServer
import yaml

_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(_ROOT / 'talos-rs/crates/common/llm/mock/python'))
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'computer_workspace'))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'workspace_resources'))
from e2e_net import JsonFixtureHandler
from deletion_auth_fixture import ContractAuthCluster
from fixture import data, http, free_port, require, wait_for
from mockllm import MockLlmServer


class LocalPreviewPage(JsonFixtureHandler):
    def do_GET(self):
        body = b'<!doctype html><title>Local website</title><h1>Local preview website</h1>'
        self.send_bytes(200, body, 'text/html')


class ModelReply:
    text = 'Preview acceptance response.'
    tool_plans = {}

    @classmethod
    def worktree_switch(cls, prompt, session, action, *args, after=()):
        command = shlex.join(['talos', 'worktree', action, '--session', session,
                              *args, '--defer', '--continue'])
        cls.tool_plans = {
            prompt: [('Bash', {'command': command})],
            'The switch is complete.': after,
        }

    @classmethod
    def handle(cls, req):
        request = req['body']
        if not request.get('stream', False):
            # Auxiliary memory reflection has its own typed model response.
            reflection = any('currentMemory' in str(message.get('content', '')) for message in request.get('messages', []))
            content = '{"operation":"noop"}' if reflection else cls.text.splitlines()[0]
            return {'text': content}
        messages = request.get('messages', [])
        user_index = next((index for index in range(len(messages) - 1, -1, -1)
                           if messages[index].get('role') == 'user'), -1)
        user_text = str(messages[user_index].get('content', '')) if user_index >= 0 else ''
        plan = next((steps for prompt, steps in cls.tool_plans.items() if prompt in user_text), [])
        completed = sum(message.get('role') == 'tool' for message in messages[user_index + 1:])
        if completed < len(plan):
            name, arguments = plan[completed]
            available = {tool.get('function', {}).get('name') for tool in request.get('tools', [])}
            if name not in available:
                raise AssertionError(f'Expected model tool {name} in {available}')
            return {'tool': {'id': f'preview-tool-{completed}', 'name': name, 'arguments': arguments}}
        if plan and plan[0][0] == 'Bash':
            return {'text': 'Worktree switch requested.'}
        return {'text': cls.text}


class PreviewCluster(ContractAuthCluster):
    def __init__(self, *, format_opt_ins=True):
        self.format_opt_ins = format_opt_ins
        super().__init__()
        self.model = {'provider': 'preview-upstream', 'id': 'preview-model'}
        self.upstream = ThreadingHTTPServer(('127.0.0.1', 0), LocalPreviewPage)
        self.upstream_thread = threading.Thread(target=self.upstream.serve_forever, daemon=True)
        self.upstream_thread.start()
        self.model_server = MockLlmServer(ModelReply.handle).start()

    def config(self, home, node_config=None, *, port=None, copy_env=True):
        env = super().config(home, node_config, port=port, copy_env=copy_env)
        path = Path(env['TALOS_CONFIG'])
        config = yaml.safe_load(path.read_text())
        config['agent']['inner_model'] = self.model
        if cli := os.environ.get('TALOS_E2E_CLI_BIN'):
            config['agent']['kernel']['tools']['environment']['path_prepend'] = [str(Path(cli).parent)]
        # Explicit disposable opt-in; product deployment defaults stay unchanged.
        if self.format_opt_ins:
            cases = json.loads((Path(__file__).resolve().parents[2] / 'fixtures/resource-preview/manifest.json').read_text())
            config['storage']['files']['allowed_mime_types'] = sorted(set(config['storage']['files']['allowed_mime_types']) | {case['mime'] for case in cases})
        config['llm'].update(provider=self.model['provider'], model=self.model['id'], custom_providers={
            self.model['provider']: {'name': 'Preview acceptance upstream', 'protocol': 'chat',
                'api_key': 'loopback-fixture', 'base_url': f'{self.model_server.url}/v1',
                'models': [{'id': self.model['id'], 'name': 'Preview model', 'context_window': 131072,
                    'reasoning': False, 'reasoning_effort': 'medium', 'speed': 'standard', 'input': ['text', 'image', 'file'],
                    'cost': {'input': 0, 'output': 0, 'cache_read': 0, 'cache_write': 0}}]}})
        path.write_text(yaml.safe_dump(config, sort_keys=False))
        return env

    def start_connections(self):
        self.preview_base_url = f'http://preview.localhost:{self.http_port}/'
        return super().start_connections()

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
            self.model_server.close()
