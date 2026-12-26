"""Explicit secretless Auth contract fixture; Computer APIs and storage remain real."""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import sys
import threading
import time
import urllib.parse
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "multi_computer"))
from e2e_net import JsonFixtureHandler
from fixture import Cluster, data, http, require, wait_for

USERS = {name: {'user_id': 'e2e-' + name, 'email': name + '@example.test', 'username': name,
    'role': 'user', 'type': 'max' if name == 'carol' else 'free', 'status': 'active', 'email_verified': True,
    'set_password_required': False, 'disabled': False, 'created_at_ms': 1, 'updated_at_ms': 1}
    for name in ('alice', 'bob', 'carol')}
TOKENS = {'e2e-' + name: user for name, user in USERS.items()}
POLL_INTERVAL_MS = 100


class ContractAuthState:
    """Thread-safe stateful auth store supporting device login and logout revocation."""

    def __init__(self):
        self.lock = threading.Lock()
        self.tokens = dict(TOKENS)
        self.device_logins = {}

    def lookup_token(self, token):
        if not token:
            return None
        with self.lock:
            return self.tokens.get(token)

    def revoke_token(self, token):
        if not token:
            return
        with self.lock:
            self.tokens.pop(token, None)

    def _expire_if_needed(self, entry):
        if entry['status'] != 'expired' and int(time.time() * 1000) >= entry['expires_at_ms']:
            entry['status'] = 'expired'
            entry['auth'] = None

    def start_device_login(self, port):
        session_id = str(uuid.uuid4())
        device_code = str(uuid.uuid4())
        user_code = f'E2E-{uuid.uuid4().hex[:6].upper()}'
        verification = f'http://127.0.0.1:{port}/device'
        expires_at_ms = int(time.time() * 1000) + 60000
        with self.lock:
            self.device_logins[session_id] = {
                'device_code': device_code,
                'user_code': user_code,
                'status': 'pending',
                'auth': None,
                'expires_at_ms': expires_at_ms,
            }
        return {
            'session_id': session_id,
            'device_code': device_code,
            'user_code': user_code,
            'verification_uri': verification,
            'verification_uri_complete': f'{verification}?session_id={session_id}&user_code={user_code}',
            'expires_at_ms': expires_at_ms,
            'interval_ms': POLL_INTERVAL_MS,
        }

    def approve_device_login(self, bearer_token, session_id, user_code):
        user = self.lookup_token(bearer_token)
        if user is None:
            return 401, {'error': 'unauthenticated'}
        with self.lock:
            entry = self.device_logins.get(session_id)
            if entry is None:
                return 404, {'error': 'not_found'}
            self._expire_if_needed(entry)
            if entry['status'] != 'pending':
                return 409, {'error': 'invalid_state'}
            if not user_code or entry['user_code'] != user_code:
                return 400, {'error': 'invalid_user_code'}
            issued_token = f'e2e-login-{uuid.uuid4().hex}'
            self.tokens[issued_token] = user
            entry['status'] = 'approved'
            entry['auth'] = {
                'access_token': issued_token,
                'token_type': 'Bearer',
                'expires_at_ms': int(time.time() * 1000) + 3600000,
                'user': user,
                'capabilities': {'is_admin': False, 'role': 'user', 'scopes': ['talos:runtime']},
            }
        return 200, {'status': 'approved'}

    def poll_device_login(self, session_id, device_code):
        with self.lock:
            entry = self.device_logins.get(session_id)
            if entry is None or not device_code or entry['device_code'] != device_code:
                return 400, {'error': 'invalid_device_code'}
            self._expire_if_needed(entry)
            status = entry['status']
            if status == 'pending':
                return 200, {'status': 'pending', 'interval_ms': POLL_INTERVAL_MS}
            if status == 'approved':
                auth = entry['auth']
                entry['status'] = 'expired'
                entry['auth'] = None
                return 200, {'status': 'approved', 'auth': auth}
            return 200, {'status': 'expired'}

    def cancel_device_login(self, session_id, device_code):
        with self.lock:
            entry = self.device_logins.get(session_id)
            if entry is None:
                return 404, {'error': 'not_found'}
            if not device_code or entry['device_code'] != device_code:
                return 400, {'error': 'invalid_device_code'}
            if entry['auth'] is not None:
                self.tokens.pop(entry['auth']['access_token'], None)
            entry['status'] = 'expired'
            entry['auth'] = None
        return 200, {'status': 'expired'}


class Handler(JsonFixtureHandler):
    def _state(self):
        return self.server.__dict__.setdefault('auth_state', ContractAuthState())

    def _bearer(self):
        header = self.headers.get('Authorization', '')
        return header.removeprefix('Bearer ') if header.startswith('Bearer ') else ''

    def _read_json(self):
        length = int(self.headers.get('Content-Length', 0))
        if length <= 0:
            return {}
        return json.loads(self.rfile.read(length))

    def reply(self, body, status=200):
        self.send_json(status, body)

    def do_GET(self):
        path = urllib.parse.urlsplit(self.path).path
        if path == '/v1/auth/config':
            return self.reply({'registration_enabled': True})
        if path == '/v1/me':
            user = self._state().lookup_token(self._bearer())
            return self.reply(user if user else {'error': 'unauthenticated'}, 200 if user else 401)
        if path == '/device':
            return self.reply({'status': 'pending'})
        self.reply({'error': 'not_found'}, 404)

    def do_POST(self):
        path = urllib.parse.urlsplit(self.path).path
        state = self._state()
        body = self._read_json()
        if path == '/v1/auth/device/start':
            return self.reply(state.start_device_login(self.server.server_port))
        if path == '/v1/auth/device/approve':
            status, payload = state.approve_device_login(
                self._bearer(), body.get('session_id'), body.get('user_code')
            )
            return self.reply(payload, status)
        if path == '/v1/auth/device/poll':
            status, payload = state.poll_device_login(body.get('session_id'), body.get('device_code'))
            return self.reply(payload, status)
        if path == '/v1/auth/device/cancel':
            status, payload = state.cancel_device_login(body.get('session_id'), body.get('device_code'))
            return self.reply(payload, status)
        if path == '/v1/auth/logout':
            token = self._bearer() or body.get('token')
            state.revoke_token(token)
            return self.reply({'success': True})
        if path == '/v1/auth/introspect':
            user = state.lookup_token(body.get('token'))
            return self.reply({
                'active': bool(user),
                'user': user,
                'capabilities': None,
                'entitlement': {'can_use': True, 'plan': 'free', 'reason': None} if user else None,
                'expires_at_ms': None,
            })
        self.reply({'error': 'not_found'}, 404)


def start_contract_connections(cluster):
    cluster.users = {name: {'access_token': 'e2e-' + name, 'user': user} for name, user in USERS.items()}
    cluster.start_process('contract-auth', [sys.executable, str(Path(__file__).resolve()), str(cluster.cloud_port)])
    wait_for(lambda: http(cluster.cloud_url + '/v1/auth/config'), 'Auth contract fixture')
    cluster.start_connections_server()
    # Match the product login/bootstrap boundary. Tokens alone are not a
    # verified local context, and data APIs must never introspect on demand.
    for login in cluster.users.values():
        restored = data(http(cluster.url + '/v1/user', token=login['access_token']))
        require(restored['user']['user_id'] == login['user']['user_id'], 'Auth restoration changed account')


class ContractAuthCluster(Cluster):
    def start_connections(self):
        start_contract_connections(self)


def make_auth_server(port=0):
    server = ThreadingHTTPServer(('127.0.0.1', int(port)), Handler)
    server.auth_state = ContractAuthState()
    return server


if __name__ == '__main__':
    make_auth_server(int(sys.argv[1])).serve_forever()
