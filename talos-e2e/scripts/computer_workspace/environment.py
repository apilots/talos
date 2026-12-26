"""Node-local document, Memory index and Skills acceptance through public APIs."""
from pathlib import Path
from urllib.parse import urlencode
import uuid
import yaml
from fixture import data, http, require, wait_for
from scenarios import passed
from workspace import WorkspaceCluster


class EnvironmentCluster(WorkspaceCluster):
    def config(self, home, node_config=None, *, port=None, copy_env=True):
        env = super().config(home, node_config, port=port, copy_env=copy_env)
        if node_config and isinstance(node_config.get('connections'), dict) and node_config['connections'].get('registration'):
            skill = home / 'test-skills' / 'computer-review'
            skill.mkdir(parents=True, exist_ok=True)
            (skill / 'SKILL.md').write_text(
                '---\nname: computer-review\ndescription: Review this Computer.\n---\n\n'
                f'The Computer review marker is SKILL_{home.name}.\n')
            path = Path(env['TALOS_CONFIG'])
            config = yaml.safe_load(path.read_text())
            config['agent']['kernel']['plugins']['roots'] = [
                {'kind': 'skill', 'path': str(skill.parent), 'read_only': True}]
            path.write_text(yaml.safe_dump(config, sort_keys=False))
        return env


def memory_document(user_id, memory_id, marker):
    # Canonical existing OKF/Dream Memory fields; all mutation goes through the API.
    return f'''---
type: DreamMemory
title: Dream Memory 2026-10-11
description: Durable memories formed for 2026-10-11.
tags: [talos, dream-memory]
status: stable
generated: {{ by: "user:{user_id}", at: 2026-10-11T12:00:00Z }}
---

# Dream Memory 2026-10-11

<!-- talos:dream-memory:start -->

## Memories

<!-- talos:dream-memory:entry key="{memory_id}" -->
### Computer evidence

- **Occurred At:** 1791720000
- **Kind:** fact
- **Importance:** normal

{marker}

<!-- talos:dream-memory:end -->
'''


def environment(cluster):
    token = cluster.users['alice']['access_token']
    server_workspace = cluster.server_home / 'workspace-talos'
    # The Server's own embedded runtime may already have its bootstrap templates.
    # Remote operations must neither add to nor change those existing files.
    server_baseline = {str(path.relative_to(server_workspace)): path.read_bytes() for path in server_workspace.rglob('*') if path.is_file()}
    nodes = [cluster.nodes[name] for name in ('alice-a', 'alice-b')]
    memory_id = 'mem_' + uuid.uuid4().hex
    documents = []
    for node in nodes:
        node_id = node['node_id']
        target = {'nodeId': node_id}
        query = urlencode(target)
        info = data(http(f'{cluster.url}/v1/workspace/info?{query}', token=token, computer_id=node_id))
        marker = 'DOC_' + node['home'].name
        written = data(http(f'{cluster.url}/v1/workspace/docs/identity?{query}', {
            'content': f'The Computer document marker is {marker}.',
            'base_version': {'mode': 'must_not_exist'}}, token, method='PUT', computer_id=node_id))['doc']
        read = data(http(f'{cluster.url}/v1/workspace/docs/identity?{query}', token=token, computer_id=node_id))['doc']
        require(read == written, 'Document write/read changed its version or fields')
        summaries = data(http(f'{cluster.url}/v1/workspace/docs?{query}', token=token, computer_id=node_id))['data']
        require(next(doc for doc in summaries if doc['kind'] == 'identity')['version_token'] == written['version_token'], 'Document list lost its version')
        stale = http(f'{cluster.url}/v1/workspace/docs/identity?{query}', {
            'content': 'stale overwrite', 'base_version': {'mode': 'match', 'version_token': 'stale'}}, token, method='PUT', computer_id=node_id)
        require(stale.get('error', {}).get('code') == 'conflict', 'Stale document version overwrote Computer data')
        root = Path(info['userWorkspaceDir'])
        require(marker in (root / 'IDENTITY.md').read_text(), 'Document was not saved on selected Computer')
        documents.append((query, root, marker, read))

        content = memory_document(cluster.users['alice']['user']['user_id'], memory_id, 'MEMORY_' + node['home'].name)
        body = {**target, 'date': '2026-10-11', 'content': content, 'expected_version': None}
        file = data(http(f'{cluster.url}/v1/memory/files/2026-10-11', body, token, method='PUT', computer_id=node_id))['file']
        require(data(http(f'{cluster.url}/v1/memory/files/2026-10-11?{query}', token=token, computer_id=node_id))['file'] == file, 'Memory file read used another node')
        require(data(http(f'{cluster.url}/v1/memory/files?{query}', token=token, computer_id=node_id))['data'][0]['version_token'] == file['version_token'], 'Memory listing ignored node')
        search = urlencode({**target, 'query': 'MEMORY_' + node['home'].name, 'kinds': 'fact'})
        hits = data(http(f'{cluster.url}/v1/memory/search?{search}', token=token, computer_id=node_id))['data']
        require(len(hits) == 1 and hits[0]['memoryId'] == memory_id, 'Computer index did not include API write')
        entry = data(http(f'{cluster.url}/v1/memory/entries/{memory_id}?{query}', token=token, computer_id=node_id))['memory']
        require(entry['body'] == 'MEMORY_' + node['home'].name, 'Memory ID resolved on another Computer')
        stale = http(f'{cluster.url}/v1/memory/files/2026-10-11', {**body, 'content': content+'\n', 'expected_version': 'stale'}, token, method='PUT', computer_id=node_id)
        require(stale.get('error', {}).get('code') == 'conflict', 'Stale Memory update overwrote data')
        changed = content.replace('MEMORY_', 'UPDATED_')
        updated = data(http(f'{cluster.url}/v1/memory/files/2026-10-11', {**body, 'content': changed, 'expected_version': file['version_token']}, token, method='PUT', computer_id=node_id))['file']
        require(updated['version_token'] != file['version_token'], 'Versioned Memory write did not advance')
        require(not data(http(f'{cluster.url}/v1/memory/search?{search}', token=token, computer_id=node_id))['data'], 'Memory index retained stale body')
        require('UPDATED_' in (root / 'memory/2026-10-11.md').read_text(), 'Memory file saved outside Computer')

        skills = data(http(f'{cluster.url}/v1/skills?{query}', token=token, computer_id=node_id))
        external_skills = [skill for skill in skills['data'] if skill['scope'] == 'external']
        external_names = [skill['name'] for skill in external_skills]
        require(external_names == ['computer-review'],
                f'{node["home"].name}: expected the configured external Skill, got {external_names!r}')
        node_skill = external_skills[0]
        expected_path = node['home'] / 'test-skills' / 'computer-review' / 'SKILL.md'
        require(Path(node_skill['path']).resolve() == expected_path.resolve(),
                f'{node["home"].name}: listed Skill path {node_skill["path"]!r}, expected {str(expected_path)!r}')
        require(data(http(f'{cluster.url}/v1/skills/refresh?{query}', {}, token, method='POST', computer_id=node_id)) == skills,
                f'{node["home"].name}: Skills refresh changed the catalog')
        suggestions = data(http(f'{cluster.url}/v1/skills/suggest?{urlencode({**target, "query": "computer", "limit": 1})}', token=token, computer_id=node_id))['data']
        suggested_skills = [(skill['name'], skill['scope'], skill['path']) for skill in suggestions]
        require(suggested_skills == [('computer-review', 'external', node_skill['path'])],
                f'{node["home"].name}: unexpected Skill suggestions: {suggested_skills!r}')
        read = data(http(f'{cluster.url}/v1/skills/read', {**target, 'selector': {'name': 'computer-review'}}, token, computer_id=node_id))['document']
        require('SKILL_' + node['home'].name in read['contents'],
                f'{node["home"].name}: Skill document lacked the Computer marker')
        resolved = data(http(f'{cluster.url}/v1/skills/resolve', {**target, 'text': 'Use $computer-review', 'selected': []}, token, computer_id=node_id))
        require(resolved['data'] == [node_skill] and not resolved['warnings'],
                f'{node["home"].name}: Skill resolution diverged from the selected Skill: {resolved!r}')
    passed('two_nodes_isolate_documents_memory_ids_indexes_and_skills')
    passed('version_conflicts_and_index_replacement_preserve_existing_semantics')

    for node, (_, _, marker, _) in zip(nodes, documents):
        _, answer, _ = cluster.turn('alice', 'Read the Computer document marker from your IDENTITY instructions and reply with just that marker.', node_id=node['node_id'])
        require(marker in answer, 'Harness did not use the Computer-managed document')
    passed('real_harness_consumes_selected_node_documents')
    server_after = {str(path.relative_to(server_workspace)): path.read_bytes() for path in server_workspace.rglob('*') if path.is_file()}
    changed = sorted(path for path in server_baseline.keys() | server_after.keys() if server_baseline.get(path) != server_after.get(path))
    require(not changed, f'Remote operations changed Connections Computer files: {changed[:20]}')
    bob_node_id = cluster.nodes['bob-a']['node_id']
    bob_query = urlencode({'nodeId': bob_node_id})
    data(http(f'{cluster.url}/v1/workspace/docs?{bob_query}', token=cluster.users['bob']['access_token'], computer_id=bob_node_id))
    passed('connections_routes_each_owners_node_documents')

    node = nodes[0]
    node_id = node['node_id']
    cluster.stop(node['process'])
    query, root, _, saved = documents[0]
    for path in ('workspace/docs/identity', 'memory/files', 'skills'):
        failed = http(f'{cluster.url}/v1/{path}?{query}', token=token, computer_id=node_id)
        require(failed.get('error', {}).get('code') == 'serviceUnavailable', 'Offline node used Connections environment')
    require((root / 'IDENTITY.md').read_text() == saved['content'], 'Offline read modified node data')
    cluster.start_node('alice-a')
    wait_for(lambda: cluster.info('alice-a').get('available'), 'same UUID environment restart')
    require(data(http(f'{cluster.url}/v1/workspace/docs/identity?{query}', token=token, computer_id=node_id))['doc'] == saved, 'Restart lost document/version')
    hits = data(http(f'{cluster.url}/v1/memory/search?{urlencode({"nodeId": node_id, "query": "UPDATED_"})}', token=token, computer_id=node_id))['data']
    require(hits and hits[0]['memoryId'] == memory_id, 'Computer restart lost/reused another index')
    passed('offline_rejection_and_restart_restore_the_original_node_files')
