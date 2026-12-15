"""Redeem the authenticated owner's short-lived code on a signed-out personal Worker."""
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
        process = subprocess.Popen([binary, '--personal'], env=env, stdin=subprocess.DEVNULL,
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
    cluster.stop(process)
    process = cluster.start_process('personal-restart', [binary, '--personal'], env)
    require(wait_for(online, 'Personal Worker restart')['nodeId'] == node['nodeId'], 'Restart changed identity')
    require(all(value not in log.read_text() for value in (ticket['code'], credential.read_text().strip(), alice)),
            'Registration leaked credentials')
    print('CASE owner_bound_personal_worker PASS available=true replay=false restart=true', flush=True)


if __name__ == '__main__':
    fixture = Cluster(worker_transport='outbound')
    try:
        run(fixture)
    finally:
        fixture.close()
