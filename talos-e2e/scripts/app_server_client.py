"""Sequential JSON-RPC client for isolated stdio app-server scenarios."""
import asyncio
from contextlib import asynccontextmanager
import json

TIMEOUT = 30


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
            'capabilities': {'protocol_version': {'major': 0, 'minor': 6},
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
