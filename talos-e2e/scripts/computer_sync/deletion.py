"""Registration deletion across real independent management hosts and WSS Sync."""
import json
import os
import subprocess
import uuid
import yaml

from cluster import Desktop, REPORT, ROOT, data, http, require, wait_for
from turn_helpers import submit, settled, comparable_history


def run(cluster):
    worker = cluster.nodes['Mac-Worker']
    node = worker["node_id"]
    session = str(uuid.uuid4())
    filename = 'retained-' + uuid.uuid4().hex + '.txt'
    marker = 'DELETION_HISTORY_' + uuid.uuid4().hex
    parent = cluster.desktop('Desktop-A', 'fs/directory/read', {'nodeId': node})['directory']['path']
    directory = cluster.desktop('Desktop-A', 'fs/directory/create', {
        'nodeId': node, 'parent': parent, 'name': 'deletion-' + uuid.uuid4().hex})['path']
    project = cluster.desktop('Desktop-A', 'project/create', {
        'nodeId': node, 'name': 'Retained after registration deletion', 'directory': directory})['project']
    first = submit(cluster, 'Desktop-A', node, session,
        f'Use Bash to write exactly {marker} to {filename} in the current workspace. Then reply exactly {marker}.',
        projectId=project['project_id'])
    history = wait_for(lambda: settled(cluster, 'Desktop-A', session, first['turnId']),
                       'Real task settled before registration deletion', seconds=180)
    for host in ('Desktop-B', 'G'):
        wait_for(lambda host=host: comparable_history(cluster.history(host, session)['data']) == comparable_history(history),
                 host + ' identical pre-deletion history')
    files = list(worker["home"].rglob(filename))
    require(len(files) == 1 and files[0].read_text().strip() == marker, 'Real Worker proof file missing')
    old_credential = (worker["home"] / 'conf/node.credential').read_text().strip()
    print('CASE sync_deletion_real_project_session_and_worker_file PASS', flush=True)

    # Disable document Sync on B; its account directory must still track Server deletion.
    cluster.desktop('Desktop-B', 'sync/disable')
    b = cluster.desktops['Desktop-B']
    require(cluster.database(b['home'], 'SELECT node_id FROM agent_nodes WHERE node_id = ?', (node,)),
            'Stale management replica did not retain the original registration')
    cluster.stop(worker["process"])
    wait_for(lambda: not cluster.manage('alice', 'GetNode', {'node_id': node})['node'].get('available'),
             'Worker offline before owner deletion')
    removed = cluster.desktop('Desktop-A', 'computer/delete', {'nodeId': node})
    require(removed == {'nodeId': node}, 'Forwarded deletion returned another identity')

    def authoritative_removed():
        tombstone = cluster.database(cluster.server_home,
            'SELECT owner_user_id FROM computer_deletions WHERE node_id = ?', (node,))
        registered = cluster.database(cluster.server_home,
            'SELECT node_id FROM agent_nodes WHERE node_id = ?', (node,))
        return tombstone == [(cluster.users['alice']['user']['user_id'],)] and not registered

    def directory_removed(host):
        return node not in {entry['nodeId'] for entry in
            cluster.desktop(host, 'computer/list', {'limit': 100})['data']}

    wait_for(authoritative_removed, 'Authoritative owned deletion')
    for host in ('Desktop-A', 'Desktop-B'):
        wait_for(lambda host=host: directory_removed(host),
                 host + ' account directory converged independently of document Sync')
    cluster.desktop('Desktop-B', 'sync/enable', {'claimLocalHistory': False})
    print('CASE deletion_directory_converges_with_document_sync_disabled PASS', flush=True)

    def assert_retained(host):
        require(comparable_history(cluster.history(host, session)['data']) == comparable_history(history), host + ' lost or rewrote Session history')
        identity = cluster.desktop(host, 'session/get', {'sessionId': session})['session']
        require(identity['nodeId'] == node and identity['projectId'] == project['project_id'],
                host + ' reassigned an immutable historical binding')
        saved = cluster.desktop(host, 'project/read', {'project_id': project['project_id']})['project']
        retained_fields = ('project_id', 'nodeId', 'name', 'directory', 'created_at', 'updated_at')
        require(all(saved[field] == project[field] for field in retained_fields),
                host + ' lost the retained Project')
        projects = cluster.desktop(host, 'project/list', {'nodeId': node})['projects']
        listed = [p for p in projects if p['project_id'] == project['project_id']]
        require(listed == [saved], host + ' Project list diverged from retained metadata')
        sessions = cluster.desktop(host, 'session/list', {'nodeId': node})
        require(any(s['id'] == session for s in sessions['sessions']),
                host + ' could not list Sessions bound to the removed Computer')
        require(node not in {n['nodeId'] for n in cluster.desktop(host, 'computer/list', {'limit': 100})['data']},
                host + ' exposed the removed execution Computer')
        desktop = cluster.desktops[host]
        # Owner-visible registration tombstones map ComputerRegistrationRemoved to resourceExpired.
        denied_read = desktop["host"].request('fs/directory/read', {'nodeId': node}, desktop["token"])
        require('result' not in denied_read and denied_read.get('error', {}).get('code') == 'resourceExpired',
                f'{host} removed Worker directory read returned {denied_read!r}')
        denied_turn = desktop["host"].request('turn/start', {
            'nodeId': node, 'sessionId': session, 'projectId': project['project_id'],
            'input': {'content': [{'type': 'text', 'text': 'Reply REMOVED_COMPUTER_MUST_NOT_EXECUTE.'}]},
            'modelSelection': {'modelRef': {'provider': cluster.model['provider'], 'id': cluster.model['id']},
                               'reasoningEffort': None},
            'userPermissionMode': 'fullAccess',
        }, desktop["token"])
        require('result' not in denied_turn and denied_turn.get('error', {}).get('code') == 'resourceExpired',
                f'{host} removed Worker execution returned {denied_turn!r}')
        require(comparable_history(cluster.history(host, session)['data']) == comparable_history(history),
                host + ' rejected execution changed retained Session history')

    for host in ('Desktop-A', 'Desktop-B'):
        assert_retained(host)
    require(comparable_history(cluster.history('G', session)['data']) == comparable_history(history), 'G lost history after registration deletion')
    require(files[0].read_text().strip() == marker, 'Deletion removed Workspace data')

    # Restart using exactly the original UUID/config/credential, never a fabricated
    # database mutation. Rejected registration cannot republish an old Computer.
    worker["process"] = cluster.start_process('Mac-Worker-deleted-restart',
        [os.environ.get('TALOS_E2E_WORKER_BIN', str(ROOT / 'talos-rs/target/debug/talos-worker'))],
        dict(os.environ, TALOS_HOME=str(worker["home"]), TALOS_CONFIG=str(worker["home"] / 'conf/talos.yaml'),
             TALOS_RESOURCE_DIR=str(ROOT)))
    rejected = cluster.rpc('AgentNodeControl', 'Register', {
        'auth': {'node_id': node, 'token': old_credential},
        'params': {'deployments': [{'agent_id': 'default'}]}})
    require(rejected.get('failure', {}).get('error', {}).get('code') == 'ERROR_CODE_UNAUTHENTICATED',
            'Old registration credential was accepted after deletion')
    wait_for(lambda: worker["process"].poll() is not None, 'Old Worker rejected on actual startup')
    require(worker["process"].returncode != 0, 'Old Worker silently accepted deleted registration')
    print('CASE sync_deletion_saved_worker_restart_and_old_credentials_rejected PASS', flush=True)

    # Restart a management host with its original DB and saved account, then H.
    b['host'].close()
    b['host'] = Desktop(cluster, b['home'], 'Desktop-B')
    b['token'] = b['host'].call('auth/session/read', {})['session']['access_token']
    subprocess.run(['docker', 'restart', cluster.hub_container], check=True, capture_output=True)
    for host, desktop in cluster.desktops.items():
        wait_for(lambda host=host: cluster.desktop(host, 'sync/status')['connection'] == 'connected',
                 host + ' WSS reconnected after restart')
        require(directory_removed(host), host + ' resurrected registration after restart')
        assert_retained(host)
    require(authoritative_removed(), 'G resurrected the removed registration')
    require(comparable_history(cluster.history('G', session)['data']) == comparable_history(history), 'G lost history after hub restart')
    print('CASE sync_deletion_management_and_hub_restart_preserve_history PASS', flush=True)

    # A fresh host imports historical documents without recreating their deleted Computer.
    home = cluster.root / 'Desktop-C'
    cluster.config(home, {})
    path = home / 'conf/talos.yaml'
    config = yaml.safe_load(path.read_text())
    config["common"]["cloud"].update(agent_base_url=f'https://127.0.0.1:{cluster.rpc_port}', agent_trusted_ca_file=str(cluster.cert))
    config["sync"] = cluster.sync_config()
    path.write_text(yaml.safe_dump(config, sort_keys=False))
    cold = Desktop(cluster, home, 'Desktop-C')
    # Register cleanup ownership before login/assertions can fail.
    cluster.desktops['Desktop-C'] = {'host': cold, 'home': home, 'token': None, 'node': None}
    token = cold.login('alice')['access_token']
    cluster.desktops['Desktop-C'].update(token=token, node=cluster.call(cold, token, 'sync/status')['localComputerId'])
    wait_for(lambda: directory_removed('Desktop-C'), 'Fresh management directory excludes deleted Computer')
    wait_for(lambda: comparable_history(cluster.history('Desktop-C', session)['data']) == comparable_history(history),
             'Fresh host imported historical Session after Computer deletion')
    assert_retained('Desktop-C')
    require(files[0].read_text().strip() == marker, 'Restart or late import removed Workspace data')
    (REPORT / 'retained-deletion-history.json').write_text(json.dumps(history, indent=2))
    (REPORT / 'deletion-summary.json').write_text(json.dumps({
        'removedComputerId': node, 'sessionId': session, 'projectId': project['project_id'],
        'managementHosts': ['G', *cluster.desktops], 'historyEntries': len(history),
        'directoryConvergedWithSyncDisabled': True, 'oldCredentialRejected': True, 'workerRestartRejected': True,
        'hubAndManagementRestart': True, 'freshHostHistoricalImport': True,
        'workspaceFileRetained': True}, indent=2))
    print('CASE sync_deletion_late_joiner_imports_history_without_old_computer PASS', flush=True)
    from own_deletion import run as own_deletion
    own_deletion(cluster)
