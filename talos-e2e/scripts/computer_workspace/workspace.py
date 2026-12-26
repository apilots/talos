"""Actual Computer filesystem, Project and pinned Workspace acceptance through product APIs."""
import uuid
import os
import signal
from urllib.parse import urlencode
from pathlib import Path
import yaml
from fixture import Cluster, _resolve_binary, data, http, require, wait_for
from scenarios import passed


class WorkspaceCluster(Cluster):
    def __init__(self, **kwargs):
        kwargs.setdefault('node_names', ('alice-a', 'alice-b'))
        super().__init__(**kwargs)

    def start(self, require_model=True):
        super().start(require_model=require_model)
        self.start_node('bob-a', owner='bob')

    def restart_node(self, name):
        record = self.nodes[name]
        server_bin = _resolve_binary('TALOS_E2E_SERVER_BIN', 'talos-rs/target/debug/talos-server')
        proc = self.start_process(name, [server_bin], record['env'])
        record['process'] = proc
        wait_for(lambda: http(record['url'] + '/health'), f'{name} local HTTP health')
        wait_for(lambda: bool(self.info(name, record['owner']).get('available')), f'{name} outbound WSS relay registration')
        data(http(record['url'] + '/v1/user', token=self.users[record['owner']]['access_token']))
        return record

    def config(self, home, node_config=None, *, port=None, copy_env=True):
        env = super().config(home, node_config, port=port, copy_env=copy_env)
        if node_config and isinstance(node_config.get('connections'), dict) and node_config['connections'].get('registration'):
            path = Path(env['TALOS_CONFIG'])
            config = yaml.safe_load(path.read_text())
            config['workspaces'] = {
                'default_workspace_id': f'pc-{home.name}',
                'definitions': [
                    {'workspace_id': f'pc-{home.name}', 'root_prefix': 'pc-files'},
                    {'workspace_id': 'next', 'root_prefix': 'next-files'},
                ],
            }
            path.write_text(yaml.safe_dump(config, sort_keys=False))
            # Each real test host has its own configured HOME for the directory picker.
            env['HOME'] = str(home)
        return env


def workspace(cluster):
    token = cluster.users['alice']['access_token']
    selected = cluster.nodes['alice-b']
    node_id = selected['node_id']
    query = urlencode({'nodeId': node_id})
    info = data(http(f'{cluster.url}/v1/workspace/info?{query}', token=token, computer_id=node_id))
    require(info['workspaceId'] == f'pc-{selected["home"].name}', 'Connections Workspace default leaked into Computer')
    require(Path(info['userWorkspaceDir']).is_relative_to(selected['home']), 'Workspace root is not on selected Computer')
    directory = data(http(f'{cluster.url}/v1/fs/directory?{query}', token=token, computer_id=node_id))['directory']
    require(Path(directory['path']) == selected['home'], 'Directory picker ran on Connections')
    require(data(http(f'{cluster.url}/v1/models?{query}', token=token, computer_id=node_id))['models'], 'Selected Computer model catalog missing')
    bob_node_id = cluster.nodes['bob-a']['node_id']
    bob_query = urlencode({'nodeId': bob_node_id})
    bob_directory = data(http(f'{cluster.url}/v1/fs/directory?{bob_query}', token=cluster.users['bob']['access_token'], computer_id=bob_node_id))['directory']
    require(Path(bob_directory['path']) == cluster.nodes['bob-a']['home'], 'Bob directory did not use his Computer')
    passed('selected_computer_workspace_directory_models_and_owner')

    name = 'project-' + uuid.uuid4().hex
    created = data(http(f'{cluster.url}/v1/fs/directory', {'nodeId': node_id, 'parent': str(selected['home']), 'name': name}, token, computer_id=node_id))
    project = data(http(f'{cluster.url}/v1/projects', {'nodeId': node_id, 'name': 'Remote project', 'directory': created['path']}, token, computer_id=node_id))['project']
    require(project['nodeId'] == node_id and project['status']['state'] == 'available', 'Project affinity/status missing')
    require(not (cluster.server_home / name).exists(), 'Directory was created on Connections')
    listed = data(http(f'{cluster.url}/v1/projects?{query}', token=token, computer_id=node_id))['projects']
    require([item['project_id'] for item in listed] == [project['project_id']], 'Project list ignored Computer filter')
    passed('computer_directory_creates_node_owned_project')

    marker = uuid.uuid4().hex
    filename = 'result-' + marker + '.txt'
    session, answer, events = cluster.turn('alice', f"Use Bash once to run: printf '{marker}' > {filename}. Then reply exactly {marker}.", node_id=node_id, project_id=project['project_id'])
    require(marker in answer and (Path(created['path']) / filename).read_text() == marker, 'Turn did not execute in selected Project')
    require(any(event['payload']['type'] == 'messageBlockDelta' for event in events), 'No live feedback from Computer')
    stored = cluster.node_query('alice-b', 'SELECT workspace_id, project_id FROM sessions WHERE session_key=?', (session,))
    require(stored == [(info['workspaceId'], project['project_id'])], f'Session did not persist target Computer defaults: {stored!r}')
    sessions = data(http(f'{cluster.url}/v1/sessions?{query}', token=token, computer_id=node_id))['sessions']
    require(any(item['id'] == session and item['nodeId'] == node_id for item in sessions), 'Session node projection/filter missing')
    other_node_id = cluster.nodes['alice-a']['node_id']
    other_query = urlencode({'nodeId': other_node_id})
    require(all(item['id'] != session for item in data(http(f'{cluster.url}/v1/sessions?{other_query}', token=token, computer_id=other_node_id))['sessions']), 'Session appeared on another Computer')
    rejected = http(f'{cluster.url}/v1/turns/start', {
        'providerKind': 'kernel',
        'sessionId': session,
        'nodeId': other_node_id,
        'modelSelection': cluster.model_selection(),
        'userPermissionMode': 'fullAccess',
        'input': {'content': [{'type': 'text', 'text': 'Never execute this.'}]},
    }, token=token, computer_id=node_id)
    require(rejected.get('error', {}).get('code') in ('invalidRequest', 'permissionDenied'), f'Existing Session silently changed Computer: {rejected!r}')
    rejected = http(f'{cluster.url}/v1/turns/start', {
        'providerKind': 'kernel',
        'sessionId': f'sess_{uuid.uuid4().hex}',
        'nodeId': other_node_id,
        'projectId': project['project_id'],
        'modelSelection': cluster.model_selection(),
        'userPermissionMode': 'fullAccess',
        'input': {'content': [{'type': 'text', 'text': 'Never execute this.'}]},
    }, token=token, computer_id=node_id)
    require(rejected.get('error', {}).get('code') in ('invalidRequest', 'permissionDenied'), f'Project and Computer mismatch was accepted: {rejected!r}')
    _, rejected_other = cluster.start_turn('alice', 'Never execute this.', node_id=other_node_id, project_id=project['project_id'])
    require(rejected_other.get('error', {}).get('code') == 'resourceNotFound', f'Other Computer resolved foreign node Project: {rejected_other!r}')
    passed('project_turn_computer_file_timeline_and_immutable_session')

    project_url = f'{cluster.url}/v1/projects/{project["project_id"]}'
    stored_project = data(http(project_url, token=token, computer_id=node_id))['project']
    bob_token = cluster.users['bob']['access_token']
    foreign_before = http(project_url, token=bob_token, computer_id=node_id).get('error', {}).get('code')
    require(foreign_before in ('permissionDenied', 'resourceNotFound'), f'Unexpected foreign Project read code: {foreign_before}')
    # Keep the Computer channel open while its process cannot answer filesystem probes.
    os.kill(selected['process'].pid, signal.SIGSTOP)
    try:
        for url in (f'{cluster.url}/v1/projects?{query}', project_url):
            paused = http(url, token=token, timeout=60, computer_id=node_id)
            require(paused.get('error', {}).get('code') in ('timeout', 'serviceUnavailable'),
                    f'Stalled Computer did not bound Project read: {paused!r}')
        foreign_paused = http(project_url, token=bob_token, timeout=5, computer_id=node_id).get('error', {}).get('code')
        require(foreign_paused == foreign_before,
                f'Foreign Project read code changed with the Computer paused: {foreign_paused}')
    finally:
        os.kill(selected['process'].pid, signal.SIGCONT)
    passed('paused_computer_bounds_project_reads_and_preserves_owner_isolation')

    cluster.stop(selected['process'])
    wait_for(lambda: not cluster.info('alice-b').get('available'), 'Computer disconnect')
    offline = http(project_url, token=token, timeout=5, computer_id=node_id)
    require(offline.get('error', {}).get('code') == 'serviceUnavailable',
            f'Offline Project did not report its unavailable Computer: {offline!r}')
    config_path = Path(selected['env']['TALOS_CONFIG'])
    config = yaml.safe_load(config_path.read_text())
    config['workspaces']['default_workspace_id'] = 'next'
    config_path.write_text(yaml.safe_dump(config, sort_keys=False))
    cluster.restart_node('alice-b')
    wait_for(lambda: cluster.info('alice-b').get('available'), 'Computer restart with changed default')
    require(data(http(project_url, token=token, computer_id=node_id))['project'] == stored_project,
            'Computer restart changed Project details')
    require(data(http(f'{cluster.url}/v1/projects?{query}', token=token, computer_id=node_id))['projects'] == [stored_project],
            'Computer restart changed Project list')
    cluster.turn('alice', f'Read {filename} using Bash and reply with its content.', session, node_id=node_id)
    require(cluster.node_query('alice-b', 'SELECT workspace_id FROM sessions WHERE session_key=?', (session,)) == [(info['workspaceId'],)], 'Changed default rebound an existing Session')
    fresh, _, _ = cluster.turn('alice', 'Reply exactly NEW_DEFAULT.', node_id=node_id)
    require(cluster.node_query('alice-b', 'SELECT workspace_id FROM sessions WHERE session_key=?', (fresh,)) == [('next',)], 'New Session did not use changed Computer default')
    passed('offline_metadata_restart_and_saved_workspace_binding')

    cluster.stop(selected['process'])
    config['workspaces']['definitions'] = [item for item in config['workspaces']['definitions'] if item['workspace_id'] == 'next']
    config_path.write_text(yaml.safe_dump(config, sort_keys=False))
    cluster.restart_node('alice-b')
    wait_for(lambda: cluster.info('alice-b').get('available'), 'Computer restart after Workspace removal')
    _, rejected = cluster.start_turn('alice', 'Never execute this.', session, node_id=node_id)
    require(rejected.get('error', {}).get('code') == 'invalidRequest', 'Removed saved Workspace fell back to a new default')
    require(data(http(f'{cluster.url}/v1/sessions/{session}', token=token, computer_id=node_id))['session']['nodeId'] == node_id, 'Session metadata disappeared after Workspace removal')
    passed('removed_workspace_fails_without_rebinding')
