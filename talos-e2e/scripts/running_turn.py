"""JSON-driven single-Turn load acceptance in the production Web UI.

Session content and SSE are explicit contract fixtures; metadata, Computer
selection and static assets use the real Server. No model or production data.
"""
import base64
import copy
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

import yaml
from playwright.sync_api import sync_playwright, expect
from model_protocol_fixture import model

ROOT = Path(__file__).resolve().parents[2]
REPORT = Path(os.environ['TALOS_SCENARIO_REPORT_DIR'])
OFFSET = 2_000_000
SEQUENCE = 1_900_000
LONG, SHORT = 'json-long-turn', 'json-short-session'


def free_port():
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        return listener.getsockname()[1]


def snapshot(steps):
    started = int(time.time()) - 3 * 3600
    def block(key, content, running=False):
        return dict(blockId=key, status='running' if running else 'completed', content=content,
                    startedAt=started, completedAt=None if running else started + 1)
    def message(key, role, blocks, running=False):
        return dict(messageId=key, turnId='long-turn', role=role, blocks=blocks,
                    status='inProgress' if running else 'completed', createdAt=started,
                    completedAt=None if running else started + 1)
    messages = [message('input', 'user', [block('input', {'type': 'userContent',
                 'data': {'type': 'text', 'text': 'A normal three-hour single Turn'}})])]
    messages.append(message('progress', 'agent', [block('progress', {
        'type': 'assistantText', 'data': {'phase': 'commentary', 'text': 'The checks are running.'},
    })]))
    for index in range(steps):
        messages.append(message(f'model-{index}', 'agent', [
            block(f'thinking-{index}', {'type': 'reasoning', 'data': {'text': f'Step {index}: ' + 'detail ' * 128}}),
            block(f'call-{index}', {'type': 'toolCall', 'data': {'callId': f'call-{index}',
                  'name': 'Bash', 'arguments': {'state': 'complete', 'value': {'command': f'echo step-{index}'}}, 'progress': []}}),
        ]))
        messages.append(message(f'result-{index}', 'tool', [block(f'result-{index}', {
            'type': 'toolResult', 'data': {'callId': f'call-{index}', 'toolName': 'Bash',
            'metrics': None, 'isError': False, 'content': [{'type': 'text', 'text': f'Result {index}: ' + 'output ' * 128}]},
        })]))
    quiet_tool = block('quiet-call', {'type': 'toolCall', 'data': {
        'callId': 'quiet-call', 'name': 'Bash',
        'arguments': {'state': 'complete', 'value': {'command': 'sleep 120'}}, 'progress': [],
    }}, True)
    quiet_tool['startedAt'] = int(time.time()) - 92
    messages.append(message('live', 'agent', [
        quiet_tool,
        block('tail', {'type': 'reasoning', 'data': {'text': 'SNAPSHOT_READY'}}, True),
    ], True))
    usage = dict(input_tokens=0, output_tokens=0, total_tokens=0, cache_creation_input_tokens=None, cache_read_input_tokens=None)
    return dict(identity={'sessionId': LONG, 'turnId': 'long-turn'}, initialMessageId='input',
                state='running', lastEventId=f'ev_{OFFSET:020d}', lastEventSeq=OFFSET,
                lastSequence=SEQUENCE, updatedAt=int(time.time()), messages=messages,
                metrics=dict(modelRounds=steps + 1, toolCalls=steps, toolSuccesses=steps,
                             toolErrors=0, usage=usage, context=None, durationMs=10800000),
                pendingInput=None, notices=[])


class Data:
    def __init__(self, steps):
        self.turn = snapshot(steps)
        self.events = []
        self.requests = []
        self.stale = []
        self.completed = False
        self.stopped = threading.Event()
        self.refresh()

    def refresh(self):
        self.raw = json.dumps({'status': 'success', 'data': {
            'activeTurn': self.turn, 'lastCompletedEventSeq': 0, 'latestEventId': self.turn['lastEventId']}}).encode()

    def burst(self, count=1000):
        output = {'kind': 'stdout', 'text': 'COMMAND_OUTPUT_READY\n', 'occurredAt': int(time.time())}
        deltas = [('tail', {'type': 'text', 'data': 'x'})] * count + [
            ('tail', {'type': 'text', 'data': 'LIVE_TAIL'}),
            ('quiet-call', {'type': 'toolProgress', 'data': output}),
        ]
        for index, (block_id, delta) in enumerate(deltas, 1):
            seq = OFFSET + index
            self.events.append(dict(eventId=f'ev_{seq:020d}', eventSeq=seq, persistedAt=int(time.time()),
                event={'type': 'agent', 'data': {'identity': self.turn['identity'],
                'sequence': SEQUENCE + index, 'occurredAt': int(time.time()),
                'payload': {'type': 'messageBlockDelta', 'data': {'messageId': 'live',
                'blockId': block_id, 'delta': delta}}}}))
        quiet_tool, reasoning = self.turn['messages'][-1]['blocks']
        reasoning['content']['data']['text'] += 'x' * count + 'LIVE_TAIL'
        quiet_tool['content']['data']['progress'].append(output)
        self.turn.update(lastEventId=self.events[-1]['eventId'], lastEventSeq=self.events[-1]['eventSeq'], lastSequence=SEQUENCE + len(deltas))
        self.refresh()


class ActivityData(Data):
    def __init__(self):
        super().__init__(0)
        self.turn['messages'][-1]['blocks'] = self.turn['messages'][-1]['blocks'][1:]
        self.turn['messages'].insert(-1, dict(messageId='canonical-rich', turnId='long-turn', role='agent', status='completed', createdAt=1, completedAt=2,
            blocks=[dict(blockId='canonical-image', status='completed', startedAt=1, completedAt=2,
                         content=dict(type='attachment', data=dict(fileId='output-image', mimeType='image/png', label='Canonical image', role='assistant'))),
                    dict(blockId='canonical-reference', status='completed', startedAt=1, completedAt=2,
                         content=dict(type='resourceReference', data=dict(uri='urn:canonical:resource', title='Canonical reference', mimeType=None, role='reasoning')))]))
        self.refresh()
        self.activity_requests = 0
        self.cancel_requests = []
        self.respond_requests = []
        self.file_requests = []
        self.activity = dict(cursor=dict(sessionId=LONG, generation=7, offset=1), occurredAt=int(time.time()),
            activity=dict(foreground='running', messages=[], messagesTruncated=False, pendingActions=[], connection='connected',
                presentation=dict(plans=[], usage=None, notices=[], compactions=[]),
                background=[dict(type='terminal', terminalId='terminal'), dict(type='toolCall', toolCallId='background-tool')],
                tools=[dict(toolCallId='background-tool', title='Background search', status='running', cancellable=True,
                    arguments=None, result=None, references=[], locations=[])],
                terminals=[dict(terminalId='terminal', command='sleep 10', cwd='/workspace',
                    output=list('Initial 😀 output'.encode()), outputTruncated=False,
                    exitStatus=None, size=dict(columns=100, rows=30), cancellable=True)],
                children=[dict(sessionId='child', title='Background agent', foreground='idle', backgroundRunning=True, cancellable=True,
                    parentSessionId=None, messagesTruncated=False, messages=[dict(messageId='child-message', truncated=False, kind='assistant',
                        blocks=[dict(type='assistantText', data=dict(phase='finalAnswer', text='Native child answer'))])],
                    tools=[dict(toolCallId='child-tool', title='Child search', status='running', cancellable=True, arguments=None, result=None, references=[], locations=[])],
                    terminals=[dict(terminalId='child-terminal', command='child command', cwd='/workspace',
                        output=list(b'Child terminal output'), outputTruncated=False, exitStatus=None, size=None, cancellable=True)], background=None,
                    presentation=dict(plans=[], usage=None, notices=[], compactions=[]))]))
        activity = self.activity['activity']
        activity['messagesTruncated'] = True
        activity['messages'] = [dict(messageId='root-rich', kind='assistant', truncated=True, blocks=[
            dict(type='assistantText', data=dict(phase='finalAnswer', text='Hidden root duplicate')),
            dict(type='attachment', data=dict(fileId='output-image', mimeType='IMAGE/PNG; charset=binary', label='Agent image', role='assistant')),
            dict(type='attachment', data=dict(fileId='output-audio', mimeType='audio/wav', label='Agent audio', role='assistant')),
            dict(type='resourceReference', data=dict(uri='https://example.invalid/resource', title='Agent reference', mimeType='text/plain', role='reasoning')),
        ])]
        activity['presentation'] = dict(
            plans=[dict(planId='plan', content=dict(type='items', data=[dict(content='Review background work', priority=dict(type='high'), status=dict(type='running'))]))],
            notices=[dict(severity=dict(type='warning'), title='External warning', description='Review before continuing')],
            usage=dict(used='18446744073709551615', size=None, cost=dict(amount=0.125, currency='credit'),
                tokens=dict(totalTokens='18446744073709551615', inputTokens=None, outputTokens='9', thoughtTokens=None, cachedReadTokens=None, cachedWriteTokens='0')),
            compactions=[dict(compactionId='compaction', status=dict(type='other', data='provider-paused'), summary=[dict(type='text', text='Saved external summary')], error=None)])
        activity['tools'][0]['references'] = [dict(type='terminal', terminalId='terminal'), dict(type='child', sessionId='child')]
        activity['tools'][0]['locations'] = [dict(path='/workspace/main.rs', line=12)]
        activity['tools'].append(dict(toolCallId='published-patch', title='Published patch', status='completed', cancellable=False,
            arguments=None, references=[], locations=[], result=dict(callId='published-patch', toolName='Edit', metrics=None, isError=False,
                content=[dict(type='diff', files=[dict(path='/workspace/copy.rs', old_path='/workspace/source.rs', operation='copy', hunks=[], truncated=False)])])))
        child = activity['children'][0]
        child['messagesTruncated'] = True
        child['messages'][0]['blocks'].append(dict(type='resourceReference', data=dict(uri='urn:child:resource', title='Child resource', mimeType=None, role='assistant')))
        child['tools'][0]['references'] = [dict(type='terminal', terminalId='child-terminal')]
        child['presentation']['notices'] = [dict(severity=dict(type='info'), title='Child notice', description=None)]

    def complete_turn(self):
        self.completed = True
        self.activity['activity']['foreground'] = 'idle'
        self.activity['cursor']['offset'] += 1
        self.events.append(dict(eventId=f'ev_{OFFSET + 1:020d}', eventSeq=OFFSET + 1,
            persistedAt=int(time.time()), event=dict(type='agent', data=dict(identity=self.turn['identity'],
            sequence=SEQUENCE + 1, occurredAt=int(time.time()),
            payload=dict(type='turnCompleted', data=dict(stopReason='endTurn'))))))

    def history(self):
        messages = copy.deepcopy(self.turn['messages'])
        for message in messages:
            message.update(status='completed', completedAt=int(time.time()))
            for block in message['blocks']:
                block.update(status='completed', completedAt=int(time.time()))
        return dict(data=[dict(automationInput=None, identity=self.turn['identity'],
            result=dict(status='completed', result=dict(messages=messages, metrics=self.turn['metrics'],
                completion=dict(stopReason='endTurn'))), notices=[], completedEventSeq=OFFSET + 1,
            completedAt=int(time.time()))], nextCursor=None, lastStableEventId=f'ev_{OFFSET + 1:020d}')

    def route(self, route, event_origin):
        path = urlparse(route.request.url).path
        if path == '/v1/files/output-image/content':
            self.file_requests.append(path)
            data = (ROOT / 'talos-e2e/fixtures/file-attachment.png').read_bytes()
            body = dict(file=dict(fileId='output-image', scope=dict(type='personal'), originalFilename='output.png',
                mimeType='IMAGE/PNG; charset=binary', sizeBytes=len(data), tags=[], metadata={}, createdAt=1, updatedAt=1),
                dataBase64=base64.b64encode(data).decode())
        elif path == f'/v1/sessions/{LONG}/activity':
            self.activity_requests += 1
            body = self.activity
        elif path.endswith('/activity'):
            body = None
        elif path == f'/v1/sessions/{LONG}/activity/cancel':
            request = route.request.post_data_json
            assert request in [
                dict(generation=7, target=dict(type='terminal', terminalId='terminal', scope=dict(type='root'))),
                dict(generation=7, target=dict(type='toolCall', toolCallId='child-tool', scope=dict(type='child', sessionId='child'))),
            ], request
            self.cancel_requests.append(request)
            body = None
        elif path == f'/v1/sessions/{LONG}/activity/respond':
            request = route.request.post_data_json
            assert request['generation'] == 7, request
            assert request['actionId'] in {action['actionId'] for action in self.activity['activity']['pendingActions']}, request
            self.respond_requests.append(request)
            body = None
        elif path == f'/v1/sessions/{LONG}/active-turn' and self.completed:
            body = dict(activeTurn=None, lastCompletedEventSeq=OFFSET + 1, latestEventId=f'ev_{OFFSET + 1:020d}')
        elif path == f'/v1/sessions/{LONG}/history' and self.completed:
            body = self.history()
        else:
            route_content(route, self, event_origin)
            return
        route.fulfill(json=dict(status='success', data=body))


def event_handler(fixture):
    class Events(BaseHTTPRequestHandler):
        def log_message(self, *_args): pass
        def do_GET(self):
            query = parse_qs(urlparse(self.path).query)
            cursor = query.get('after_event_id', [''])[0]
            idle = urlparse(self.path).path == '/idle'
            if not idle: fixture.requests.append(cursor)
            after = int(cursor.removeprefix('ev_') or 0)
            if not idle and after < OFFSET: fixture.stale.append(cursor)
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('Access-Control-Allow-Origin', '*')
            self.end_headers()
            try:
                while not fixture.stopped.wait(0.05):
                    for event in [] if idle else fixture.events:
                        if event['eventSeq'] <= after: continue
                        raw = json.dumps(event)
                        event_name = {'messageBlockDelta': 'timeline/message/block/delta',
                            'turnCompleted': 'timeline/turn/completed'}[event['event']['data']['payload']['type']]
                        self.wfile.write(f'event: {event_name}\nid: {event["eventId"]}\ndata: {raw}\n\n'.encode())
                        after = event['eventSeq']
                    self.wfile.write(b': keepalive\n\n')
                    self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError): pass
    return Events


def session(identity, fixture):
    return dict(id=identity, title='Long JSON session' if identity == LONG else 'Short JSON session',
        nodeId='embedded', sessionKind='standard', userId='anonymous', sourceType='http', sourceProvider='http',
        modelSelection={'modelRef': {'provider': 'json-fixture', 'id': 'opaque-7f82'}, 'reasoningEffort': None},
        configuredDefaultMode='fullAccess', effectiveMode='fullAccess', createdAt=int(time.time() * 1000) - 10800000,
        lastActivity=int(time.time() * 1000), messageCount=len(fixture.turn['messages']) if identity == LONG else 0,
        usage={'tokens': fixture.turn['metrics']['usage'], 'context': None}, projectId=None, currentDirectory=None)


def route_content(route, fixture, event_origin):
    parsed = urlparse(route.request.url)
    path = parsed.path
    if path == '/v1/sessions':
        body = {'sessions': [{**session(identity, fixture), 'hasActiveTurn': identity == LONG and not fixture.completed} for identity in (LONG, SHORT)]}
    elif path in (f'/v1/sessions/{LONG}', f'/v1/sessions/{SHORT}'):
        body = {'session': session(path.rsplit('/', 1)[1], fixture)}
    elif path.endswith('/active-turn'):
        if LONG in path:
            route.fulfill(body=fixture.raw, content_type='application/json'); return
        body = {'activeTurn': None, 'lastCompletedEventSeq': 0, 'latestEventId': None}
    elif path.endswith('/activity'):
        body = None
    elif path.endswith('/history'):
        body = {'data': [], 'nextCursor': None, 'lastStableEventId': None}
    elif path.endswith('/events'):
        if LONG in path:
            route.continue_(url=event_origin + '/events?' + parsed.query); return
        route.continue_(url=event_origin + '/idle'); return
    elif path.startswith('/v1/message-queue/'):
        body = {'revision': 1, 'maxMessages': 100, 'messages': []}
    elif path == '/v1/automation/read':
        body = dict(sessionId=route.request.post_data_json['sessionId'], goal=None, loops=[])
    else:
        route.continue_(); return
    route.fulfill(json={'status': 'success', 'data': body})


def profile(browser, origin, steps):
    fixture = Data(steps)
    snapshot_bytes = len(fixture.raw)
    REPORT.joinpath(f'turn-{steps}.json').write_bytes(fixture.raw)
    events = ThreadingHTTPServer(('127.0.0.1', 0), event_handler(fixture))
    events.daemon_threads = True
    threading.Thread(target=events.serve_forever, daemon=True).start()
    context = browser.new_context(viewport={'width': 1440, 'height': 1000})
    context.add_init_script('localStorage.setItem("talos-web-ui",JSON.stringify({state:{locale:"en",uiTheme:"light"},version:0}));window.loadTasks=[];new PerformanceObserver(l=>window.loadTasks.push(...l.getEntries().map(e=>({start:e.startTime,duration:e.duration})))).observe({type:"longtask",buffered:true})')
    page = context.new_page()
    page.route('**/v1/**', lambda route: route_content(route, fixture, f'http://127.0.0.1:{events.server_port}'))
    page.route('https://fonts.googleapis.com/**', lambda route: route.abort())
    errors = []
    page.on('pageerror', lambda error: errors.append(str(error)))
    try:
        began = time.monotonic()
        page.goto(origin + '/sessions/' + LONG)
        activities = page.locator('[data-timeline-activity], [data-timeline-role="tool"]')
        last_tool = page.locator(f'[data-timeline-item-key$=":call-{steps - 1}"]')
        last_command = last_tool.get_by_text(f'Bash · echo step-{steps - 1}', exact=True)
        thinking = page.locator('[data-timeline-activity] > summary').get_by_text('Thinking', exact=True).last
        commentary = page.get_by_text('The checks are running.', exact=True)
        active_tool = page.locator('[data-timeline-item-key$=":quiet-call"]')
        tail = page.locator('[data-timeline-item-key$=":tail"] [data-timeline-text]')
        expect(active_tool.get_by_text('Running', exact=True)).to_be_visible(timeout=30000)
        cold_ms = (time.monotonic() - began) * 1000
        expect(commentary).to_be_visible()
        overview = page.locator('[data-timeline-overview]')
        expect(overview).to_have_text(re.compile(r'^Working for '))
        expect(overview).to_have_attribute('aria-expanded', 'true')
        overview.click()
        expect(activities).to_have_count(0)
        expect(commentary).to_have_count(0)
        expect(active_tool).to_have_count(0)
        expect(overview).to_have_attribute('aria-expanded', 'false')
        overview.click()
        expect(commentary).to_be_visible()
        expect(last_command).to_be_visible()
        assert last_tool.evaluate('''node => {
            const row = node.closest('[data-process-surface] > div');
            return row?.previousElementSibling?.querySelector('[data-timeline-activity] > summary')
                ?.textContent.trim() === 'Thinking';
        }'''), 'Thinking should be a separate row before its command'
        expect(active_tool.get_by_text('No command output yet')).to_be_visible()
        expect(tail).to_have_count(0)
        duration = active_tool.locator('[data-tool-duration]')
        expect(duration).to_have_text(re.compile(r'^\d+m\d+s$'))
        expect(duration).not_to_have_text(duration.inner_text())
        expect(page.get_by_text('Waiting for the next update…', exact=True)).to_have_count(0)
        expect(page.locator('[data-process-surface]').get_by_role('status')).to_have_text('Working')
        if steps == 8:
            page.screenshot(path=str(REPORT / 'running-quiet.png'))
        mounted = activities.count()
        assert mounted <= 64, mounted
        last_command.click()
        expect(last_tool.get_by_text(f'echo step-{steps - 1}', exact=True)).to_be_visible()
        expect(last_tool.get_by_text('Thinking', exact=True)).to_have_count(0)
        page.wait_for_timeout(100)
        assert fixture.requests and not fixture.stale, fixture.requests
        initial_requests = list(fixture.requests)
        cold_tasks = page.evaluate("window.loadTasks")
        if steps >= 64:
            earlier = page.get_by_text(f'Bash · echo step-{steps - 33}', exact=True)
            expect(earlier).to_have_count(0)
            page.get_by_role('button', name='Show earlier steps', exact=True).click()
            expect(earlier).to_be_visible()
            assert activities.count() > mounted
        page.reload()
        expect(active_tool.get_by_text('No command output yet')).to_be_visible()
        expect(duration).to_be_visible()
        thinking.click()
        expect(tail).to_have_text('SNAPSHOT_READY')
        fixture.burst()
        expect(tail).not_to_have_text('SNAPSHOT_READY', timeout=30000)
        began = time.monotonic()
        page.get_by_role('button', name=re.compile('^Short JSON session')).click()
        page.wait_for_url(lambda url: urlparse(url).path == '/sessions/' + SHORT
                          and parse_qs(urlparse(url).query).get('computerId') == ['embedded'])
        switch_ms = (time.monotonic() - began) * 1000
        assert switch_ms < 1500, switch_ms
        page.get_by_role('button', name=re.compile('^Long JSON session')).click()
        expect(active_tool.get_by_text('COMMAND_OUTPUT_READY')).to_be_visible()
        thinking.click()
        expected = 'SNAPSHOT_READY' + 'x' * 1000 + 'LIVE_TAIL'
        expect(tail).to_have_text(expected, timeout=30000)
        assert not errors, errors
        assert not fixture.stale, fixture.stale
        tasks = page.evaluate('window.loadTasks')
        page.screenshot(path=str(REPORT / f'turn-{steps}.png'))
        return dict(steps=steps, messages=len(fixture.turn['messages']),
            blocks=sum(len(message['blocks']) for message in fixture.turn['messages']),
            jsonBytes=snapshot_bytes, representedHours=3, snapshotOffset=OFFSET,
            coldReadyMs=round(cold_ms, 1), switchDuringBurstMs=round(switch_ms, 1),
            initiallyMountedActivities=mounted, resumedOffsets=initial_requests,
            finalTextExact=True, staleReplayRequests=fixture.stale, pageErrors=errors,
            coldLongTasks=cold_tasks, reloadAndBurstLongTasks=tasks)
    finally:
        fixture.stopped.set(); context.close(); events.shutdown(); events.server_close()


def activity_profile(browser, origin):
    fixture = ActivityData()
    events = ThreadingHTTPServer(('127.0.0.1', 0), event_handler(fixture))
    events.daemon_threads = True
    threading.Thread(target=events.serve_forever, daemon=True).start()
    context = browser.new_context(viewport=dict(width=1440, height=1000))
    context.add_init_script('localStorage.setItem("talos-web-ui",JSON.stringify({state:{locale:"en",uiTheme:"light"},version:0}));')
    page = context.new_page()
    page.route('**/v1/**', lambda route: fixture.route(route, f'http://127.0.0.1:{events.server_port}'))
    page.route('https://fonts.googleapis.com/**', lambda route: route.abort())
    errors = []
    page.on('pageerror', lambda error: errors.append(str(error)))
    try:
        page.goto(origin + '/sessions/' + LONG)
        expect(page.get_by_role('img', name='Canonical image', exact=True)).to_be_visible(timeout=15000)
        expect(page.get_by_text('urn:canonical:resource', exact=True)).to_be_visible()
        panel = page.get_by_role('region', name='Session activity')
        terminal = panel.get_by_role('group', name='sleep 10', exact=True)
        search = panel.get_by_role('group', name='Background search', exact=True)
        overview = page.locator('[data-timeline-overview]')
        expect(overview).to_have_text(re.compile('^Working'))
        expect(terminal.get_by_role('button', name='Stop sleep 10')).to_be_visible()
        expect(panel.get_by_text('Hidden root duplicate', exact=True)).not_to_be_visible()
        panel.get_by_text('External message snapshots', exact=True).click()
        root_context = panel.get_by_role('group', name='Agent context', exact=True).first
        expect(root_context.get_by_text('External warning', exact=True)).to_be_visible()
        root_context.get_by_text('Agent plan', exact=True).click()
        expect(root_context.get_by_text('Review background work', exact=True)).to_be_visible()
        root_context.get_by_text('External Agent usage', exact=True).click()
        expect(root_context.get_by_text('18446744073709551615', exact=True)).to_have_count(2)
        expect(root_context.get_by_text('0.125 credit', exact=True)).to_be_visible()
        root_context.get_by_text('Context compaction · provider-paused', exact=True).click()
        expect(root_context.get_by_text('Saved external summary', exact=True)).to_be_visible()
        expect(root_context.get_by_text('Completed', exact=True)).to_have_count(0)
        expect(panel.get_by_role('img', name='Agent image', exact=True)).to_be_visible(timeout=15000)
        expect(panel.get_by_role('link', name='Agent audio', exact=True)).to_have_attribute('href', 'talos-file://output-audio')
        expect(panel.get_by_role('link', name='Agent reference', exact=True)).to_have_attribute('href', 'https://example.invalid/resource')
        expect(panel.get_by_text('Hidden root duplicate', exact=True)).to_be_visible()
        expect(panel.get_by_text('Some message content was omitted.', exact=True)).to_be_visible()
        search.get_by_text('Tool details', exact=True).click()
        expect(search.get_by_text('/workspace/main.rs:12', exact=True)).to_be_visible()
        expect(search.get_by_text('Terminal terminal', exact=True)).to_be_visible()
        patch = panel.get_by_role('group', name='Published patch', exact=True)
        patch.get_by_text('Tool details', exact=True).click()
        expect(patch.locator('pre')).to_contain_text('diff -- /workspace/copy.rs (Copied)')
        expect(patch.locator('pre')).to_contain_text('copy from /workspace/source.rs')
        expect(patch.locator('pre')).not_to_contain_text('rename from')
        terminal.get_by_text('Terminal output', exact=True).click()
        expect(terminal.get_by_text('Initial 😀 output', exact=True)).to_be_visible()
        fixture.complete_turn()
        expect(overview).to_have_text(re.compile('^Worked'), timeout=15000)
        reads_at_completion = fixture.activity_requests
        fixture.activity['activity']['terminals'][0]['output'] = list('Replacement 😀 output'.encode())
        fixture.activity['cursor']['offset'] += 1
        expect(terminal.get_by_text('Replacement 😀 output', exact=True)).to_be_visible(timeout=15000)
        expect(terminal.get_by_text('Initial 😀 output', exact=True)).to_have_count(0)
        assert fixture.activity_requests > reads_at_completion
        page.reload()
        expect(overview).to_have_text(re.compile('^Worked'), timeout=15000)
        expect(panel.get_by_text('Hidden root duplicate', exact=True)).not_to_be_visible()
        expect(page.get_by_role('img', name='Canonical image', exact=True)).to_be_visible()
        expect(page.get_by_text('urn:canonical:resource', exact=True)).to_be_visible()
        terminal.get_by_text('Terminal output', exact=True).click()
        expect(terminal.get_by_text('Replacement 😀 output', exact=True)).to_be_visible()
        stop = terminal.get_by_role('button', name='Stop sleep 10')
        stop.click()
        expect(stop).to_have_text('Cancellation requested')
        expect(terminal.get_by_role('status')).to_have_text('Cancellation requested')
        expect(stop).to_be_disabled()
        expect(terminal.get_by_text('Running', exact=True)).to_be_visible()
        expect(search.get_by_text('Running', exact=True)).to_be_visible()
        expect(search.get_by_role('button', name='Stop Background search')).to_be_enabled()
        assert len(fixture.cancel_requests) == 1
        fixture.activity['activity']['terminals'][0].update(exitStatus=dict(exitCode='9223372036854775807', signal='SIGTERM'), cancellable=False)
        fixture.activity['activity']['background'] = [dict(type='toolCall', toolCallId='background-tool')]
        fixture.activity['cursor']['offset'] += 1
        expect(terminal.get_by_text('Exited', exact=True)).to_be_visible(timeout=15000)
        expect(terminal.get_by_text('Signal SIGTERM', exact=True)).to_be_visible()
        expect(terminal.get_by_text('Exit 9223372036854775807', exact=True)).to_be_visible()
        expect(terminal.get_by_role('button', name='Stop sleep 10')).to_have_count(0)
        expect(search.get_by_text('Running', exact=True)).to_be_visible()
        expect(overview).to_have_text(re.compile('^Worked'))
        child = panel.get_by_role('group', name='Background agent', exact=True)
        child.get_by_text('Agent activity', exact=True).click()
        expect(child.get_by_text('Native child answer', exact=True)).to_be_visible()
        expect(child.get_by_text('Child notice', exact=True)).to_be_visible()
        expect(child.get_by_text('urn:child:resource', exact=True)).to_be_visible()
        expect(child.get_by_role('link', name='Child resource', exact=True)).to_have_count(0)
        expect(child.get_by_role('button', name='Stop Background agent', exact=True)).to_have_count(0)
        child.get_by_role('button', name='Stop Child search', exact=True).click()
        expect(child.get_by_role('button', name='Stop Child search', exact=True)).to_have_text('Cancellation requested')
        expect(search.get_by_role('button', name='Stop Background search', exact=True)).to_be_enabled()
        fixture.activity['activity']['children'][0]['tools'][0].update(status='cancelled', cancellable=False)
        fixture.activity['cursor']['offset'] += 1
        expect(child.get_by_text('Cancelled', exact=True)).to_be_visible(timeout=15000)
        child.get_by_text('Terminal output', exact=True).click()
        expect(child.get_by_text('Child terminal output', exact=True)).to_be_visible()
        page.screenshot(path=str(REPORT / 'session-activity-child.png'))
        fixture.activity['activity']['pendingActions'] = [dict(actionId=key, callId=f'call-{key}', state='pending',
            externalScope=dict(type='session', sessionId=LONG, toolCallId=f'call-{key}'),
            params=dict(type='externalPermission', params=dict(title=f'Permission {key}', description=None,
                scope=dict(type='session', sessionId=LONG, toolCallId=f'call-{key}'),
                subject=dict(type='command', command=f'echo {key}', cwd='/workspace', toolCallId=f'call-{key}', terminalId=None),
                options=[dict(id='allow', label='Approve', kind='allowOnce')]))) for key in ('first', 'second')]
        fixture.activity['cursor']['offset'] += 1
        first = panel.get_by_role('region', name='Permission first', exact=True)
        second = panel.get_by_role('region', name='Permission second', exact=True)
        expect(first).to_be_visible(timeout=15000)
        first.scroll_into_view_if_needed()
        page.screenshot(path=str(REPORT / 'session-activity-permissions.png'))
        first.get_by_role('button', name=re.compile('^Approve')).click()
        expect(first.get_by_role('button', name=re.compile('^Approve'))).to_be_disabled()
        expect(second.get_by_role('button', name=re.compile('^Approve'))).to_be_enabled()
        expect(panel.get_by_text('Response submitted; waiting for Agent confirmation.', exact=True)).to_be_visible()
        fixture.activity['activity']['pendingActions'] = fixture.activity['activity']['pendingActions'][1:]
        fixture.activity['cursor']['offset'] += 1
        expect(first).to_have_count(0, timeout=15000)
        second.get_by_role('button', name='Cancel permission request', exact=True).click()
        expect(panel.get_by_text('Response submitted; waiting for Agent confirmation.', exact=True)).to_be_visible()
        assert fixture.respond_requests == [
            dict(generation=7, actionId='first', response=dict(type='externalPermission', response=dict(type='selectedOption', optionId='allow'))),
            dict(generation=7, actionId='second', response=dict(type='externalPermission', response=dict(type='cancelled'))),
        ], fixture.respond_requests
        fixture.activity['activity']['pendingActions'] = []
        fixture.activity['cursor']['offset'] += 1
        expect(second).to_have_count(0, timeout=15000)
        scope = dict(type='session', sessionId=LONG, toolCallId=None)
        fields = [
            dict(name='count', title='Count', description=None, required=True,
                kind=dict(type='integer', default='9223372036854775807', minimum='-9223372036854775808', maximum='9223372036854775807')),
            dict(name='ratio', title='Ratio', description=None, required=True, kind=dict(type='number', default=1.5, minimum=0, maximum=2)),
            dict(name='enabled', title='Enabled', description=None, required=True, kind=dict(type='boolean', default=False)),
            dict(name='targets', title='Targets', description=None, required=True, kind=dict(type='multiSelect', default=['a'], minItems=1, maxItems=2,
                options=[dict(value='a', title='Target A', description=None), dict(value='b', title='Target B', description=None)])),
        ]
        fixture.activity['activity']['pendingActions'] = [
            dict(actionId='form', callId='form', state='pending', externalScope=scope, params=dict(type='externalForm',
                params=dict(title='External build form', message='Supply build settings.', description=None, scope=scope, fields=fields))),
            dict(actionId='url', callId='url', state='pending', externalScope=scope, params=dict(type='externalUrl',
                params=dict(message='Connect the external account', url='https://example.invalid/authorize', elicitationId='url-interaction', scope=scope))),
        ]
        fixture.activity['cursor']['offset'] += 1
        form = panel.get_by_role('form', name='External build form', exact=True)
        expect(form.get_by_role('textbox', name=re.compile('^Count'))).to_have_value('9223372036854775807', timeout=15000)
        form.scroll_into_view_if_needed()
        page.screenshot(path=str(REPORT / 'session-activity-form.png'))
        form.get_by_role('button', name='Submit form', exact=True).click()
        expect(form.get_by_role('button', name='Submit form', exact=True)).to_be_disabled()
        expect(panel.get_by_text('Response submitted; waiting for Agent confirmation.', exact=True)).to_be_visible()
        assert fixture.respond_requests[-1] == dict(generation=7, actionId='form', response=dict(type='externalForm', response=dict(type='accept', content={
            'count': dict(type='integer', value='9223372036854775807'), 'ratio': dict(type='number', value=1.5),
            'enabled': dict(type='boolean', value=False), 'targets': dict(type='multiSelect', value=['a']),
        }))), fixture.respond_requests[-1]
        fixture.activity['activity']['pendingActions'] = fixture.activity['activity']['pendingActions'][1:]
        fixture.activity['cursor']['offset'] += 1
        expect(form).to_have_count(0, timeout=15000)
        url = panel.get_by_role('region', name='External Agent interaction', exact=True)
        expect(url.get_by_role('link')).to_have_attribute('href', 'https://example.invalid/authorize')
        url.get_by_role('button', name='Agree to continue', exact=True).click()
        expect(panel.get_by_text('Response submitted; waiting for Agent confirmation.', exact=True)).to_be_visible()
        assert len(context.pages) == 1, 'URL consent must not open the external page automatically'
        assert fixture.respond_requests[-1] == dict(generation=7, actionId='url', response=dict(type='externalUrl', response=dict(type='accept')))
        fixture.activity['activity']['pendingActions'] = []
        fixture.activity['cursor']['offset'] += 1
        expect(url).to_have_count(0, timeout=15000)
        fixture.activity['activity']['pendingActions'] = [
            dict(actionId='question', callId='question-call', state='pending', externalScope=dict(type='session', sessionId='child', toolCallId='child-tool'),
                params=dict(type='question', params=dict(header='Child confirmation', question='Continue child check?',
                    options=[dict(id='continue', label='Continue child check', description='Continue this check.')]))),
            dict(actionId='sandbox', callId='sandbox-call', state='pending', externalScope=dict(type='operation', operationId='host-operation'),
                params=dict(type='sandboxApproval', params=dict(toolName='Bash', reason='riskyCommand',
                    presentation=dict(type='command', command='echo review', cwd='/workspace'), availableDecisions=['allowOnce', 'deny', 'cancel']))),
            dict(actionId='dynamic', callId='dynamic-call', state='pending', externalScope=dict(type='operation', operationId='host-operation'),
                params=dict(type='dynamicToolResult', params=dict(toolName='Host operation'))),
        ]
        fixture.activity['cursor']['offset'] += 1
        question = panel.locator('[data-session-action-id="question"]')
        expect(question.get_by_text('Background agent', exact=True)).to_be_visible(timeout=15000)
        expect(question.get_by_text('Session child', exact=True)).to_be_visible()
        question.get_by_role('button', name=re.compile('^Continue child check')).click()
        expect(question.get_by_role('status')).to_have_text('Response submitted; waiting for Agent confirmation.')
        assert fixture.respond_requests[-1] == dict(generation=7, actionId='question', response=dict(type='question', response=dict(type='selectedOption', optionId='continue')))
        fixture.activity['activity']['pendingActions'] = fixture.activity['activity']['pendingActions'][1:]
        fixture.activity['cursor']['offset'] += 1
        expect(question).to_have_count(0, timeout=15000)
        sandbox = panel.locator('[data-session-action-id="sandbox"]')
        expect(sandbox.get_by_text('Operation host-operation', exact=True)).to_be_visible()
        sandbox.get_by_role('button', name='Deny', exact=True).click()
        expect(sandbox.get_by_role('status')).to_have_text('Response submitted; waiting for Agent confirmation.')
        assert fixture.respond_requests[-1] == dict(generation=7, actionId='sandbox', response=dict(type='sandboxApproval', response='deny'))
        fixture.activity['activity']['pendingActions'] = fixture.activity['activity']['pendingActions'][1:]
        fixture.activity['cursor']['offset'] += 1
        expect(sandbox).to_have_count(0, timeout=15000)
        dynamic = panel.locator('[data-session-action-id="dynamic"]')
        dynamic.get_by_role('textbox', name='Tool output', exact=True).fill('Exact host result')
        dynamic.get_by_role('button', name='Submit failed result', exact=True).click()
        expect(dynamic.get_by_role('status')).to_have_text('Response submitted; waiting for Agent confirmation.')
        assert fixture.respond_requests[-1] == dict(generation=7, actionId='dynamic', response=dict(type='dynamicToolResult', response=dict(output='Exact host result', success=False)))
        fixture.activity['activity']['pendingActions'] = []
        fixture.activity['cursor']['offset'] += 1
        expect(dynamic).to_have_count(0, timeout=15000)
        expect(overview).to_have_text(re.compile('^Worked'))
        expect(page.get_by_test_id('waiting-messages')).to_have_count(0)
        panel.get_by_text('External message snapshots', exact=True).click()
        assert not errors, errors
        panel.locator('h2').scroll_into_view_if_needed()
        page.screenshot(path=str(REPORT / 'session-activity.png'))
        fixture.activity['activity'].update(connection='disconnected', foreground='unknown', background=None)
        fixture.activity['cursor']['offset'] += 1
        expect(panel.get_by_text('The external Agent disconnected. Showing its last known activity.', exact=True)).to_be_visible(timeout=15000)
        expect(panel.get_by_role('button', name=re.compile('^Stop '))).to_have_count(0)
        expect(child.get_by_text('Native child answer', exact=True)).to_be_visible()
        panel.locator('h2').scroll_into_view_if_needed()
        page.screenshot(path=str(REPORT / 'session-activity-disconnected.png'))
        REPORT.joinpath('session-activity.json').write_text(json.dumps(fixture.activity, indent=2))
        result = dict(foregroundSettled=True, pollingAfterCompletion=True, refreshSnapshot=True,
            replacementOutput=True, cancellationAcknowledgedOnly=True, singleTargetIsolation=True,
            independentPermissionResponses=True, nativeChildActivity=True, typedFormResponse=True, urlConsentOnly=True,
            scopedHostQuestionsAndTools=True, canonicalRichOutput=True, richManagedOutput=True, externalReferences=True,
            exactVendorPresentation=True, fileOperationMetadata=True, explicitTruncation=True, disconnectedInspection=True, outputFileReads=fixture.file_requests,
            activityReads=fixture.activity_requests,
            cancelRequests=fixture.cancel_requests, permissionResponses=fixture.respond_requests, pageErrors=errors)
        REPORT.joinpath('session-activity-acceptance.json').write_text(json.dumps(result, indent=2))
        return result
    finally:
        fixture.stopped.set(); context.close(); events.shutdown(); events.server_close()


def main():
    REPORT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='talos-turn-json-') as home:
        port = free_port()
        config = yaml.safe_load((ROOT / 'conf/talos-dev.yaml').read_text())
        config['gateway'].update(host='127.0.0.1', port=port, auth=False)
        config['llm'].update(provider='json-fixture', model='opaque-7f82', custom_providers={
            'json-fixture': dict(name='JSON fixture', protocol='chat', api_key='local-unused',
                base_url='http://127.0.0.1:1/v1', models=[model('chat', 'protocol_default')])})
        config['agent']['inner_model'] = {'provider': 'json-fixture', 'id': 'opaque-7f82'}
        config_path = Path(home) / 'talos.yaml'
        config_path.write_text(yaml.safe_dump(config))
        env = {**os.environ, 'TALOS_HOME': home, 'TALOS_CONFIG': str(config_path),
               'TALOS_RESOURCE_DIR': str(ROOT), 'TALOS_WEBUI_DIR': str(ROOT / 'talos-app/web/dist')}
        with REPORT.joinpath('server.log').open('w') as log:
            server = subprocess.Popen([os.environ['TALOS_E2E_SERVER_BIN']], env=env, stdout=log, stderr=log)
            try:
                origin = f'http://127.0.0.1:{port}'
                for _ in range(200):
                    try:
                        with urllib.request.urlopen(origin + '/health', timeout=1): break
                    except OSError:
                        assert server.poll() is None, 'Server exited; inspect server.log'
                        time.sleep(0.1)
                else: raise AssertionError('Server startup timed out')
                with sync_playwright() as playwright:
                    browser = playwright.chromium.launch(executable_path=os.environ.get('TALOS_E2E_CHROME_BIN',
                        '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'), headless=True)
                    try:
                        results = []
                        for steps in (8, 500, 3000):
                            result = profile(browser, origin, steps)
                            results.append(result)
                            REPORT.joinpath('performance.json').write_text(json.dumps(results, indent=2))
                            print(json.dumps({key: value for key, value in result.items() if key != 'longTasks'}), flush=True)
                        print(json.dumps(activity_profile(browser, origin)), flush=True)
                    finally: browser.close()
                print('CASE running_turn_json PASS cold_offset=true content_exact=true navigation=responsive quiet_tool_timer=true session_activity=true')
            finally:
                server.terminate()
                try: server.wait(timeout=15)
                except subprocess.TimeoutExpired: server.kill(); server.wait()


if __name__ == '__main__': main()
