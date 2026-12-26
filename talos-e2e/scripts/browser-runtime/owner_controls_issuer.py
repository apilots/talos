"""Disposable two-account Cloud device contract inside the packaged Server container."""

from http import HTTPStatus
from html import escape
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import threading
import time
from urllib.parse import parse_qs, urlsplit
import uuid

import yaml

from e2e_net import TlsTcpProxy, allocate_ephemeral_port
from fixture import ACCOUNTS, Fixture, TOKEN, data, http, wait
from lifecycle import stop_processes

QA_TOKEN = 'browser-contract-bob'
ACCOUNTS[TOKEN] = {**ACCOUNTS[TOKEN], 'role': 'admin', 'type': 'max'}
USERS = {'Administrator': ACCOUNTS[TOKEN], 'Standard user': ACCOUNTS[QA_TOKEN]}


class DeviceIssuer(Fixture):
    # Session lookups and approval are test-only. Every product client still
    # completes its normal device flow and gets its own opaque credential.
    sessions = {}

    def do_GET(self):
        url = urlsplit(self.path)
        if url.path != '/device':
            return super().do_GET()
        query = parse_qs(url.query)
        session = query.get('session_id', [None])[0]
        record = self.sessions.get(session)
        if record is None:
            return self.reply({'error': 'unknown device session'}, HTTPStatus.NOT_FOUND)
        chosen = query.get('account', [None])[0]
        if chosen in USERS:
            token = uuid.uuid4().hex
            ACCOUNTS[token] = USERS[chosen]
            record['token'] = token
            return self.reply({'status': 'approved'})
        buttons = ''.join(f'<button name="account" value="{name}">{name}</button>' for name in USERS)
        body = (f'<form action="/device"><input type="hidden" name="session_id" '
                f'value="{escape(session)}">{buttons}</form>').encode()
        self.send_bytes(HTTPStatus.OK, body, 'text/html; charset=utf-8')

    def do_POST(self):
        if self.path not in ('/v1/auth/device/start', '/v1/auth/device/poll'):
            return super().do_POST()
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        if self.path.endswith('/start'):
            session = uuid.uuid4().hex
            code = uuid.uuid4().hex
            self.sessions[session] = {'code': code, 'token': None}
            uri = os.environ['OWNER_CONTROLS_ISSUER'] + '/device'
            return self.reply({'session_id': session, 'device_code': code, 'user_code': 'OWNER-E2E',
                'verification_uri': uri, 'verification_uri_complete': f'{uri}?session_id={session}',
                'expires_at_ms': int(time.time() * 1000) + 60_000, 'interval_ms': 100})
        record = self.sessions.get(request.get('session_id'))
        if not record or record['code'] != request.get('device_code'):
            return self.reply({'status': 'expired'})
        token = record['token']
        if token is None:
            return self.reply({'status': 'pending', 'interval_ms': 100})
        user = ACCOUNTS[token]
        self.reply({'status': 'approved', 'auth': {'access_token': token, 'user': user,
            'token_type': 'Bearer', 'expires_at_ms': int(time.time() * 1000) + 600_000,
            'capabilities': {'is_admin': user['role'] == 'admin', 'role': user['role'],
                             'scopes': ['talos:runtime']}}})


if __name__ == '__main__':
    issuer = ThreadingHTTPServer(('0.0.0.0', 18080), DeviceIssuer)
    threading.Thread(target=issuer.serve_forever, daemon=True).start()

    connections_home = Path('/home/talos/.talos-connections')
    connections_conf = connections_home / 'conf/talos-connections.yaml'
    connections_conf.parent.mkdir(parents=True, exist_ok=True)
    from connections_fixture import write_connections_config
    product = yaml.safe_load(Path('/fixture/talos.yaml').read_text())
    connections_conf = write_connections_config(connections_home, product, port=8080,
        base_url=product['connections']['base_url'], host=product['gateway']['host'])
    connections_profile = yaml.safe_load(connections_conf.read_text())
    connections_profile['connections']['allowed_origins'] = [os.environ['OWNER_CONTROLS_WEB_ORIGIN']]
    connections_conf.write_text(yaml.safe_dump(connections_profile, sort_keys=False))
    connections_env = dict(os.environ, TALOS_HOME=str(connections_home), TALOS_CONNECTIONS_CONFIG=str(connections_conf))
    connections = subprocess.Popen(['talos-connections'], env=connections_env)
    tls_proxy = TlsTcpProxy(Path('/fixture/tls.crt'), Path('/fixture/tls.key'), 8080, host='127.0.0.1', port=0)
    try:
        conn_url = 'http://127.0.0.1:8080'
        wait(lambda: http(conn_url + '/health').get('status') == 'healthy', 'Packaged talos-connections startup')
        created = data(http(conn_url + '/v1/computers', {
            'displayName': 'Packaged server node',
            'credentialExpiresAt': int(time.time()) + 3600,
        }))
        server_conf = Path(os.environ['TALOS_CONFIG'])
        server_conf.parent.mkdir(parents=True, exist_ok=True)
        cred_file = server_conf.parent / 'node.credential'
        cred_file.write_text(created['credential']['token'])
        cred_file.chmod(0o600)
        profile = yaml.safe_load(Path('/fixture/talos.yaml').read_text())
        profile['gateway'].update(host='127.0.0.1', port=allocate_ephemeral_port())
        origin = f'https://127.0.0.1:{tls_proxy.port}'
        profile['connections'] = {'base_url': origin, 'trusted_ca_file': '/fixture/tls.crt',
            'registration': {'node_id': created['node']['nodeId'], 'issuer': origin, 'credential_file': str(cred_file)}}
        server_conf.write_text(yaml.safe_dump(profile, sort_keys=False))
        raise SystemExit(subprocess.call(['talos-server']))
    finally:
        tls_proxy.close()
        stop_processes([connections], grace=10, kill_timeout=5)
