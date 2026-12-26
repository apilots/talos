"""Two stdio app-servers, one home. The model cannot finish A until B settles."""
import asyncio
from contextlib import asynccontextmanager
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
import time
from uuid import uuid4

import yaml

from automation_model_fixture import PROVIDER, prepare
from model_protocol_fixture import chat_chunks

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "talos-rs/crates/common/llm/mock/python"))
from mockllm import MockLlmServer

FIRST, REJECTED, PARALLEL, REUSE = (f"ownership-probe-{n}" for n in range(4))
TIMEOUT = 30


class SharedModelState:
    def __init__(self):
        self.calls = []
        self.entered = threading.Event()
        self.release = threading.Event()
        self._lock = threading.Lock()

    def handle(self, req):
        body = req['body']
        if not body.get('stream'):
            return {'text': '{"operation":"noop"}'}
        user = next(m for m in reversed(body['messages']) if m['role'] == 'user')
        prompt = next(p for p in (FIRST, REJECTED, PARALLEL, REUSE) if p in json.dumps(user))
        with self._lock:
            self.calls.append(prompt)
        if prompt == FIRST:
            self.entered.set()
            if not self.release.wait(4 * TIMEOUT):
                return {'status': 504, 'json': {'error': 'gate timeout'}}
        return {'sse': chat_chunks(prompt, 'off', True)}

class Refused(Exception):
    pass


@asynccontextmanager
async def client(binary, env, name):
    proc = await asyncio.create_subprocess_exec(binary, cwd=env['HOME'], env=env,
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        limit=8 * 1024 * 1024)
    seq = 0

    async def request(method, params):
        nonlocal seq
        seq += 1
        proc.stdin.write((json.dumps(dict(jsonrpc='2.0', id=seq, method=method, params=params)) + '\n').encode())
        await proc.stdin.drain()
        while True:
            line = await proc.stdout.readline()
            if not line:
                raise AssertionError(f'{name}: exited {await proc.wait()} during {method}')
            response = json.loads(line)
            if 'method' in response:  # Unsolicited timeline notifications
                continue
            assert response['id'] == seq and 'error' not in response, (name, method, response.get('error'))
            result = response['result']
            if result['status'] != 'success':
                raise Refused(result['error'])
            return result['data']

    async def rpc(method, params):
        try:
            return await asyncio.wait_for(request(method, params), TIMEOUT)
        except asyncio.TimeoutError as exc:
            raise AssertionError(f'{name}: timeout during {method}') from exc

    try:
        await rpc('initialize', {'client_info': {'name': name, 'version': '1', 'kind': 'sdk'},
            'capabilities': {'protocol_version': {'major': 0, 'minor': 5},
                             'supports_server_requests': False, 'supports_event_replay': True}})
        proc.stdin.write(b'{"jsonrpc":"2.0","method":"initialized"}\n')
        await proc.stdin.drain()
        yield rpc, proc
        if proc.returncode is None:
            proc.stdin.close()
            assert await asyncio.wait_for(proc.wait(), TIMEOUT) == 0, f'{name}: shutdown failed'
    finally:
        if proc.returncode is None:
            proc.kill()
            await proc.wait()


async def start(rpc, session, text):
    return (await rpc('turn/start', {'providerKind': 'kernel', 'sessionId': session, 'input': {
        'content': [{'type': 'text', 'text': text}]}}))['turnId']


async def wait_for_history(rpc, session, count):
    deadline = time.monotonic() + TIMEOUT
    while True:
        turns = (await rpc('session/history', {'sessionId': session, 'limit': 10}))['data']
        if len(turns) >= count:
            return turns
        assert time.monotonic() < deadline, f'expected {count} turns in {session}'
        await asyncio.sleep(.05)


async def check_history(rpc, session, expected):
    turns = await wait_for_history(rpc, session, len(expected))
    assert [t['identity']['turnId'] for t in turns] == [tid for tid, _ in expected]
    for turn, (_, prompt) in zip(turns, expected):
        result = turn['result']
        assert result['status'] == 'completed', (prompt, result['status'])
        messages = result['result']['messages']
        assert [b['content']['data']['text'] for m in messages if m['role'] == 'user'
                for b in m['blocks'] if b['content']['type'] == 'userContent'] == [prompt]
        assistant = [m for m in messages if m['role'] == 'agent']
        assert f'PROTOCOL_OK:{prompt}' in json.dumps(assistant), (prompt, json.dumps(messages))


async def check_subscription(proc, subscription_id):
    # No request is in flight. Read the existing stream without a recovery call.
    terminal = False
    while line := await proc.stdout.readline():
        response = json.loads(line)
        params = response.get('params', {})
        if params.get('subscriptionId') != subscription_id:
            continue
        if response['method'] == 'timeline/turn/completed':
            assert not terminal, 'duplicate terminal event'
            terminal = True
        elif response['method'] == 'subscription/terminated':
            assert terminal and params['reason'] == 'completed', response
            return
    raise AssertionError('app-server exited before subscription closed')


async def check_peer_loop_stop(one, two, second_process, session):
    before = await one('timeline/recover', {'sessionId': session})
    await one('automation/execute', {'sessionId': session, 'action': {
        'target': 'loop', 'action': {'type': 'create', 'prompt': 'Idle Loop',
                                    'schedule': {'type': 'fixedInterval', 'minutes': 60}}}})
    snapshot = await two('automation/read', {'sessionId': session})
    [loop] = snapshot['loops']
    loop_id = loop['id']
    subscription = await two('event/subscribe', {'sessionId': session})
    assert subscription['subscriptionId'], subscription
    await one('automation/execute', {'sessionId': session, 'action': {
        'target': 'loop', 'action': {'type': 'stop', 'loopId': loop_id}}})

    async def wait_for_change():
        while line := await second_process.stdout.readline():
            notification = json.loads(line)
            if notification.get('method') == 'automation/changed':
                assert notification['params']['sessionId'] == session, notification
                assert notification['params']['subscriptionId'] == subscription['subscriptionId'], notification
                return
        raise AssertionError('observer exited before receiving the Loop update')

    await asyncio.wait_for(wait_for_change(), TIMEOUT)
    snapshot = await two('automation/read', {'sessionId': session})
    assert not snapshot['loops'], snapshot
    after = await two('timeline/recover', {'sessionId': session})
    assert after == before, (before, after)
    print('PASS observing process receives idle Loop stop without a new Timeline event', flush=True)


async def exercise(binary, env_first, env_second, fixture):
    a, b = str(uuid4()), str(uuid4())
    async with client(binary, env_first, 'first-client') as (one, first_process):
        first = await start(one, a, FIRST)
        assert await asyncio.to_thread(fixture.entered.wait, TIMEOUT), 'A did not reach the loopback model'
        print('A reached the model; starting second app-server', flush=True)
        async with client(binary, env_second, 'second-client') as (two, second_process):
            for rpc in (one, two):
                view = await rpc('timeline/recover', {'sessionId': a})
                assert view['activeTurn']['identity'] == {'sessionId': a, 'turnId': first}
            # A live TUI uses messageQueue/add; a direct client uses turn/start.
            for method in ('turn/start', 'messageQueue/add'):
                try:
                    params = {'sessionId': a, 'input': {'content': [{'type': 'text', 'text': REJECTED}]}}
                    if method == 'turn/start':
                        params['providerKind'] = 'kernel'
                    await two(method, params)
                except Refused as error:
                    detail, = error.args
                    assert detail['code'] == 'sessionHeld', detail
                    owner = detail['localization']
                    assert (owner['sessionId'], owner['ownerKind'], owner['pid']) == (a, 'server', first_process.pid), owner
                else:
                    raise AssertionError(f'competing {method} admitted')
            assert not (await two('messageQueue/list', {'sessionId': a}))['messages']
            own_queue = await one('messageQueue/add', {'sessionId': a, 'input': {
                'content': [{'type': 'text', 'text': 'queued locally'}]}})
            [queued] = own_queue['messages']
            await one('messageQueue/delete', {'sessionId': a, 'messageId': queued['id']})
            # A viewer can close gracefully while a foreign Turn is still in the model.
            async with client(binary, env_second, 'closing-viewer') as (viewer, _):
                view = await viewer('timeline/recover', {'sessionId': a})
                assert view['activeTurn']['identity']['turnId'] == first
            parallel = await start(two, b, PARALLEL)
            await check_history(two, b, [(parallel, PARALLEL)])
            active = (await one('session/active_turn', {'sessionId': a}))['activeTurn']
            assert active['identity']['turnId'] == first
            assert REJECTED not in json.dumps(active['messages'])
            sub = await two('event/subscribe', {
                'sessionId': a, 'turnId': first, 'closeOnTerminal': True})
            fixture.release.set()
            await asyncio.wait_for(check_subscription(second_process, sub['subscriptionId']), TIMEOUT)
            reused = await start(two, a, REUSE)
            for rpc in (two, one):
                await check_history(rpc, a, [(first, FIRST), (reused, REUSE)])
            assert fixture.calls == [FIRST, PARALLEL, REUSE], fixture.calls
            print('PASS both opened live A; sessionHeld, no extra message; B completed before A release; '
                  'second client reused A; exact history visible on both')

            await check_peer_loop_stop(one, two, second_process, b)

            fixture.entered.clear()
            fixture.release.clear()
            interrupted_session = str(uuid4())
            interrupted = await start(one, interrupted_session, FIRST)
            assert await asyncio.to_thread(fixture.entered.wait, TIMEOUT)
            first_process.kill()
            await first_process.wait()
            fixture.release.set()
            successor = await start(two, interrupted_session, REUSE)
            turns = await wait_for_history(two, interrupted_session, 2)
            assert [(t['identity']['turnId'], t['result']['status']) for t in turns] == [
                (interrupted, 'failed'), (successor, 'completed')]
            assert fixture.calls == [FIRST, PARALLEL, REUSE, FIRST, REUSE], fixture.calls
            print('PASS peer received the terminal event '
                  'and continued an interrupted Session after its owner exited')


def main():
    binary = Path(sys.argv[1]).resolve(strict=True)
    fixture = SharedModelState()
    with tempfile.TemporaryDirectory(prefix='talos-ownership-') as directory, \
            MockLlmServer(fixture.handle) as first_model, \
            MockLlmServer(fixture.handle) as second_model:
        home = Path(directory)
        first_path = home / 'talos.yaml'
        prepare(ROOT / 'conf/talos-dev.yaml', first_path, first_model.port)
        config = yaml.safe_load(first_path.read_text())
        config['agent']['kernel']['plugins']['sources'] = []
        config['llm']['custom_providers'][PROVIDER]['http_timeouts']['response_secs'] = 5 * TIMEOUT
        first_path.write_text(yaml.safe_dump(config))
        second_path = home / 'talos-second.yaml'
        config['llm']['custom_providers'][PROVIDER]['base_url'] = f'http://127.0.0.1:{second_model.port}/v1'
        second_path.write_text(yaml.safe_dump(config))
        base_env = {'HOME': directory, 'TALOS_HOME': directory, 'PATH': os.defpath,
                    'TALOS_RESOURCE_DIR': str(ROOT)}
        env_first = {**base_env, 'TALOS_CONFIG': str(first_path)}
        env_second = {**base_env, 'TALOS_CONFIG': str(second_path)}
        try:
            asyncio.run(exercise(binary, env_first, env_second, fixture))
        finally:
            fixture.release.set()


if __name__ == '__main__':
    main()
