"""JSON-driven single-Turn load acceptance in the production Web UI.

Session views and SSE are explicit contract fixtures; Computer selection
and static assets use the real Server. No model or production data.
"""
import argparse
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
PAGED = 'json-paged-session'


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
        self.history_requests = []
        self.action_responses = []
        self.action_routes = []
        self.paged_events = []
        self.paged_turns = 60
        self.fail_older = False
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

    def emit_text(self, block_id, kind, text):
        index = len(self.events) + 1
        seq = OFFSET + index
        self.events.append(dict(eventId=f'ev_{seq:020d}', eventSeq=seq, persistedAt=int(time.time()),
            event={'type': 'agent', 'data': {'identity': self.turn['identity'],
                'sequence': SEQUENCE + index, 'occurredAt': int(time.time()),
                'payload': {'type': 'messageBlockDelta', 'data': {'messageId': 'live',
                    'blockId': block_id, 'delta': {'type': kind, 'data': text}}}}}))
        target = next(entry for entry in self.turn['messages'][-1]['blocks'] if entry['blockId'] == block_id)
        target['content']['data']['text'] = text if kind == 'textSnapshot' else target['content']['data']['text'] + text
        self.turn.update(lastEventId=self.events[-1]['eventId'], lastEventSeq=seq, lastSequence=SEQUENCE + index)
        self.refresh()


def event_handler(fixture):
    class Events(BaseHTTPRequestHandler):
        def log_message(self, *_args): pass
        def do_GET(self):
            query = parse_qs(urlparse(self.path).query)
            cursor = query.get('after_event_id', [''])[0]
            idle = urlparse(self.path).path == '/idle'
            paged = urlparse(self.path).path == '/paged'
            if not idle: fixture.requests.append(cursor)
            after = int(cursor.removeprefix('ev_') or 0)
            if not idle and not paged and after < OFFSET: fixture.stale.append(cursor)
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.send_header('Access-Control-Allow-Origin', '*')
            self.end_headers()
            try:
                while not fixture.stopped.wait(0.05):
                    for event in [] if idle else fixture.paged_events if paged else fixture.events:
                        if event['eventSeq'] <= after: continue
                        raw = json.dumps(event)
                        self.wfile.write(f'event: timeline/message/block/delta\nid: {event["eventId"]}\ndata: {raw}\n\n'.encode())
                        after = event['eventSeq']
                    self.wfile.write(b': keepalive\n\n')
                    self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError): pass
    return Events


def session(identity, fixture):
    return dict(id=identity, title={LONG: 'Long JSON session', SHORT: 'Short JSON session', PAGED: 'Paged JSON session'}[identity],
        nodeId='embedded', sessionKind='standard', userId='anonymous', sourceType='http', sourceProvider='http',
        modelSelection={'modelRef': {'provider': 'json-fixture', 'id': 'opaque-7f82'}, 'reasoningEffort': None},
        configuredDefaultMode='fullAccess', effectiveMode='fullAccess', createdAt=int(time.time() * 1000) - 10800000,
        lastActivity=int(time.time() * 1000), messageCount=len(fixture.turn['messages']) if identity == LONG else 0,
        usage={'tokens': fixture.turn['metrics']['usage'], 'context': None}, projectId=None, currentDirectory=None)


def route_content(route, fixture, event_origin):
    parsed = urlparse(route.request.url)
    path = parsed.path
    if path == '/v1/sessions':
        body = {'sessions': [{**session(identity, fixture), 'hasActiveTurn': identity == LONG} for identity in (LONG, SHORT, PAGED)]}
    elif path in (f'/v1/sessions/{LONG}', f'/v1/sessions/{SHORT}', f'/v1/sessions/{PAGED}'):
        body = {'session': session(path.rsplit('/', 1)[1], fixture)}
    elif path.endswith('/active-turn'):
        if LONG in path:
            route.fulfill(body=fixture.raw, content_type='application/json'); return
        body = {'activeTurn': None, 'lastCompletedEventSeq': (605 if fixture.paged_events else 600) if PAGED in path else 0, 'latestEventId': None}
    elif path.endswith('/history'):
        body = {'data': [], 'nextCursor': None, 'lastStableEventId': None}
        if PAGED in path:
            query = parse_qs(parsed.query)
            assert query.get('sort') == ['desc'], query
            cursor = query.get('cursor', [None])[0]
            fixture.history_requests.append(cursor)
            if cursor and fixture.fail_older:
                fixture.fail_older = False
                route.fulfill(status=503, json={'status': 'error', 'error': {'code': 'serviceUnavailable', 'message': 'Fixture unavailable', 'localization': None}})
                return
            end = int(cursor.removeprefix('older_')) if cursor else fixture.paged_turns
            limit = int(query.get('limit', ['20'])[0])
            first = max(0, end - limit)
            body = {'data': [history_turn(index, fixture) for index in range(end, first, -1)],
                    'nextCursor': f'older_{first}' if first else None, 'lastStableEventId': f'ev_{end * 10:020d}'}
    elif path.endswith('/events'):
        if PAGED in path:
            route.continue_(url=event_origin + '/paged?' + parsed.query); return
        if LONG in path:
            route.continue_(url=event_origin + '/events?' + parsed.query); return
        route.continue_(url=event_origin + '/idle'); return
    elif path == '/v1/files/output-image/content':
        fixture.requests.append(path)
        body = {'file': {'fileId': 'output-image', 'scope': {'type': 'personal'},
            'originalFilename': 'Result.png', 'mimeType': 'image/png', 'sizeBytes': 68,
            'tags': [], 'metadata': {}, 'createdAt': 1, 'updatedAt': 1},
            'dataBase64': 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jSdYAAAAASUVORK5CYII='}
    elif path == '/v1/turns/input':
        fixture.action_responses.append(route.request.post_data_json)
        fixture.action_routes.append(route)
        if len(fixture.action_routes) < 2: return
        for pending in fixture.action_routes:
            request = pending.request.post_data_json
            pending.fulfill(json={'status': 'success', 'data': {
                'requestId': 'reply-' + request['input']['actionId'], 'identity': request['identity'],
                'messageId': 'reply-' + request['input']['actionId']}})
        return
    elif path == '/v1/automation/read':
        body = {'sessionId': route.request.post_data_json['sessionId'], 'goal': None, 'loops': []}
    elif path.startswith('/v1/message-queue/'):
        body = {'revision': 1, 'maxMessages': 100, 'messages': []}
    else:
        route.continue_(); return
    route.fulfill(json={'status': 'success', 'data': body})


def history_turn(index, fixture):
    started = int(time.time()) - 1000 + index
    turn_id = f'paged-{index}'
    def message(role, content):
        return dict(messageId=f'{role}-{index}', turnId=turn_id, role=role, status='completed',
                    createdAt=started, completedAt=started, blocks=[dict(blockId=f'{role}-{index}', status='completed',
                    startedAt=started, completedAt=started, content=content)])
    messages = [message('user', {'type': 'userContent', 'data': {'type': 'text', 'text': f'Question for Turn {index}: inspect the retained history'}}),
                message('agent', {'type': 'assistantText', 'data': {'phase': 'finalAnswer', 'text': f'Final answer for Turn {index}. ' + 'This result remains available when loading earlier turns. ' * 12}})]
    return dict(automationInput=None, identity={'sessionId': PAGED, 'turnId': turn_id}, precedingNotices=[], notices=[],
                completedEventSeq=index * 10, completedAt=started, result={'status': 'completed', 'result': {
                    'messages': messages, 'metrics': fixture.turn['metrics'], 'completion': {'stopReason': 'endTurn'}}})


def finish_paged_turn(fixture):
    turn = history_turn(61, fixture)
    messages = turn['result']['result']['messages']
    payloads = [('turnStarted', {}), ('messageCompleted', messages[0]), ('messageCompleted', messages[1]),
                ('metricsUpdated', fixture.turn['metrics']), ('turnCompleted', {'stopReason': 'endTurn'})]
    fixture.paged_events = [dict(eventId=f'ev_{601 + index:020d}', eventSeq=601 + index, persistedAt=1000,
        event={'type': 'agent', 'data': {'identity': turn['identity'], 'sequence': index + 1,
               'occurredAt': 1000, 'payload': {'type': kind, 'data': body}}}) for index, (kind, body) in enumerate(payloads)]
    fixture.paged_turns = 61


def paged_history_profile(browser, origin):
    fixture = Data(0)
    events = ThreadingHTTPServer(('127.0.0.1', 0), event_handler(fixture))
    events.daemon_threads = True
    threading.Thread(target=events.serve_forever, daemon=True).start()
    context = browser.new_context(viewport={'width': 1280, 'height': 900}, reduced_motion='reduce')
    context.add_init_script('localStorage.setItem("talos-web-ui",JSON.stringify({state:{locale:"en",uiTheme:"light"},version:0}))')
    page = context.new_page()
    page.route('**/v1/**', lambda route: route_content(route, fixture, f'http://127.0.0.1:{events.server_port}'))
    page.route('https://fonts.googleapis.com/**', lambda route: route.abort())
    errors = []
    page.on('pageerror', lambda error: errors.append(str(error)))
    try:
        page.goto(origin + '/sessions/' + PAGED)
        anchors = page.locator('[data-history-anchor]')
        expect(anchors).to_have_count(20)
        assert fixture.history_requests == [None], fixture.history_requests
        finish_paged_turn(fixture)
        expect(anchors).to_have_count(21)
        expect(page.get_by_text('Question for Turn 61: inspect the retained history', exact=True)).to_be_visible()

        viewport = page.locator('[data-history-viewport]')
        target = page.locator('[data-history-anchor="user-paged-41-user-41"]')
        fixture.fail_older = True
        viewport.evaluate('element => { element.scrollTop = 0; }')
        expect(page.get_by_role('alert').filter(has_text='Earlier turns could not be loaded')).to_be_visible()
        expect(anchors).to_have_count(21)
        before = target.bounding_box()['y']
        page.get_by_role('button', name='Load earlier turns', exact=True).click()
        expect(anchors).to_have_count(41)
        assert abs(target.bounding_box()['y'] - before) < 3
        viewport.evaluate('element => { element.scrollTop = 0; }')
        expect(anchors).to_have_count(61)
        expect(page.get_by_role('button', name='Load earlier turns', exact=True)).to_have_count(0)
        assert not errors, errors
        assert fixture.requests and fixture.requests[0] == f'ev_{600:020d}', fixture.requests
        assert fixture.history_requests == [None, 'older_40', 'older_40', 'older_20'], fixture.history_requests
        result = dict(initialTurns=20, totalTurns=61, requests=fixture.history_requests,
                      incrementalHistoryReadCount=0, prependPositionPreserved=True, olderFailureRetried=True)
        REPORT.joinpath('history-paging.json').write_text(json.dumps(result, indent=2))
        return result
    finally:
        fixture.stopped.set(); context.close(); events.shutdown(); events.server_close()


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


def live_approval_profile(browser, origin):
    fixture = Data(0)
    blocks = fixture.turn['messages'][-1]['blocks']
    params = [
        ('first', {'type': 'sandboxApproval', 'params': {'toolName': 'first',
            'reason': 'networkAccess', 'presentation': {'type': 'network', 'scope': 'first.test'},
            'availableDecisions': ['allowOnce']}}),
        ('second', {'type': 'externalPermission', 'params': {
            'nativeSessionId': 'native-session', 'title': 'Run build', 'description': None,
            'subject': {'type': 'command', 'command': 'cargo build', 'cwd': '/workspace',
                'toolCallId': 'native-call', 'terminalId': 'native-terminal'},
            'options': [{'id': 'opaque:project-7', 'label': 'Remember project', 'kind': 'allowAlways'},
                {'id': 'opaque:deny-8', 'label': 'Skip build', 'kind': 'rejectOnce'}]}}),
    ]
    for action_id, action_params in params:
        blocks.append(dict(blockId=action_id, status='running', startedAt=int(time.time()), completedAt=None,
            content={'type': 'userAction', 'data': {
                'actionId': action_id, 'callId': action_id, 'state': 'pending', 'itemId': None,
                'params': action_params,
            }}))
    blocks.append(dict(blockId='snapshot-answer', status='running', startedAt=int(time.time()), completedAt=None,
        content={'type': 'assistantText', 'data': {'phase': 'finalAnswer', 'text': 'SNAPSHOT_OLD'}}))
    for key, content in [
        ('output-image', {'type': 'attachment', 'data': {'fileId': 'output-image',
            'mimeType': 'image/png', 'label': 'Result.png', 'role': 'assistant'}}),
        ('output-file', {'type': 'attachment', 'data': {'fileId': 'output-report',
            'mimeType': 'application/pdf', 'label': 'Build report', 'role': 'user'}}),
        ('resource', {'type': 'resourceReference', 'data': {'uri': 'mcp://docs/build',
            'mimeType': 'text/markdown', 'title': 'Build notes', 'role': 'reasoning'}}),
        ('unsafe-resource', {'type': 'resourceReference', 'data': {'uri': 'javascript:alert(1)',
            'mimeType': None, 'title': 'Unsafe source', 'role': 'assistant'}}),
        ('web-resource', {'type': 'resourceReference', 'data': {'uri': 'https://example.test/reference',
            'mimeType': None, 'title': 'Reference', 'role': 'assistant'}}),
    ]:
        blocks.append(dict(blockId=key, status='completed', startedAt=int(time.time()),
            completedAt=int(time.time()), content=content))
    fixture.refresh()
    events = ThreadingHTTPServer(('127.0.0.1', 0), event_handler(fixture))
    events.daemon_threads = True
    threading.Thread(target=events.serve_forever, daemon=True).start()
    context = browser.new_context(viewport={'width': 1280, 'height': 900})
    context.add_init_script('localStorage.setItem("talos-web-ui",JSON.stringify({state:{locale:"en",uiTheme:"light"},version:0}))')
    page = context.new_page()
    page.route('**/v1/**', lambda route: route_content(route, fixture, f'http://127.0.0.1:{events.server_port}'))
    page.route('https://fonts.googleapis.com/**', lambda route: route.abort())
    external_requests = []
    page.route('https://example.test/**', lambda route: (external_requests.append(route.request.url), route.abort()))
    try:
        page.goto(origin + '/sessions/' + LONG)
        first_panel = page.locator('[data-user-action="sandbox-approval"]')
        native_panel = page.locator('[data-user-action="external-permission"]')
        expect(first_panel).to_have_count(1)
        expect(native_panel).to_have_count(1)
        page.locator('[data-timeline-overview]').click()
        expect(native_panel).to_contain_text('cargo build')
        second = native_panel.get_by_role('button', name='Remember project Always allow this scope', exact=True)
        first = first_panel.get_by_role('button', name='Allow once', exact=True)
        second.click()
        expect(second).to_be_disabled()
        expect(first).to_be_enabled()
        first.click()
        expect(second).to_be_enabled()
        expect(first).to_be_enabled()
        assert [request['input']['actionId'] for request in fixture.action_responses] == ['second', 'first']
        assert all(request['identity'] == fixture.turn['identity'] for request in fixture.action_responses)
        assert fixture.action_responses[0]['input']['response'] == {
            'type': 'externalPermission', 'response': {'type': 'selectedOption', 'optionId': 'opaque:project-7'}}
        expect(page.get_by_text('SNAPSHOT_OLD', exact=True)).to_be_visible()
        fixture.emit_text('snapshot-answer', 'textSnapshot', 'SNAPSHOT_EDITED')
        expect(page.get_by_text('SNAPSHOT_EDITED', exact=True)).to_be_visible()
        expect(page.get_by_text('SNAPSHOT_OLD', exact=True)).to_have_count(0)
        fixture.emit_text('snapshot-answer', 'textSnapshot', '')
        expect(page.get_by_text('SNAPSHOT_EDITED', exact=True)).to_have_count(0)
        fixture.emit_text('snapshot-answer', 'text', 'SNAPSHOT_FINAL')
        expect(page.get_by_text('SNAPSHOT_FINAL', exact=True)).to_be_visible()
        page.reload()
        expect(page.get_by_text('SNAPSHOT_FINAL', exact=True)).to_be_visible()
        expect(page.get_by_role('link', name='Build report', exact=True)).to_be_visible()
        expect(page.get_by_text('User attachment', exact=True)).to_be_visible()
        expect(page.get_by_role('link', name='Build notes', exact=True)).to_have_count(0)
        expect(page.get_by_role('link', name='Unsafe source', exact=True)).to_have_count(0)
        expect(page.get_by_text('mcp://docs/build', exact=True)).to_be_visible()
        expect(page.get_by_role('link', name='Reference', exact=True)).to_have_attribute('href', 'https://example.test/reference')
        preview = page.get_by_role('button', name='Preview Result.png', exact=True)
        expect(preview).to_be_visible()
        preview.click()
        expect(page.get_by_role('dialog')).to_be_visible()
        page.get_by_role('button', name='Close image preview', exact=True).click()
        expect(page.get_by_role('dialog')).not_to_be_visible()
        assert '/v1/files/output-image/content' in fixture.requests
        assert not external_requests, external_requests
        page.screenshot(path=str(REPORT / 'live-approvals.png'))
        return {'liveApprovals': 'PASS', 'replyOrder': ['second', 'first'], 'collapsedActionsReachable': True, 'textSnapshotReplaceClearReload': True, 'managedImagePreview': True, 'outputReferencesReload': True, 'externalResourcesNotFetched': True}
    finally:
        fixture.stopped.set(); context.close(); events.shutdown(); events.server_close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--case', choices=('running-turn', 'live-approvals'), default='running-turn')
    selected = parser.parse_args().case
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
                        if selected == 'live-approvals':
                            print(json.dumps(live_approval_profile(browser, origin)), flush=True)
                        else:
                            results = []
                            print(json.dumps(paged_history_profile(browser, origin)), flush=True)
                            for steps in (8, 500, 3000):
                                result = profile(browser, origin, steps)
                                results.append(result)
                                REPORT.joinpath('performance.json').write_text(json.dumps(results, indent=2))
                                print(json.dumps({key: value for key, value in result.items() if key != 'longTasks'}), flush=True)
                    finally: browser.close()
                print(f'CASE {selected} PASS')
            finally:
                server.terminate()
                try: server.wait(timeout=15)
                except subprocess.TimeoutExpired: server.kill(); server.wait()


if __name__ == '__main__': main()
