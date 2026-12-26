"""Secretless real Server -> outbound Docker Computer -> built-in MCP acceptance."""
import copy
from contextlib import ExitStack
import re
from http.server import ThreadingHTTPServer
from itertools import chain
import base64
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading
import time
import urllib.request
import urllib.error
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from e2e_net import (
    MACOS_BROWSER_FLAGS,
    api_data,
    allocate_ephemeral_port,
    caddy_env,
    create_test_server_certificate,
    http_json_response,
    JsonFixtureHandler,
    require as net_require,
    TlsTcpProxy,
    wait_for,
    write_ingress_caddyfile,
)
from lifecycle import container_args, docker_create, stop_processes

_fixture_parents = Path(__file__).resolve().parents
ROOT = _fixture_parents[3] if len(_fixture_parents) > 3 else Path('/tmp')
REPORT = Path(os.environ.get('TALOS_SCENARIO_REPORT_DIR', str(ROOT / 'output/browser-runtime')))
RUN = Path(os.environ.get('TALOS_E2E_TMP_ROOT', ROOT / '.tmp/browser-runtime')) / 'task-run' / uuid.uuid4().hex
REPORT.mkdir(parents=True,exist_ok=True)
RUN.mkdir(parents=True, exist_ok=True)
IMAGE=os.environ.get('TALOS_E2E_SERVER_IMAGE') or os.environ.get('TALOS_E2E_WORKER_IMAGE','talos-server:browser-e2e')
SERVER=Path(os.environ.get('TALOS_E2E_SERVER_BIN',str(ROOT/'talos-rs/target/debug/talos-server')))
CONNECTIONS=Path(os.environ.get('TALOS_E2E_CONNECTIONS_BIN',str(ROOT/'talos-rs/target/debug/talos-connections')))
TOKEN = 'browser-contract-alice'
USER = {'user_id': 'browser-alice', 'email': 'alice@example.test', 'username': 'alice',
        'role': 'user', 'type': 'free', 'status': 'active', 'email_verified': True,
        'set_password_required': False, 'disabled': False, 'created_at_ms': 1, 'updated_at_ms': 1}
ACCOUNTS = {TOKEN: USER, 'browser-contract-bob': {
    **USER, 'user_id': 'browser-bob', 'username': 'bob', 'email': 'bob@example.test'}}
MODEL_PROVIDER = 'browser-fixture'
MODEL = {'id': 'browser-fixture', 'name': 'Browser fixture', 'context_window': 131072,
         'reasoning': False, 'reasoning_effort': 'medium', 'speed': 'standard', 'input': ['text', 'image'],
         'cost': {'input': 0.0, 'output': 0.0, 'cache_read': 0.0, 'cache_write': 0.0}}
calls = []
device_logins = {}
SESSION_TITLE = 'Browser Computer acceptance'

def auxiliary_response(request):
    """Handle only the two product auxiliary workloads used by this scenario."""
    messages = request.get('messages', [])
    if not isinstance(messages, list) or len(messages) != 2 or not all(isinstance(m, dict) for m in messages):
        raise ValueError('Unsupported auxiliary message shape')
    if [m.get('role') for m in messages] != ['system', 'user']:
        raise ValueError('Unsupported auxiliary message shape')
    prompt = messages[0].get('content', '')
    payload = json.loads(messages[1]['content'])
    if not isinstance(prompt, str) or not isinstance(payload, dict):
        raise ValueError('Unsupported auxiliary content shape')
    if prompt.startswith('Generate a concise session title for the conversation.'):
        if set(payload) == {'user_message', 'assistant_response'}:
            return SESSION_TITLE
    elif prompt.startswith('Decide whether this completed primary-agent Turn contains durable information'):
        if set(payload) == {'currentMemory', 'userMessage', 'assistantResponse'}:
            return json.dumps({'operation': 'noop'})
    raise ValueError('Unsupported auxiliary workload')

def require(value, reason):
    net_require(value, reason)

def free_port():
    return allocate_ephemeral_port()

def http(url, body=None, token=TOKEN, *, computer_id=None):
    return http_response(url, body, token, computer_id=computer_id)[1]


def http_response(url, body=None, token=TOKEN, *, method=None, computer_id=None):
    return http_json_response(url, body=body, token=token, timeout=30.0, method=method, computer_id=computer_id)

def data(response):
    return api_data(response, 'Public API failed', use_error_field=True)

TERMINAL_EVENTS = ('turnCompleted', 'turnFailed', 'turnCancelled')

def tool_turn(session, node, content):
    return {'providerKind': 'kernel', 'sessionId': session, 'nodeId': node, 'userPermissionMode': 'fullAccess',
            'modelSelection': {'modelRef': {'provider': MODEL_PROVIDER, 'id': MODEL['id']}, 'reasoningEffort': None},
            'input': {'content': content}}

def agent_frames(response):
    for line in response:
        if line.startswith(b'data: '):
            event = json.loads(line[6:]).get('event', {})
            if event.get('type') == 'agent':
                yield event['data'], line

def turn_events(url, session, turn_id, *, timeout, token=TOKEN, strict=True, computer_id=None):
    headers = {'Authorization': 'Bearer ' + token} if token else {}
    if computer_id:
        headers['x-talos-computer'] = computer_id
    request = urllib.request.Request(url + f'/v1/sessions/{session}/events?limit=10000&turn_id={turn_id}', headers=headers)
    events = []
    with urllib.request.urlopen(request, timeout=timeout) as response:
        for event, _ in agent_frames(response):
            events.append(event)
            kind = event['payload']['type'] if strict else event.get('payload', {}).get('type')
            if kind in TERMINAL_EVENTS:
                break
    return events

def tool_results(events):
    return [event['payload']['data']['block']['content']['data'] for event in events
            if event['payload']['type'] == 'messageBlockCompleted'
            and event['payload']['data']['block']['content']['type'] == 'toolResult']

def wait(probe, description, seconds=45):
    return wait_for(probe, description, seconds=seconds, interval=0.2)

def find_elements(value):
    if isinstance(value, dict):
        if 'elements' in value and isinstance(value['elements'], list):
            return value['elements']
        for child in value.values():
            result = find_elements(child)
            if result:
                return result
    elif isinstance(value, list):
        for child in value:
            result = find_elements(child)
            if result:
                return result
    elif isinstance(value, str):
        for pos, char in enumerate(value):
            if char == '{':
                try:
                    result = find_elements(json.JSONDecoder().raw_decode(value[pos:])[0])
                    if result:
                        return result
                except ValueError:
                    pass
    return []

def has_download_receipt(value):
    """A link or page text is not evidence of a completed File API download."""
    if isinstance(value, dict):
        if any(isinstance(file, dict) and file.get('originalFilename') == 'report.csv'
               and file.get('fileId') for file in value.get('files', [])):
            return True
        return any(has_download_receipt(child) for child in value.values())
    if isinstance(value, list):
        return any(has_download_receipt(child) for child in value)
    if isinstance(value, str):
        try:
            return has_download_receipt(json.loads(value))
        except ValueError:
            return False
    return False

def tool_call(call_id, name, args):
    return {'role': 'assistant', 'tool_calls': [{'index': 0, 'id': call_id, 'type': 'function',
            'function': {'name': name, 'arguments': json.dumps(args)}}]}

class Fixture(JsonFixtureHandler):
    browser_page_url = 'http://127.0.0.1:18080/'
    protocol_version = 'HTTP/1.1'
    def reply(self, value, status=200):
        self.send_json(status, value, headers={'Access-Control-Allow-Origin': '*'})
    def do_GET(self):
        if self.path == '/v1/auth/config':
            return self.reply({'registration_enabled': True})
        if self.path == '/v1/me':
            user = ACCOUNTS.get(self.headers.get('Authorization', '').removeprefix('Bearer '))
            return self.reply(user if user else {'error': 'unauthenticated'}, 200 if user else 401)
        if self.path.startswith('/device'):
            return self.reply({'status':'approved','account':'secretless browser acceptance'})
        self.reply({'error': 'not_found'}, 404)
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        if self.path == '/v1/auth/device/start':
            session=str(uuid.uuid4());code=str(uuid.uuid4());device_logins[session]=code
            verification=f'http://127.0.0.1:{self.server.server_port}/device'
            return self.reply({'session_id':session,'device_code':code,'user_code':'BROWSER-TEST','verification_uri':verification,
                'verification_uri_complete':verification+'?session_id='+session,'expires_at_ms':int(time.time()*1000)+60000,'interval_ms':100})
        if self.path == '/v1/auth/device/poll':
            require(device_logins.get(request.get('session_id'))==request.get('device_code'),'Unknown fixture device login')
            return self.reply({'status':'approved','auth':{'access_token':TOKEN,'token_type':'Bearer','expires_at_ms':int(time.time()*1000)+3600000,
                'user':USER,'capabilities':{'is_admin':False,'role':'user','scopes':['talos:runtime']}}})
        if self.path == '/v1/auth/device/cancel':
            return self.reply({'status':'expired'})
        if self.path == '/v1/auth/logout':
            return self.reply({'success':True})
        if self.path == '/v1/auth/introspect':
            user = ACCOUNTS.get(request.get('token'))
            return self.reply({'active': user is not None, 'user': user, 'capabilities': None,
                'entitlement': {'can_use': True, 'plan': 'free', 'reason': None} if user else None, 'expires_at_ms': None})
        if self.path != '/v1/chat/completions':
            return self.reply({'error': 'not_found'}, 404)
        return self.chat_completion(request)

    def reply_completion(self, completion_id, message, finish='stop', *, created=None):
        for call in message.get('tool_calls', []):
            call.pop('index', None)
        self.reply({'id': completion_id, 'object': 'chat.completion', 'created': created or int(time.time()),
            'model': MODEL['id'], 'choices': [{'index': 0, 'message': message, 'finish_reason': finish}],
            'usage': {'prompt_tokens': 1, 'completion_tokens': 1, 'total_tokens': 2}})

    def stream_completion(self, completion_id, deltas, finish='stop', *, created=None, flush=True):
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Connection', 'close')
        self.end_headers()
        for delta in chain(deltas, ({},)):
            chunk = {'id': completion_id, 'object': 'chat.completion.chunk', 'created': created or int(time.time()),
                     'model': MODEL['id'], 'choices': [{'index': 0, 'delta': delta, 'finish_reason': None if delta else finish}]}
            self.wfile.write(('data: ' + json.dumps(chunk) + '\n\n').encode())
        self.wfile.write(b'data: [DONE]\n\n')
        if flush:
            self.wfile.flush()
        self.close_connection = True

    def chat_completion(self, request):
        names = [t['function']['name'] for t in request.get('tools', [])]
        if not names:
            try:
                content = auxiliary_response(request)
            except (ValueError, KeyError, TypeError):
                return self.reply({'error': {'message': 'Unsupported auxiliary workload', 'type': 'invalid_request_error'}}, 400)
            return self.reply_completion('chat_auxiliary', {'role': 'assistant', 'content': content})
        tools = [m for m in request['messages'] if m['role'] == 'tool']
        step = sum(call.get('function',{}).get('name','').lower() != 'toolsearch'
                   for message in request['messages'] for call in message.get('tool_calls',[]))
        name, args = None, {}
        file_match=re.search(r'BROWSER_UPLOAD_FILE_ID=([a-zA-Z0-9_-]+)',json.dumps(request['messages']))
        sequence = ['browser_navigate', 'browser_state', 'browser_fill', 'browser_state', 'browser_click', 'browser_state', 'browser_screenshot']
        if 'BROWSER_KEEP_HOME' in json.dumps(request['messages']):
            sequence.insert(0, 'browser_tab')
        if file_match:
            sequence += ['browser_state','browser_upload','browser_upload','browser_state','browser_click','browser_download']
            # Browser downloads complete asynchronously. Keep using the real MCP
            # collection tool until it returns a persisted file, with a hard bound.
            if step >= len(sequence) and not any(has_download_receipt(tool['content']) for tool in tools):
                require(step < len(sequence) + 50, 'Completed browser download was not persisted')
                sequence += ['browser_download'] * (step - len(sequence) + 1)
                time.sleep(.05)
        if not any('browser_navigate' in n for n in names):
            name = next((n for n in names if n.lower() == 'toolsearch'), None)
            args = {'query': 'browser', 'limit': 10}
        else:
            if step < len(sequence):
                suffix = sequence[step]
                if before_action := getattr(self.server, 'before_browser_action', None):
                    before_action(suffix)
                name = next((n for n in names if n.endswith(suffix)), None)
                if suffix == 'browser_navigate':
                    args = {'url': self.browser_page_url}
                elif suffix == 'browser_tab':
                    args = {'action': 'open', 'url': 'about:blank'}
                elif suffix in ('browser_fill', 'browser_click', 'browser_upload'):
                    elements=next((found for item in reversed(tools) if (found:=find_elements(item['content']))),[])
                    tag = 'input' if suffix in ('browser_fill','browser_upload') else ('a' if file_match and step>sequence.index('browser_upload') else 'button')
                    chosen = next((e for e in elements if e['tag'] == tag and (suffix!='browser_upload' or e.get('attributes',{}).get('type')=='file')), None)
                    require(chosen, 'State did not expose fixture ' + tag)
                    args = {'element': chosen['element']}
                    if suffix == 'browser_fill':
                        args['text'] = 'Computer'
                    elif suffix == 'browser_upload':
                        args['fileId']='not-attached-to-this-turn' if step==sequence.index('browser_upload') else file_match.group(1)
        if step < len(sequence):
            require(name, 'Requested browser tool absent; catalog=' + repr(names))
            calls.append('ToolSearch' if name.lower() == 'toolsearch' else name)
            print('MODEL_STEP', len(calls), name, flush=True)
            delta = tool_call('call_' + uuid.uuid4().hex, name, args)
            finish = 'tool_calls'
        else:
            require(any('Hello Computer' in str(m['content']) for m in tools), 'Fixture mutation was not observed by actual MCP state')
            if 'BROWSER_VERIFY_COOKIE' in json.dumps(request['messages']):
                require(any('acceptance=retained' in str(m['content']) for m in tools),'Profile cookie was not retained after replacement')
            if file_match:
                require(any(has_download_receipt(m['content']) for m in tools),'Completed browser download was not persisted')
                (REPORT/'file-tool-model-replies.json').write_text(json.dumps(tools[sequence.index('browser_upload')-1:],indent=2))
                require(any('permission_rejection' in str(m['content']) for m in tools),'Unauthorized attachment was not rejected')
                require(any('browser-upload.png' in str(m['content']) for m in tools),'Authorized attachment did not reach the browser')
            delta, finish = {'role': 'assistant', 'content': 'BROWSER_COMPUTER_ACCEPTANCE_OK'}, 'stop'
        if request.get('stream'):
            return self.stream_completion('chat_fixture', [delta], finish)
        self.reply_completion('chat_fixture', delta, finish)

def config(home, http_port, mock_port):
    import yaml
    document = yaml.safe_load((ROOT / 'conf/talos-dev.yaml').read_text())
    return configure(document, home, http_port, mock_port)

def configure(document, home, http_port, mock_port):
    """Bind an already decoded public profile to the local deterministic model."""
    document = copy.deepcopy(document)
    document['gateway'].update(port=http_port, host='127.0.0.1', auth=True)
    document['cloud'].update(api_base_url=f'http://127.0.0.1:{mock_port}', web_base_url=f'http://127.0.0.1:{mock_port}')
    document['llm'].update(provider=MODEL_PROVIDER, model=MODEL['id'])
    for key, provider in document['llm'].items():
        if isinstance(provider, dict) and 'models' in provider:
            provider.update(models=[], api_key=None)
    document['llm']['custom_providers'] = {MODEL_PROVIDER: {
        'name': 'Browser fixture', 'models': [MODEL], 'api_key': 'fixture',
        'base_url': f'http://127.0.0.1:{mock_port}/v1', 'protocol': 'chat',
    }}
    document['agent']['inner_model'] = {'provider': MODEL_PROVIDER, 'id': MODEL['id']}
    document['agent']['kernel']['plugins'].update(sources=[], roots=[])
    home.mkdir(parents=True, exist_ok=True)
    (home / '.env').write_text('')
    return document

def browser_task(url,node,attachment,label,verify_cookie=False):
    calls.clear()
    session = 'sess_browser_' + uuid.uuid4().hex
    text = 'BROWSER_COMPUTER_ACCEPTANCE BROWSER_KEEP_HOME ' + ('BROWSER_VERIFY_COOKIE ' if verify_cookie else '')
    content = [{'type': 'text', 'text': text + 'BROWSER_UPLOAD_FILE_ID=' + attachment}, {'type': 'file', 'fileId': attachment}]
    ack = data(http(url + '/v1/turns/start', tool_turn(session, node, content), computer_id=node))
    events = turn_events(url, session, ack['turnId'], timeout=150, strict=False, computer_id=node)
    (REPORT / (label+'-events.json')).write_text(json.dumps(events))
    require(events and events[-1]['payload']['type'] == 'turnCompleted', 'Turn did not complete: ' + str(events[-1]['payload'] if events else 'no events'))
    # Execution termination and derived product metadata have separate owners.
    def generated_title():
        current = data(http(url + '/v1/sessions/' + session, computer_id=node))['session']
        return current if current['title'] == SESSION_TITLE else None
    completed = wait(generated_title, 'Generated product Session title')
    listed = data(http(url + '/v1/sessions', computer_id=node))['sessions']
    require(completed['title'] == SESSION_TITLE, 'Completed Session detail has an invalid generated title')
    require(any(item['id'] == session and item['title'] == SESSION_TITLE for item in listed),
            'Completed Session list does not expose its generated title')
    require('BROWSER_COMPUTER_ACCEPTANCE_OK' in json.dumps(events), 'Fixture did not finish the browser task')
    require(len(calls) >= 7, 'Browser task skipped actions')
    results = tool_results(events)
    require(len(results)>=14 and all(result['toolName'].endswith('browser_download') for result in results[14:]),
            'A real browser tool was skipped or an unexpected action was repeated')
    require(sum(result['isError'] for result in results)==1,'Expected only the forged attachment rejection')
    from home import is_home_url
    opened = next(c['value'] for c in results[0]['content'] if c['type']=='json' and 'targetId' in c.get('value',{}))
    first_state = next(c['value'] for c in results[2]['content'] if c['type']=='json' and 'tabs' in c.get('value',{}))
    require(opened['url']=='about:blank' and first_state['targetId']==opened['targetId'],
            'Browser task did not navigate its newly opened tab')
    require(any(is_home_url(tab['url']) and tab['tabId']!=opened['targetId'] for tab in first_state['tabs']),
            'Browser Use closed the packaged background homepage')
    images = [c for result in results for c in result['content'] if c['type'] == 'image']
    require(len(images) == 1 and images[0].get('fileId'), 'Screenshot did not use the original file callback')
    file_id = images[0]['fileId']
    image = data(http(url + '/v1/files/' + file_id, computer_id=node))
    require(image['file']['mimeType'] == 'image/png', 'Stored screenshot MIME mismatch')
    content = data(http(url + '/v1/files/' + file_id + '/content', computer_id=node))
    png = base64.b64decode(content['dataBase64'], validate=True)
    require(png.startswith(b'\x89PNG\r\n\x1a\n'), 'Screenshot public download is not PNG')
    (REPORT / (label+'-screenshot.png')).write_bytes(png)
    require('data:image' not in json.dumps(events) and 'base64' not in json.dumps(events), 'Timeline persisted inline image bytes')
    return session,events,results

def remote_cli_environment(document, node, container):
    home=RUN/('desktop-media-'+uuid.uuid4().hex[:8]);home.mkdir()
    # A cold client discovers remote products through Server APIs, without copying data.
    desktop=copy.deepcopy(document);desktop['agent_node']={}
    (home/'conf').mkdir();conf=home/'conf/talos.yaml';conf.write_text(json.dumps(desktop))
    (home/'auth').mkdir();(home/'auth/cloud-session.json').write_text(json.dumps({'schema_version':2,'cloud_api_base_url':desktop['cloud']['api_base_url'],'access_token':TOKEN,'token_type':'Bearer','expires_at_ms':int(time.time()*1000)+3600000,'last_used_at_ms':int(time.time()*1000),'user':USER}))
    (home/'auth/cloud-session.json').chmod(0o600)
    env={key:os.environ[key] for key in ('PATH','TMPDIR','DISPLAY','XAUTHORITY','XDG_RUNTIME_DIR') if key in os.environ}
    env.update(HOME=str(home),TALOS_HOME=str(home),TALOS_CONFIG=str(conf),TALOS_RESOURCE_DIR=str(ROOT),TALOS_APP_SERVER_BIN=os.environ.get('TALOS_E2E_APP_SERVER_BIN',str(ROOT/'talos-rs/target/debug/app-server')),TALOS_E2E_REMOTE_NODE=node,TALOS_SCENARIO_REPORT_DIR=str(REPORT),TALOS_E2E_CLI_BIN=os.environ['TALOS_E2E_CLI_BIN'])
    env['TALOS_E2E_COMPUTER_CONTAINER']=container
    return env

def native_media(document,node,container):
    env = remote_cli_environment(document, node, container)
    electron=ROOT/'talos-app/desktop/node_modules/electron/dist/Electron.app/Contents/MacOS/Electron'
    if not electron.exists():electron=ROOT/'talos-app/desktop/node_modules/electron/dist/electron'
    with (REPORT/'native-docker-media.log').open('wb') as log:
        subprocess.run([str(electron), *MACOS_BROWSER_FLAGS, str(Path(os.environ['TALOS_E2E_NATIVE_ROOT'])/'media-dist')],env=env,stdout=log,stderr=log,timeout=100,check=True)
    require('NATIVE_DOCKER_MEDIA_ACCEPTANCE_PASS' in (REPORT/'native-docker-media.log').read_text(),'Desktop viewer exited without completing acceptance')
    return env

def official_delivery(container):
    script = """import json,hashlib,importlib.metadata
from pathlib import Path
root=Path('/home/talos/.talos')
records=json.loads((root/'plugins/plugin-installs.json').read_text())['installs']
installed=[row for row in records if row['name']=='talos_browser']
assert len(installed)==1,installed
source=json.loads(Path('/opt/talos/plugins/apilots-mcps/source.json').read_text())
assert installed[0]['source']['commit']==source['commit'],installed
metadata=json.loads(Path('/opt/talos/browser/environment.json').read_text())
lock=Path(installed[0]['installed_path'])/'requirements.lock'
assert hashlib.sha256(lock.read_bytes()).hexdigest()==metadata['lockSha256']
assert importlib.metadata.version('browser-use')==metadata['browserUseVersion']
assert not list((root/'browser/environments').glob('**/venv_*')), 'Matching image unnecessarily installed Python dependencies'
print(json.dumps({'commit':source['commit'],'lockSha256':metadata['lockSha256'],'browserUseVersion':metadata['browserUseVersion'],'preinstallationReused':True,'installId':installed[0]['id']}))
"""
    result=json.loads(subprocess.check_output(['docker','exec',container,'/opt/talos/browser/venv/bin/python','-c',script],text=True))
    expected=json.loads((ROOT/'build/plugins/official-mcp.json').read_text())
    require(result['commit']==expected['commit'],'Container did not use the pinned official source')
    return result

def run(plugin_packages_only=False, desktop_failure=False):
    import yaml
    mock = ThreadingHTTPServer(('0.0.0.0', 0), Fixture)
    print('FIXTURE_PORT', mock.server_port, flush=True)
    threading.Thread(target=mock.serve_forever, daemon=True).start()
    http_port = free_port()
    ingress = f'https://127.0.0.1:{free_port()}'
    home = RUN / ('connections-' + uuid.uuid4().hex[:8])
    cert, key = RUN / 'tls.crt', RUN / 'tls.key'
    create_test_server_certificate(cert, key, "host.docker.internal", "DNS:host.docker.internal,IP:127.0.0.1")
    tls_proxy = TlsTcpProxy(cert, key, http_port, host='0.0.0.0', port=0)
    document = config(home, http_port, mock.server_port)
    document['cloud'].update(agent_base_url=ingress, agent_trusted_ca_file=str(cert))
    document['agent_node'] = {'runner': None}
    conf = home / 'talos.yaml'
    conf.write_text(yaml.safe_dump(document, sort_keys=False))
    env = {k: os.environ[k] for k in ('PATH', 'TMPDIR', 'SYSTEMROOT') if k in os.environ}
    env.update(HOME=str(home), TALOS_HOME=str(home), TALOS_CONFIG=str(conf), TALOS_RESOURCE_DIR=str(ROOT))
    env['TALOS_WEBUI_DIR']=os.environ.get('TALOS_WEBUI_DIR',str(ROOT/'talos-app/web/dist'))
    log = (REPORT / 'task-connections.log').open('wb')
    server = subprocess.Popen([str(CONNECTIONS)], env=env, stdout=log, stderr=log)
    name = 'talos-browser-task-' + uuid.uuid4().hex[:8]
    volume = name + '-home'
    ingress_stack = ExitStack()
    ingress_stack.callback(tls_proxy.close)
    try:
        url = f'http://127.0.0.1:{http_port}'
        print('SERVER_PORT', http_port, 'TLS_PORT', tls_proxy.port, flush=True)
        wait(lambda: http(url + '/health'), 'talos-connections startup')
        start_ingress(ingress_stack, RUN, ingress, url, None, cert, key)
        # Restore both real account contexts once before business/ownership checks.
        for token, user in ACCOUNTS.items():
            restored = data(http(url + '/v1/user', token=token))
            require(restored['user']['user_id'] == user['user_id'], 'Account restoration identity mismatch')
        created = data(http(url + '/v1/computers', {'displayName': 'Browser acceptance', 'credentialExpiresAt': int(time.time()) + 3600}))
        node = created['node']['nodeId']
        node_cfg = config(RUN / 'computer-fixture', http_port, mock.server_port)
        node_cfg['cloud'].update(api_base_url=f'http://host.docker.internal:{mock.server_port}',
            agent_base_url=f'https://host.docker.internal:{tls_proxy.port}', agent_trusted_ca_file='/home/talos/.talos/conf/tls.crt')
        node_cfg['llm']['custom_providers'][MODEL_PROVIDER]['base_url'] = f'http://host.docker.internal:{mock.server_port}/v1'
        node_cfg['agent_node'] = {'runner': {'transport': 'outbound', 'node_id': node,
            'connections_endpoint': f'https://host.docker.internal:{tls_proxy.port}',
            'credential_file': '/home/talos/.talos/conf/node.credential', 'trusted_ca_file': '/home/talos/.talos/conf/tls.crt'}}
        fixture = RUN / 'computer-fixture'
        (fixture / 'talos.yaml').write_text(yaml.safe_dump(node_cfg, sort_keys=False))
        (fixture / 'node.credential').write_text(created['credential']['token'])
        (fixture / 'node.credential').chmod(0o600)
        (fixture / 'tls.crt').write_bytes(cert.read_bytes())
        (fixture / 'website.py').write_text('''from http.server import BaseHTTPRequestHandler,HTTPServer
class H(BaseHTTPRequestHandler):
 def do_GET(self):
  if self.path=='/report.csv':
   self.send_response(200);self.send_header('Content-Type','text/csv');self.send_header('Content-Disposition','attachment; filename=\"report.csv\"');self.end_headers();self.wfile.write(b'name,value\\ncomputer,1\\n');return
  b=b"""<title>Computer fixture</title><input name="name"><button onclick="document.querySelector('p').textContent='Hello '+document.querySelector('input').value;document.cookie='acceptance=retained;max-age=3600'">Submit</button><p>Ready</p><output id="cookie"></output><script>document.querySelector('#cookie').textContent=document.cookie</script><input id="upload" type="file" onchange="document.querySelector('#uploaded').textContent=this.files[0].name"><p id="uploaded"></p><a href="/report.csv">Download</a>"""
  self.send_response(200);self.send_header('Content-Length',str(len(b)));self.end_headers();self.wfile.write(b)
 def log_message(self,*a): pass
HTTPServer(('127.0.0.1',18080),H).serve_forever()
''')
        docker_create('volume', volume, [])
        subprocess.run(['docker', 'run', *container_args(name+'-init'), '--rm', '--user', '0', '-v', volume + ':/home/talos/.talos', '-v', str(fixture) + ':/fixture:ro',
            IMAGE, '/bin/bash', '-ec', 'mkdir -p /home/talos/.talos/conf; cp /fixture/* /home/talos/.talos/conf/; chown -R 10001:10001 /home/talos/.talos; chmod 700 /home/talos/.talos; chmod 600 /home/talos/.talos/conf/node.credential'], check=True, capture_output=True)
        node_command=['docker', 'run', '-d', *container_args(name), '--add-host','host.docker.internal:host-gateway', '--shm-size=1g', '--security-opt', 'no-new-privileges:true', '--security-opt',
            'seccomp=' + str(ROOT / 'deploy/docker/talos-server/chromium-seccomp.json'), '-v', volume + ':/home/talos/.talos',
            '-e', 'TALOS_CONFIG=/home/talos/.talos/conf/talos.yaml', IMAGE, '/bin/bash', '-ec',
            'python3 /home/talos/.talos/conf/website.py & exec /opt/talos/bin/talos-server']
        subprocess.run(node_command,check=True,capture_output=True)
        wait(lambda: data(http(url + '/v1/computers/' + node)).get('available'), 'Outbound Computer registration')
        if desktop_failure:
            from desktop_without_chromium import desktop_without_chromium
            desktop_without_chromium(url, node, name, http, data, wait, REPORT)
            return
        if plugin_packages_only:
            from plugin_cli import remote_packages
            remote_packages(node, name, remote_cli_environment(document, node, name), REPORT)
            return
        snapshot = data(http(url + '/v1/browser', {'nodeId': node, 'operation': {'kind': 'read'}}, computer_id=node))
        require(snapshot['host'] == 'docker' and snapshot['enabled'], 'Wrong canonical browser capability')
        delivery=official_delivery(name)
        from home import desktop_home
        desktop_home(url,node,name,http,data,wait,REPORT)
        png=base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+a5n8AAAAASUVORK5CYII=')
        boundary='talos-browser-'+uuid.uuid4().hex
        metadata=json.dumps({'filename':'browser-upload.png','scope':{'type':'personal'},'tags':[],'metadata':{}})
        body=('--'+boundary+'\r\nContent-Disposition: form-data; name="metadata"\r\nContent-Type: application/json\r\n\r\n'+metadata+'\r\n--'+boundary+'\r\nContent-Disposition: form-data; name="file"; filename="browser-upload.png"\r\nContent-Type: image/png\r\n\r\n').encode()+png+('\r\n--'+boundary+'--\r\n').encode()
        upload_request=urllib.request.Request(url+'/v1/files',data=body,headers={'Authorization':'Bearer '+TOKEN,'x-talos-computer':node,'Content-Type':'multipart/form-data; boundary='+boundary})
        with urllib.request.urlopen(upload_request,timeout=10) as response:attachment=data(json.load(response))['file']['fileId']
        session,events,results=browser_task(url,node,attachment,'task')
        inspected = json.loads(subprocess.check_output(['docker', 'inspect', name]))[0]
        require(not inspected['HostConfig']['PortBindings'], 'Container unexpectedly published a port')
        listeners = subprocess.check_output(['docker', 'exec', name, 'cat', '/proc/net/tcp', '/proc/net/tcp6']).decode()
        (REPORT / 'task-private-listeners.txt').write_text(listeners)
        entries = [line.split()[1] for line in listeners.splitlines() if len(line.split()) > 3 and line.split()[3] == '0A']
        require(all(entry.split(':')[0] in ('0100007F', '00000000000000000000000001000000') for entry in entries), 'Container opened a non-loopback TCP listener')
        print('PASS real outbound Docker Computer / trusted ToolContext / built-in MCP / browser actions / screenshot / authorized files', flush=True)
        from media import media,pressure_and_expiry
        media(url,node,name,http,data,wait,REPORT)
        if os.environ.get('TALOS_E2E_NATIVE_MEDIA')=='1':
            desktop_env = native_media(document,node,name)
            from plugin_cli import remote_cli
            remote_cli(url,node,name,desktop_env,http,data,REPORT)
            browser_task(url,node,attachment,'desktop-resumed-task')
        pressure_and_expiry(url,node,http,data,wait,REPORT)
        before=data(http(url+'/v1/browser',{'nodeId':node,'operation':{'kind':'read'}},computer_id=node))
        data(http(url+'/v1/browser',{'nodeId':node,'operation':{'kind':'pause','expectedRevision':before['control']['revision']}},computer_id=node))
        subprocess.run(['docker','stop','--time','15',name],check=True,capture_output=True)
        stopped=json.loads(subprocess.check_output(['docker','inspect',name]))[0]
        require(stopped['State']['ExitCode']==0,'Container did not stop cleanly on SIGTERM')
        subprocess.run(['docker','rm',name],check=True,capture_output=True)
        subprocess.run(node_command,check=True,capture_output=True)
        def browser_generation(previous_generation):
            response = http(url + '/v1/browser', {'nodeId': node, 'operation': {'kind': 'read'}}, computer_id=node)
            if response.get('error', {}).get('code') == 'serviceUnavailable':
                return None
            value = data(response)
            return value if value['control']['generation'] != previous_generation else None

        def resume_if_suspended(snapshot):
            if snapshot['control']['owner']['kind'] == 'suspended':
                data(http(url + '/v1/browser', {'nodeId': node, 'operation': {'kind': 'resume', 'expectedRevision': snapshot['control']['revision']}}, computer_id=node))

        def ready_browser(previous_generation):
            value = browser_generation(previous_generation)
            return value if value and value['targets'][0]['readiness']['status'] in ('stopped', 'ready') else None

        after = wait(lambda: browser_generation(before['control']['generation']), 'Replacement Computer registration')
        require(after['control']['owner']['kind'] == 'suspended', 'Replacement lost persisted manual pause')
        resume_if_suspended(after)
        browser_task(url,node,attachment,'replacement-task',verify_cookie=True)
        require(official_delivery(name)==delivery,'Replacement changed its official install or prepared another environment')
        # Exercise the original remote Plugin update and preserve the bound environment.
        data(http(url+'/v1/plugin/update',{'nodeId':node,'install_id':delivery['installId'],
            'expected_source_commit':delivery['commit'],'conflict_policy':'reject_local_changes'},computer_id=node))
        require(official_delivery(name)==delivery,'An unchanged dependency update reinstalled its environment')
        data(http(url+'/v1/plugin/disable',{'nodeId':node,'install_id':delivery['installId']},computer_id=node))
        disabled_generation=data(http(url+'/v1/browser',{'nodeId':node,'operation':{'kind':'read'}},computer_id=node))['control']['generation']
        subprocess.run(['docker','restart','--time','15',name],check=True,capture_output=True)
        disabled = wait(lambda: browser_generation(disabled_generation), 'Disabled Computer restart')
        require(not disabled['enabled'],'Container restart enabled a disabled Plugin')
        require(official_delivery(name)==delivery,'Disabled restart changed its official installation')
        data(http(url+'/v1/plugin/enable',{'nodeId':node,'install_id':delivery['installId']},computer_id=node))
        (REPORT/'official-plugin-delivery.json').write_text(json.dumps({**delivery,'unchangedUpdateReused':True,'disabledRestartPreserved':True},indent=2))
        # In this disposable container only, invalidate image metadata to require an online repair.
        repair_generation=data(http(url+'/v1/browser',{'nodeId':node,'operation':{'kind':'read'}},computer_id=node))['control']['generation']
        subprocess.run(['docker','exec','--user','0',name,'rm','/opt/talos/browser/environment.json'],check=True,capture_output=True)
        subprocess.run(['docker','restart','--time','15',name],check=True,capture_output=True)
        wait(lambda: browser_generation(repair_generation), 'Computer available during dependency repair', seconds=45)
        repaired_snapshot = wait(lambda: ready_browser(repair_generation), 'Online exact-lock Browser environment repair', seconds=360)
        # Registration loss preserves manual hold; resuming remains an explicit user action.
        resume_if_suspended(repaired_snapshot)
        probe="""import json,subprocess,hashlib
from pathlib import Path
root=Path('/home/talos/.talos')
locks=list((root/'browser/environments').glob('*/environment.json'))
assert len(locks)==1,locks
metadata=json.loads(locks[0].read_text())
manifest=json.loads((root/'plugins/plugin-installs.json').read_text())['installs']
install=next(row for row in manifest if row['name']=='talos_browser')
lock=Path(install['installed_path'])/'requirements.lock'
assert hashlib.sha256(lock.read_bytes()).hexdigest()==metadata['lockSha256']
version=subprocess.check_output([metadata['python'],'-I','-c',"import importlib.metadata;print(importlib.metadata.version('browser-use'))"],text=True).strip()
assert version==metadata['browserUseVersion']
print(json.dumps({'lockSha256':metadata['lockSha256'],'browserUseVersion':version,'python':metadata['python'],'runtimeEnvironmentPrepared':True,'computerAvailableDuringRepair':True}))
"""
        repair=json.loads(subprocess.check_output(['docker','exec',name,'python3','-c',probe],text=True))
        require(repair['lockSha256']==delivery['lockSha256'],'Online repair used a different dependency lock')
        browser_task(url,node,attachment,'repaired-task',verify_cookie=True)
        (REPORT/'online-browser-repair.json').write_text(json.dumps(repair,indent=2))
        print('PASS online exact-version/hash repair and real Browser task using the prepared environment',flush=True)
        # Keep Talos Connections reachable through its hosts entry, but make package DNS unavailable.
        cached_generation=data(http(url+'/v1/browser',{'nodeId':node,'operation':{'kind':'read'}},computer_id=node))['control']['generation']
        subprocess.run(['docker','stop','--time','15',name],check=True,capture_output=True)
        subprocess.run(['docker','rm',name],check=True,capture_output=True)
        offline_command=node_command.copy()
        offline_command.insert(offline_command.index(IMAGE),'--dns=127.0.0.1')
        offline_command[-1]='while test -f /opt/talos/browser/environment.json; do sleep 0.1; done; '+offline_command[-1]
        subprocess.run(offline_command,check=True,capture_output=True)
        subprocess.run(['docker','exec','--user','0',name,'rm','/opt/talos/browser/environment.json'],check=True,capture_output=True)
        cached_snapshot = wait(lambda: ready_browser(cached_generation), 'Prepared Browser cache without package DNS', seconds=45)
        dns_probe="import socket\ntry: socket.getaddrinfo('pypi.org',443)\nexcept socket.gaierror: print('unavailable')"
        require(subprocess.check_output(['docker','exec',name,'python3','-c',dns_probe],text=True,timeout=15).strip()=='unavailable','Package DNS was not actually disabled')
        cached=json.loads(subprocess.check_output(['docker','exec',name,'python3','-c',probe],text=True))
        require(cached['python']==repair['python'],'Cache restart prepared another environment')
        resume_if_suspended(cached_snapshot)
        browser_task(url,node,attachment,'cached-task',verify_cookie=True)
        (REPORT/'offline-browser-cache.json').write_text(json.dumps({**cached,'packageDnsUnavailable':True,'sameEnvironmentReused':True},indent=2))
        print('PASS prepared environment reused with package DNS disabled and another real Browser task',flush=True)
        (REPORT/'profile-replacement-acceptance.json').write_text(json.dumps({'status':'passed','newGeneration':True,'pausePersisted':True,'cookieRetained':True,'cleanSigterm':True}))
        print('PASS clean SIGTERM, protected-home replacement, persisted pause and browser profile cookie',flush=True)
        print('CONTAINER', name, 'VOLUME', volume, flush=True)
        review_seconds=int(os.environ.get('TALOS_BROWSER_UI_REVIEW_SECONDS','0'))
        if review_seconds:
            print('UI_REVIEW',url+'/sessions/'+session,flush=True)
            time.sleep(review_seconds)
    finally:
        ingress_stack.close()
        with (REPORT / 'task-computer.log').open('wb') as container_log:
            subprocess.run(['docker', 'logs', name], stdout=container_log, stderr=container_log)
        subprocess.run(['docker', 'rm', '-f', name], capture_output=True)
        subprocess.run(['docker', 'volume', 'rm', volume], capture_output=True)
        stop_processes([server], grace=15, sig=signal.SIGINT, kill_timeout=5)
        log.close(); mock.shutdown(); mock.server_close()



def start_ingress(stack, directory, ingress, web, rpc_port, cert, key):
    caddy_config = write_ingress_caddyfile(
        directory, ingress, web, rpc_port, cert, key, bind_loopback=True,
    )
    log = stack.enter_context((REPORT / 'ingress.log').open('wb'))
    caddy = subprocess.Popen(
        [os.environ.get('TALOS_E2E_CADDY_BIN', 'caddy'), 'run', '--config', str(caddy_config)],
        stdout=log, stderr=subprocess.STDOUT, env=caddy_env(directory),
    )
    stack.callback(stop, caddy)


def stop(process):
    stop_processes([process], grace=10, kill_timeout=5)



if __name__ == '__main__':
    run(plugin_packages_only=sys.argv[1:] == ['--plugin-packages-only'],
        desktop_failure=sys.argv[1:] == ['--desktop-without-chromium'])
