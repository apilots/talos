"""Redeem the authenticated owner's short-lived code on a signed-out standalone Worker."""
import os
from pathlib import Path
import subprocess
import sys

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'multi_node'))
from fixture import Cluster, REPORT, data, http, require, wait_for
from e2e_net import http_json_response


def run(cluster):
    cluster.start_control_plane()
    directory = cluster.url + '/v1/computers'
    alice, bob = (cluster.users[user]['access_token'] for user in ('alice', 'bob'))
    # Restore the account context before calling authenticated product APIs.
    for token in (alice, bob):
        data(http(cluster.url + "/v1/user", token=token))
    ticket = data(http(directory + '/enrollment', token=alice, method='POST'))
    home = cluster.root / 'personal'
    env = cluster.config(home, {})
    env.pop('TALOS_CONFIG', None)
    env['HOME'] = str(home)
    binary = os.environ['TALOS_E2E_WORKER_BIN']
    log = REPORT / 'personal-worker.log'
    with log.open('wb') as output:
        subprocess.run([binary, '--setup'], env=env, check=True, timeout=60,
                       input=(ticket['code'] + '\n').encode(), stdout=output, stderr=subprocess.STDOUT)
        process = subprocess.Popen([binary], env=env, stdin=subprocess.DEVNULL,
                                   stdout=output, stderr=subprocess.STDOUT)
        cluster.processes.append(process)

    def online():
        require(process.poll() is None, 'Personal Worker stopped before registration')
        runner = yaml.safe_load((home / 'conf/talos.yaml').read_text())['agent_node'].get('runner')
        if not runner:
            return None
        node = data(http(directory + '/' + runner['node_id'], token=alice))
        return node if node['available'] and node['health'] == 'healthy' else None

    node = wait_for(online, 'Personal Worker available to its owner', seconds=75)
    require(node['ownerUserId'] == cluster.users['alice']['user']['user_id'], 'Incorrect Worker owner')
    require(node['mode'] == 'remote' and node['endpoint'] is None, 'Expected outbound connection')
    require(node['nodeId'] in {item['nodeId'] for item in data(http(directory, token=alice))['data']},
            'Worker missing from owner directory')
    require(http_json_response(directory + '/' + node['nodeId'], token=bob)[0] == 404,
            'Another account could inspect the personal Worker')
    replay = cluster.rpc('AgentNodeManagement', 'RedeemWorkerEnrollment',
                         {'code': ticket['code'], 'display_name': 'Replay'})
    require('failure' in replay, 'Replayed code created a second Computer')
    runner = yaml.safe_load((home / 'conf/talos.yaml').read_text())['agent_node']['runner']
    credential = Path(runner['credential_file'])
    require(credential.parent == home / 'conf' and credential.stat().st_mode & 0o777 == 0o600,
            'Insecure Worker credential location or permissions')
    require(not (home / 'auth/cloud-session.json').exists(), 'Worker saved an account login')
    # Exercise the SDK's selected-Computer path, not just registration and heartbeat.
    selected = node['nodeId']

    def read(path):
        status, response = http_json_response(cluster.url + '/v1/' + path, token=alice, computer_id=selected)
        require(status == 200, f'Selected Worker {path} returned HTTP {status}')
        return data(response)

    require(Path(read('fs/directory')['directory']['path']) == home, 'Directory resolved on the wrong host')
    require(Path(read('workspace/info')['userWorkspaceDir']).is_relative_to(home), 'Wrong Workspace host')
    require(read('models')['models'], 'Missing Worker model catalog')
    require(http_json_response(cluster.url + '/v1/fs/directory', token=bob, computer_id=selected)[0] == 404,
            'Another account could route to the Worker')
    marker = home / 'enrollment-test'
    data(http(cluster.url + '/v1/fs/directory',
              {'nodeId': selected, 'parent': str(home), 'name': marker.name}, alice))
    require(marker.is_dir(), 'Directory write did not reach the Worker')
    saved_credential = credential.read_bytes()
    cluster.stop(process)
    with log.open('ab') as output:
        subprocess.run([binary, '--setup'], env=env, check=True, timeout=60,
                       input=b'\n', stdout=output, stderr=subprocess.STDOUT)
    require(credential.read_bytes() == saved_credential, 'Setup replaced the Worker credential')
    process = cluster.start_process('personal-restart', [binary], env)
    require(wait_for(online, 'Personal Worker restart')['nodeId'] == node['nodeId'], 'Restart changed identity')
    require(Path(read('fs/directory')['directory']['path']) == home and marker.is_dir(),
            'Restart lost the selected Worker workspace')
    require(all(value not in log.read_text() for value in (ticket['code'], credential.read_text().strip(), alice)),
            'Registration leaked credentials')
    print('CASE owner_bound_personal_worker PASS available=true replay=false restart=true', flush=True)


if __name__ == '__main__':
    fixture = Cluster(worker_transport='outbound')
    try:
        run(fixture)
    finally:
        fixture.close()
