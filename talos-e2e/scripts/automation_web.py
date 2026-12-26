"""Real authenticated Web automation against shared Auth and secretless model fixtures."""
import json
import base64
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request
import uuid
from urllib.parse import parse_qs, urlsplit

import yaml
from playwright.sync_api import expect, sync_playwright

from automation_model_fixture import assert_selection, prepare
from e2e_net import allocate_ephemeral_port as free_port, api_data, http_json_response, start_http_server, wait_for as _wait_for
from lifecycle import stop_processes
from session_pinning import verify_session_pinning
from automation_observation import definition as node_definition, events as execution_events, node_database

ROOT = Path(__file__).resolve().parents[2]
REPORT = Path(os.environ['TALOS_SCENARIO_REPORT_DIR'])
sys.path.insert(0, str(Path(__file__).resolve().parent / 'computer_workspace'))
from deletion_auth_fixture import Handler as ContractAuthHandler, TOKENS, USERS

AUTH_TOKEN = 'e2e-automation-admin'


def http(url, body=None, token=None, timeout=30, *, method=None):
    return http_json_response(url, body, token=token, timeout=timeout, method=method)[1]


def data(response):
    return api_data(response, 'HTTP API failed')


def wait_for_enrolled_computer(read_local_id, description):
    def enrolled_id():
        node_id = read_local_id()
        return node_id if node_id and node_id != 'local' else None

    node_id = wait_for(enrolled_id, description)
    assert str(uuid.UUID(node_id)) == node_id, f'{description} returned non-canonical UUID: {node_id}'
    return node_id


def wait_for(probe, description, seconds=40):
    return _wait_for(probe, description, seconds=seconds, interval=0.1, error_types=())


def definition(database, mode, marker):
    return node_definition(node_database(Path(database).parent.parent), mode, marker)


def user_inputs(database, session):
    return [row['payload']['data'] for row in execution_events(node_database(Path(database).parent.parent), session)
            if row['payload']['type'] == 'messageCompleted' and row['payload']['data']['role'] == 'user']


def assert_input(contents, mode, entry, prompt):
    if entry == 'prompt':
        assert contents == [{'type': 'text', 'text': prompt}], contents
    else:
        assert_selection(contents, mode, prompt)


def home_retry(page, origin, database, fixture, project, computer_id):
    page.goto(origin)
    assert page.evaluate('!isSecureContext && typeof crypto.randomUUID === "undefined"')
    prompt = 'AUTO_CASE=pending_' + uuid.uuid4().hex + ' Check report progress every 1 minute'
    marker = prompt.split()[0].removeprefix('AUTO_CASE=')
    composer = page.get_by_role('textbox', name='Ask anything. Press / for commands and skills.')
    page.get_by_role('button', name='Work in a project', exact=True).click()
    page.get_by_role('button', name=f"{project['name']} {project['directory']}", exact=True).click()
    picker = page.get_by_role('button', name=re.compile('^automation-controlled ·'))
    picker.click()
    page.get_by_role('button', name=re.compile('^Select model:')).click()
    page.get_by_role('button', name=re.compile('^Change Provider:')).click()
    page.get_by_role('button', name='Alternate controlled', exact=True).click()
    page.get_by_role('button', name='automation-controlled', exact=True).click()
    page.keyboard.press('Escape')
    document = fixture.parent / 'report.png'
    document.write_bytes(base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII='))
    second_document = fixture.parent / 'chart.png'
    second_document.write_bytes(document.read_bytes())
    page.locator('input[type=file]').set_input_files([str(document), str(second_document)])
    expect(page.get_by_role('button', name='Remove report.png', exact=True)).to_be_visible()
    expect(page.get_by_role('button', name='Remove chart.png', exact=True)).to_be_visible()
    page.get_by_role('button', name='Default · Full access', exact=True).click()
    page.get_by_role('button', name=re.compile('^Ask for approval')).click()
    page.get_by_role('button', name='Add', exact=True).click()
    page.get_by_role('button', name='Loop', exact=True).click()
    composer.fill(prompt)
    submissions = []

    def admit(route):
        # Playwright's request helper runs outside Chromium's hostname resolver.
        response = route.fetch(url=route.request.url.replace('talos-http.test', '127.0.0.1', 1))
        assert response.ok, response.text()
        submissions.append((route.request.headers['idempotency-key'], route.request.post_data_json, response.json()))
        if len(submissions) == 1:
            route.abort('failed')
        else:
            route.fulfill(response=response)

    metadata_pattern = None
    metadata_available = False

    def metadata(route):
        route.continue_() if metadata_available else route.abort('failed')

    page.route('**/v1/turns/start', admit)
    try:
        page.get_by_role('button', name='Send', exact=True).click()
        expect(page.get_by_role('alert')).to_be_visible()
        assert len(submissions) == 1
        original = submissions[0][1]
        assert original['userPermissionMode'] == 'askForApproval'
        assert original['modelSelection']['modelRef']['provider'] == 'automation-fixture-alt'
        assert original['projectId'] and [item['type'] for item in original['input']['content']] == ['skillSelection', 'text', 'file', 'file']
        unavailable_id = original['input']['content'][-1]['fileId']
        metadata_pattern = '**/v1/files/' + unavailable_id + '*'
        page.route(metadata_pattern, metadata)
        page.goto(origin + '/settings/general')
        page.get_by_role('link', name='New chat', exact=True).click()
        expect(composer).to_have_value(prompt)
        expect(page.get_by_role('button', name='Ask for approval', exact=True)).to_be_visible()
        expect(page.get_by_role('button', name=f"{project['name']} · {project['directory']}", exact=True)).to_be_visible()
        expect(page.get_by_test_id('automation-mode-chip')).to_contain_text('Loop')
        expect(page.get_by_role('button', name='Remove report.png', exact=True)).to_be_visible()
        retry_metadata = page.get_by_role('button', name='Retry now ' + unavailable_id, exact=True)
        expect(retry_metadata).to_be_visible()
        expect(page.get_by_role('button', name='Remove ' + unavailable_id, exact=True)).to_be_visible()
        expect(page.get_by_role('button', name='Send', exact=True)).to_be_enabled()
        page.screenshot(path=str(REPORT / 'home-partial-file-metadata.png'), full_page=True)
        metadata_available = True
        retry_metadata.click()
        expect(page.get_by_role('button', name='Remove chart.png', exact=True)).to_be_visible()
        picker.click()
        expect(page.get_by_role('button', name=re.compile('^Select model:.*, Provider: Alternate controlled$'))).to_be_visible()
        page.screenshot(path=str(REPORT / 'home-http-restored-options.png'), full_page=True)
        page.keyboard.press('Escape')
        page.get_by_role('button', name='Send', exact=True).click()
        session_path = '/sessions/' + submissions[0][1]['sessionId']
        page.wait_for_url(lambda url: urlsplit(str(url)).path == session_path)
        assert parse_qs(urlsplit(page.url).query).get('computerId') == [computer_id]
        assert len(submissions) == 2 and submissions[0] == submissions[1], submissions

        def read_session(path):
            # The browser's test hostname only resolves inside Chromium.
            return data(http(origin.replace('talos-http.test', '127.0.0.1', 1) + path, token=AUTH_TOKEN))

        pinning = verify_session_pinning(
            page, origin, read_session, original['sessionId'], project['name'], REPORT,
        )
        (fixture / f'{marker}.release-busy').touch()
        expect(page.get_by_text('Ordinary User Turn finished', exact=True)).to_be_visible(timeout=30000)
        assert len(user_inputs(database, submissions[0][1]['sessionId'])) == 1
        page.screenshot(path=str(REPORT / 'home-http-restored-retry.png'), full_page=True)
        print('CASE home_http_restored_retry PASS origin=HTTP response=lost reload=settings metadata=partialFailure,retry retry=sameRequest admitted=once')
        return {'sessionId': submissions[0][1]['sessionId'], 'submissions': 2, 'admitted': 1, 'restoredFiles': 2, 'partialMetadataRecovery': True, 'pinning': pinning}
    finally:
        (fixture / f'{marker}.release-busy').touch()
        page.unroute('**/v1/turns/start', admit)
        if metadata_pattern:
            page.unroute(metadata_pattern, metadata)


def session_attachments(page, fixture, session):
    marker = 'pending_' + uuid.uuid4().hex
    prompt = f'AUTO_CASE={marker} Read the attached files'
    image = ROOT / 'talos-e2e/fixtures/file-attachment.png'
    pdf = ROOT / 'talos-e2e/fixtures/resource-preview/matrix-word.pdf'
    jpeg = base64.b64encode((pdf.parent / 'matrix-image.jpg').read_bytes()).decode()
    note = 'Session attachment: café'
    composer = page.get_by_role('textbox', name='Ask anything. Press / for commands and skills.')
    page.get_by_role('button', name='Add', exact=True).click()
    with page.expect_file_chooser() as picker:
        page.get_by_role('button', name='Upload a file', exact=True).click()
    picker.value.set_files([image, pdf])
    for name in (image.name, pdf.name):
        expect(page.get_by_role('button', name='Remove ' + name, exact=True)).to_be_visible()

    # Exercise the browser paste handler without touching the host clipboard.
    composer.fill(prompt)
    composer.evaluate("""(editor, {jpeg, note}) => {
        const clipboardData = new DataTransfer();
        const bytes = Uint8Array.from(atob(jpeg), c => c.charCodeAt(0));
        clipboardData.items.add(new File([bytes], "diagram.jpg", {type: "image/jpeg"}));
        clipboardData.items.add(new File([note], "notes.txt", {type: "text/plain"}));
        editor.dispatchEvent(new ClipboardEvent("paste", {clipboardData, bubbles: true, cancelable: true}));
    }""", {'jpeg': jpeg, 'note': note})
    for name in ('diagram.jpg', 'notes.txt'):
        expect(page.get_by_role('button', name='Remove ' + name, exact=True)).to_be_visible()
    expect(page.get_by_role('button', name='Send', exact=True)).to_be_enabled()
    composer.locator('../..').screenshot(path=str(REPORT / 'session-attachments-ready.png'))
    (fixture / f'{marker}.release-busy').touch()
    with page.expect_response('**/v1/turns/start') as admitted:
        page.get_by_role('button', name='Send', exact=True).click()
    assert admitted.value.ok, admitted.value.text()
    submission = admitted.value.request.post_data_json
    assert submission['sessionId'] == session
    assert [block['type'] for block in submission['input']['content']] == ['text'] + ['file'] * 4
    expect(page.get_by_text('Ordinary User Turn finished', exact=True)).to_have_count(2, timeout=30000)

    requests = [json.loads(line) for line in (fixture / 'requests.jsonl').read_text().splitlines()]
    request, = [item['body'] for item in requests if item['marker'] == marker]
    content = next(message['content'] for message in reversed(request['messages']) if message['role'] == 'user')
    assert [block['type'] for block in content] == ['text', 'image_url', 'file', 'image_url', 'file']
    assert prompt in content[0]['text']
    assert content[1]['image_url']['url'] == 'data:image/png;base64,' + base64.b64encode(image.read_bytes()).decode()
    assert content[2]['file']['filename'] == pdf.name
    assert content[2]['file']['file_data'] == 'data:application/pdf;base64,' + base64.b64encode(pdf.read_bytes()).decode()
    assert content[3]['image_url']['url'] == 'data:image/jpeg;base64,' + jpeg
    assert content[4]['file']['filename'] == 'notes.txt'
    assert content[4]['file']['file_data'] == 'data:text/plain;base64,' + base64.b64encode(note.encode()).decode()

    page.reload()
    message = page.get_by_test_id('user-input-message').filter(has_text=prompt)
    for name in (image.name, 'diagram.jpg'):
        expect(message.get_by_role('img', name=name, exact=True)).to_be_visible(timeout=30000)
    for name in (pdf.name, 'notes.txt'):
        expect(message.get_by_role('button', name=name, exact=True)).to_be_visible()
    message.screenshot(path=str(REPORT / 'session-attachments.png'))
    print('CASE session_attachments PASS picker=png,pdf paste=jpeg,txt model=bytes history=reloaded')


def begin(page, mode, entry, prompt):
    url = urlsplit(page.url)
    page.goto(f'{url.scheme}://{url.netloc}/')
    composer = page.get_by_role('textbox', name='Ask anything. Press / for commands and skills.')
    expect(composer).to_be_visible()
    if entry == 'add':
        page.get_by_role('button', name='Add', exact=True).click()
        page.get_by_role('button', name=mode.title(), exact=True).click()
    elif entry == 'slash':
        composer.fill('/' + mode)
        page.get_by_test_id('composer-suggestions').get_by_role('option', name=re.compile('^' + mode.title() + r'\b')).click()
    if entry != 'prompt':
        expect(page.get_by_test_id('automation-mode-chip').get_by_role('button')).to_have_text(mode.title())
    composer.fill(prompt)
    with page.expect_request(lambda request: request.method == 'POST' and request.url.endswith('/v1/turns/start')) as sent:
        page.get_by_role('button', name='Send', exact=True).click()
    request = sent.value.post_data_json
    assert_input(request['input']['content'], mode, entry, prompt)
    expect(page.get_by_test_id('automation-mode-chip')).to_have_count(0)
    return request


def queue_and_steer(page, session, turn):
    expect(page.get_by_role('button', name='Stop response', exact=True)).to_be_visible()
    human = 'WEB_HUMAN_STEER_' + uuid.uuid4().hex
    composer = page.get_by_role('textbox', name='Ask anything. Press / for commands and skills.')
    composer.fill(human)
    with page.expect_response(lambda response: response.url.endswith('/v1/message-queue/add')) as queued:
        composer.press('Enter')
    messages = queued.value.json()['data']['messages']
    assert len(messages) == 1 and messages[0]['source']['type'] == 'user', messages
    url = urlsplit(page.url)
    active = data(http(f'{url.scheme}://{url.netloc}/v1/sessions/{session}/active-turn', token=AUTH_TOKEN))
    assert active['activeTurn']['identity']['turnId'] == turn
    waiting = page.get_by_test_id('waiting-messages')
    expect(waiting).to_contain_text(human)
    expect(composer).to_have_value('')
    with page.expect_request(lambda request: request.url.endswith('/v1/turns/input')) as steered:
        waiting.get_by_role('button', name='Steer', exact=True).click()
    assert steered.value.post_data_json['identity']['turnId'] == turn
    assert steered.value.post_data_json['input'] == {'type': 'queuedMessage', 'messageId': messages[0]['id']}
    expect(waiting.get_by_text(human, exact=True)).to_have_count(0)
    user = page.get_by_test_id('user-input-message').filter(has_text=human)
    expect(user).to_be_visible()
    expect(user.get_by_test_id('automation-input-source')).to_have_count(0)


def composer_send_policy(page, origin, config_path, fixture, session):
    page.goto(origin + '/settings/general')
    composer_settings = page.get_by_role('region', name='Composer', exact=True)
    queue = composer_settings.get_by_role('button', name='Queue', exact=True)
    steer = composer_settings.get_by_role('button', name='Steer', exact=True)
    expect(queue).to_have_attribute('aria-pressed', 'true')
    expect(steer).to_be_enabled()
    page.screenshot(path=str(REPORT / 'composer-queue.png'), full_page=True)
    with page.expect_response(lambda response: urlsplit(response.url).path == '/v1/config'
                              and response.request.method == 'PUT') as saved:
        steer.click()
    assert saved.value.ok, saved.value.text()
    assert yaml.safe_load(config_path.read_text())['agent']['message_queue']['default_send_policy'] == 'steer'
    page.reload()
    expect(steer).to_have_attribute('aria-pressed', 'true')
    page.screenshot(path=str(REPORT / 'composer-steer.png'), full_page=True)

    marker = 'pending_' + uuid.uuid4().hex
    with page.expect_response(lambda response: urlsplit(response.url).path == '/v1/config/sessionMessageSendPolicy'
                              and response.request.method == 'GET') as observed:
        page.goto(f'{origin}/sessions/{session}')
    assert observed.value.ok, observed.value.text()
    assert observed.value.json()['data']['policy'] == 'steer'

    prompt = f'AUTO_CASE={marker} Start a controlled ordinary Turn'
    composer = page.get_by_role('textbox', name='Ask anything. Press / for commands and skills.')
    user_input = page.get_by_test_id('user-input-message').filter(has_text=prompt)
    expect(page.get_by_role('button', name='Send', exact=True)).to_be_visible()
    composer.fill(prompt)
    start_url = '**/v1/turns/start'
    pending_start = []
    page.route(start_url, lambda route: pending_start.append(route), times=1)
    with page.expect_request(start_url) as sent:
        composer.press('Enter')
    assert sent.value.post_data_json['sessionId'] == session
    expect(user_input).to_have_count(0)
    expect(composer).to_have_value(prompt)
    page.screenshot(path=str(REPORT / 'composer-before-admission.png'), full_page=True)
    with page.expect_response(start_url) as admitted:
        pending_start[0].continue_()
    assert admitted.value.ok, admitted.value.text()

    wait_for(lambda: (fixture / f'{marker}.busy').exists(), 'running ordinary Turn')
    expect(user_input).to_be_visible()
    expect(composer).to_have_value('')
    page.screenshot(path=str(REPORT / 'composer-after-admission.png'), full_page=True)
    print('CASE composer_draft_submission PASS draft_retained_before_admission=true composer_cleared_while_model_running=true')
    turn = data(http(f'{origin}/v1/sessions/{session}/active-turn', token=AUTH_TOKEN))['activeTurn']['identity']['turnId']
    follow_up = 'Use this follow-up in the current run.'
    composer.fill(follow_up)
    policy_reads = []

    def record_policy_read(request):
        if urlsplit(request.url).path == '/v1/config/sessionMessageSendPolicy':
            policy_reads.append(request.url)

    page.on('request', record_policy_read)
    with page.expect_response(lambda response: response.url.endswith('/v1/turns/input')) as steered:
        composer.press('Enter')
    page.remove_listener('request', record_policy_read)
    assert not policy_reads, policy_reads
    assert steered.value.ok, steered.value.text()
    assert steered.value.request.post_data_json['identity'] == {'sessionId': session, 'turnId': turn}
    assert steered.value.request.post_data_json['input'] == {
        'type': 'message', 'input': {'content': [{'type': 'text', 'text': follow_up}]},
    }
    expect(page.get_by_test_id('user-input-message').filter(has_text=follow_up)).to_be_visible()
    page.screenshot(path=str(REPORT / 'composer-steer-running.png'), full_page=True)
    saved_while_running = page.request.put(origin + '/v1/config', data={
        'type': 'sessionMessageSendPolicy', 'value': 'queue',
    }, headers={'Authorization': 'Bearer ' + AUTH_TOKEN})
    assert saved_while_running.ok, saved_while_running.text()
    assert yaml.safe_load(config_path.read_text())['agent']['message_queue']['default_send_policy'] == 'queue'
    (fixture / f'{marker}.release-busy').touch()
    def included_in_model_context():
        for line in (fixture / 'requests.jsonl').read_text().splitlines():
            request = json.loads(line)
            if request['marker'] == marker and any(
                message['role'] == 'user' and follow_up in json.dumps(message.get('content'))
                for message in request['body']['messages']
            ):
                return True
        return False
    wait_for(included_in_model_context, 'follow-up in the next model request')
    print('CASE composer_send_policy PASS yaml=persisted default=queue steer=cached same-turn context=observed save=during-turn')


def complete(page, database, fixture, mode, entry):
    kind = 'goal' if mode == 'goal' else 'dynamicstop'
    marker = kind + '_' + uuid.uuid4().hex
    prompt = f'AUTO_CASE={marker} controlled automation work'
    if mode == 'loop':
        prompt += '; check progress; model decides the next check time'
    if entry == 'prompt':
        prompt = 'Please use Goal to finish this task: ' + prompt
    begin(page, mode, entry, prompt)
    screenshot = f'{mode}-{entry}'
    task = wait_for(lambda: definition(database, mode, marker), mode + ' registration')
    row = page.get_by_test_id('automation-task-' + task['id'])
    expect(row).to_be_visible()
    expect(row.locator('time')).to_have_text(re.compile(r'Starts in [1-9][0-9]?s'))
    page.screenshot(path=str(REPORT / f'{screenshot}-countdown.png'), full_page=True)
    wait_for(lambda: (fixture / f'{marker}.work-1').exists(), mode + ' automatic work')
    running = definition(database, mode, marker)
    assert running['latest_turn_id']
    started = next(row['occurred_at'] for row in execution_events(node_database(Path(database).parent.parent), running['session_id'])
                   if row['turn_id'] == running['latest_turn_id'] and row['payload']['type'] == 'turnStarted')
    assert started >= task['created_at'] + 10, (task, started)
    expect(row).to_be_visible()
    expect(page.get_by_test_id('automation-input-source').last).to_have_text('Sent as ' + mode)
    page.screenshot(path=str(REPORT / f'{screenshot}-running.png'), full_page=True)
    if mode == 'goal' and entry != 'prompt':
        queue_and_steer(page, task['session_id'], running['latest_turn_id'])
    (fixture / f'{marker}.release-work-1').touch()
    if mode == 'loop':
        wait_for(lambda: (fixture / f'{marker}.declared').exists(), 'model Stop declaration')
        (fixture / f'{marker}.release-declared').touch()
    terminal = 'complete' if mode == 'goal' else 'stopped'
    finished = wait_for(lambda: (value := definition(database, mode, marker)) and value['status'] == terminal and value,
                        mode + ' terminal settlement')
    expect(row).to_have_count(0)
    answer = 'Goal completion declared' if mode == 'goal' else 'Model Stop declaration settles'
    expect(page.get_by_role('main')).to_contain_text(answer)
    inputs = user_inputs(database, finished['session_id'])
    original = next(message for message in inputs if any(block['content'].get('data', {}).get('text') == prompt
                    for block in message['blocks']))
    assert_input([block['content']['data'] for block in original['blocks'] if block['content']['type'] == 'userContent'], mode, entry, prompt)
    page.screenshot(path=str(REPORT / f'{screenshot}-ended.png'), full_page=True)
    return {'mode': mode, 'entry': entry, 'id': task['id'], 'status': terminal,
            'sessionId': task['session_id'], 'firstWorkDelaySeconds': started - task['created_at']}


def cancel(page, database, fixture):
    marker = 'dynamicstop_' + uuid.uuid4().hex
    prompt = f'AUTO_CASE={marker} controlled automation work; check progress; model decides the next check time'
    begin(page, 'loop', 'add', prompt)
    task = wait_for(lambda: definition(database, 'loop', marker), 'cancellable registration')
    row = page.get_by_test_id('automation-task-' + task['id'])
    expect(row.locator('time')).to_have_text(re.compile(r'Starts in [1-9][0-9]?s'))
    row.get_by_role('button', name='Cancel Loop', exact=True).click()
    expect(row).to_have_count(0)
    wait_for(lambda: definition(database, 'loop', marker)['cleared_at'], 'countdown clear')
    wait_for(lambda: time.time() >= task['created_at'] + 11, 'original first-work deadline')
    final = definition(database, 'loop', marker)
    assert final['latest_turn_id'] is None
    assert not (fixture / f'{marker}.work-1').exists()
    page.screenshot(path=str(REPORT / 'loop-countdown-cancelled.png'), full_page=True)
    return {'mode': 'loop', 'entry': 'add', 'id': task['id'], 'clearedBeforeFirstWork': True}


def run(home):
    fixture = home / 'fixture'
    fixture.mkdir()
    home.joinpath('.env').write_text('')
    processes = []
    logs = []
    TOKENS[AUTH_TOKEN] = {**USERS['alice'], 'user_id': 'user-1', 'role': 'admin'}
    auth, _, _ = start_http_server(ContractAuthHandler)
    try:
        def start(name, arguments, env=None):
            log = (REPORT / (name + '.log')).open('w')
            logs.append(log)
            process = subprocess.Popen(arguments, env=env, stdout=log, stderr=log)
            processes.append(process)
            return process
        model = start('model', ['python3', str(ROOT / 'talos-e2e/scripts/automation_model_fixture.py'), 'serve', str(fixture)])
        wait_for(lambda: (fixture / 'port').exists() if model.poll() is None else False, 'controlled upstream')
        connections_port = free_port()
        connections_home = home / 'connections'
        (connections_home / 'conf').mkdir(parents=True)
        connections_config_path = connections_home / 'conf/talos.yaml'
        connections_config = yaml.safe_load((ROOT / 'conf/talos-dev.yaml').read_text())
        connections_config['gateway'].update(host='127.0.0.1', port=connections_port, auth=True)
        connections_config['cloud'].update(
            api_base_url=f'http://127.0.0.1:{auth.server_port}',
            web_base_url=f'http://127.0.0.1:{auth.server_port}',
            agent_base_url=f'http://127.0.0.1:{connections_port}',
            agent_trusted_ca_file=None,
        )
        connections_config_path.write_text(yaml.safe_dump(connections_config, sort_keys=False))
        connections_env = {**os.environ, 'TALOS_HOME': str(connections_home),
                           'TALOS_CONFIG': str(connections_config_path), 'TALOS_RESOURCE_DIR': str(ROOT)}
        connections = start('connections', [os.environ.get('TALOS_E2E_CONNECTIONS_BIN',
                                          str(ROOT / 'talos-rs/target/debug/talos-connections'))], connections_env)
        connections_origin = f'http://127.0.0.1:{connections_port}'
        def connections_healthy():
            assert connections.poll() is None, 'talos-connections exited; inspect connections.log'
            try:
                return urllib.request.urlopen(connections_origin + '/health', timeout=1).status == 200
            except OSError:
                return False
        wait_for(connections_healthy, 'talos-connections', 30)

        config_path = home / 'conf/talos.yaml'
        config_path.parent.mkdir()
        prepare(ROOT / 'conf/talos-dev.yaml', config_path, int((fixture / 'port').read_text()))
        config = yaml.safe_load(config_path.read_text())
        provider = config['llm']['custom_providers']['automation-fixture']
        provider['models'][0]['input'] = ['text', 'image', 'file']
        config['llm']['custom_providers']['automation-fixture-alt'] = {**provider, 'name': 'Alternate controlled'}
        port = free_port()
        config['gateway'].update(host='127.0.0.1', port=port)
        config['gateway']['auth'] = True
        config['cloud']['api_base_url'] = f'http://127.0.0.1:{auth.server_port}'
        config['cloud'].update(agent_base_url=connections_origin, agent_trusted_ca_file=None)
        config_path.write_text(yaml.safe_dump(config, sort_keys=False))
        env = {**os.environ, 'TALOS_HOME': str(home), 'TALOS_CONFIG': str(config_path),
               'TALOS_RESOURCE_DIR': str(ROOT), 'TALOS_WEBUI_DIR': str(ROOT / 'talos-app/web/dist')}
        server = start('server', [os.environ['TALOS_E2E_SERVER_BIN']], env)
        origin = f'http://127.0.0.1:{port}'
        def healthy():
            assert server.poll() is None, 'Real Server exited; inspect server.log'
            try:
                return urllib.request.urlopen(origin + '/health', timeout=1).status == 200
            except OSError:
                return False
        wait_for(healthy, 'real Server', 90)
        # Restore the verified administrator through the normal product bootstrap.
        user = data(http(origin + '/v1/user', token=AUTH_TOKEN))['user']
        assert user['user_id'] == 'user-1' and user['role'] == 'admin', user
        computer_id = wait_for_enrolled_computer(
            lambda: data(http(origin + '/v1/computers/local', token=AUTH_TOKEN))['nodeId'],
            'Administrator-owned local Computer enrollment',
        )
        wait_for(lambda: data(http(origin + '/v1/computers/' + computer_id, token=AUTH_TOKEN))['available'],
                 'Local Computer available')
        def projects():
            status, body = http_json_response(origin + '/v1/projects?nodeId=' + computer_id,
                                              token=AUTH_TOKEN, computer_id=computer_id)
            assert status == 200, f"Available Computer project read failed with HTTP {status}"
            return data(body)['projects']

        projects()
        project_directory = home / 'admission-project'
        project_directory.mkdir()
        with urllib.request.urlopen(urllib.request.Request(origin + '/v1/projects',
                data=json.dumps({'name': 'Admission project', 'directory': str(project_directory)}).encode(),
                headers={'Content-Type': 'application/json', 'Authorization': 'Bearer ' + AUTH_TOKEN,
                         'x-talos-computer': computer_id})) as response:
            assert response.status == 200
            project = json.load(response)['data']['project']
        listed = projects()
        assert any(item['project_id'] == project['project_id'] for item in listed), (
            'Created project missing from selected Computer list', project.get('nodeId'),
            [item.get('nodeId') for item in listed or []], computer_id)
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(executable_path=os.environ.get('TALOS_E2E_CHROME_BIN',
                '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'), headless=True,
                args=['--host-resolver-rules=MAP talos-http.test 127.0.0.1', '--no-proxy-server'])
            context = browser.new_context(viewport={'width': 1280, 'height': 900}, locale='en-US')
            context.add_init_script('if (window === window.top) sessionStorage.setItem("talos-web-auth-token", ' + json.dumps(AUTH_TOKEN) + ');')
            context.add_init_script('if (!localStorage.getItem("talos-web-ui")) localStorage.setItem("talos-web-ui",JSON.stringify({state:{locale:"en",uiTheme:"light"},version:0}));')
            page = context.new_page()
            page.goto(origin)
            try:
                retry = home_retry(page, f'http://talos-http.test:{port}', home / 'data/talos.db', fixture, project, computer_id)
                session_attachments(page, fixture, retry['sessionId'])
                page.goto(origin)
                results = [complete(page, home / 'data/talos.db', fixture, 'goal', 'add'),
                           complete(page, home / 'data/talos.db', fixture, 'loop', 'slash'),
                           cancel(page, home / 'data/talos.db', fixture),
                           complete(page, home / 'data/talos.db', fixture, 'goal', 'prompt')]
                composer_send_policy(page, origin, config_path, fixture, results[-1]['sessionId'])
                assert not (fixture / 'errors.jsonl').exists(), 'Controlled upstream contract failed'
                (REPORT / 'result.json').write_text(json.dumps({'result': 'PASS', 'tasks': results, 'homeAdmission': retry}, indent=2))
                print('CASE automation_web_entry PASS server=real tool=real entries=Add,slash,prompt selection=typed-or-none countdown=real terminalRows=removed cancel=beforeWork')
            except Exception:
                page.screenshot(path=str(REPORT / 'failure.png'), full_page=True)
                raise
            finally:
                browser.close()
    finally:
        auth.shutdown()
        auth.server_close()
        for process in reversed(processes):
            stop_processes([process], grace=15)
        for log in logs:
            log.close()
        for name in ('errors.jsonl', 'retired-streams.jsonl'):
            if (fixture / name).exists():
                shutil.copy2(fixture / name, REPORT / name)


if __name__ == '__main__':
    REPORT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='talos-automation-web-') as temporary:
        run(Path(temporary))
