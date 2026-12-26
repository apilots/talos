"""Exercise catalog and local-package Plugin lifecycle through the CLI."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
from zipfile import ZipFile

from plugin_fixture import ROOT, prepare_catalog
from cli_gateway import fixture_login, running_host

def git(repo, *args):
    return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()


def run():
    NODE_HOME = Path(os.environ['TALOS_HOME'])
    REPORT = Path(os.environ['TALOS_SCENARIO_REPORT_DIR'])
    REPO = prepare_catalog(NODE_HOME)
    git(REPO, 'init', '-b', 'main')
    git(REPO, 'config', 'user.name', 'Talos E2E')
    git(REPO, 'config', 'user.email', 'e2e@example.test')
    git(REPO, 'add', '.')
    git(REPO, 'commit', '-m', 'fixture: first version')
    evidence = []
    def cli(*args, failure=None):
        return invoke_cli(args, evidence, failure=failure)

    registry, browser = prepare_legacy_browser(NODE_HOME)
    with fixture_login(os.environ), running_host(os.environ):
        exercise_catalog(cli, REPO, NODE_HOME, REPORT, evidence, registry, browser)


def exercise_catalog(cli, REPO, NODE_HOME, REPORT, evidence, registry, browser):
    exercise_legacy_browser_upgrade(cli, registry, browser)
    initial_commit = git(REPO, 'rev-parse', 'HEAD')
    catalog = cli('marketplace', 'add', REPO.as_uri(), '--reference', 'main')
    source_id = catalog['source']['id']
    assert catalog['source']['last_checked_commit'] == initial_commit
    assert {plugin['kind'] for plugin in catalog['plugins']} == {'skill', 'mcp_server'}
    installed = []
    for plugin in catalog['plugins']:
        result = cli('install', plugin['id'], '--commit', initial_commit, '--disabled', '--node', 'local')
        install = result['install']
        assert not install['enabled'] and Path(install['installed_path']).is_relative_to(NODE_HOME)
        assert install['source']['commit'] == initial_commit
        installed.append(install)
        assert cli('enable', install['id'])['plugin']['status']['enabled']
        assert not cli('disable', install['id'], '--node', 'local')['plugin']['status']['enabled']
    listed = cli('list', '--node', 'local')['plugins']
    assert all(any(row['id'] == install['plugin_id'] for row in listed) for install in installed)
    for path in [REPO / 'skills/cli-skill/SKILL.md', REPO / 'mcp/cli-mcp/README.md']:
        path.write_text(path.read_text().replace('VERSION_ONE', 'VERSION_TWO'))
    git(REPO, 'add', '.')
    git(REPO, 'commit', '-m', 'fixture: second version')
    commit = git(REPO, 'rev-parse', 'HEAD')
    assert cli('marketplace', 'refresh', source_id)['source']['last_checked_commit'] == commit
    for install in installed:
        updated = cli('update', install['id'], '--commit', commit, '--node', 'local')['install']
        assert updated['id'] == install['id'] and updated['source']['commit'] == commit and not updated['enabled']
        contents = 'SKILL.md' if install['kind'] == 'skill' else 'README.md'
        assert 'VERSION_TWO' in (Path(updated['installed_path']) / contents).read_text()
        assert cli('uninstall', install['id'])['uninstalled']
        assert not Path(install['installed_path']).exists()
    remaining = {row['id'] for row in cli('list')['plugins']}
    assert not any(install['plugin_id'] in remaining for install in installed)
    exercise_named_packages(cli, REPO, REPORT)
    assert cli('marketplace', 'remove', source_id)['removed']
    assert all(row['id'] != source_id for row in cli('marketplace', 'list')['sources'])
    (REPORT / 'plugin-cli-acceptance.json').write_text(json.dumps({
        'status': 'passed', 'kinds': ['skill', 'mcp_server'], 'commit': commit,
        'checks': ['legacy Browser startup migration', 'marketplace add/refresh/remove', 'install', 'list', 'enable', 'disable', 'update', 'uninstall', 'explicit embedded target', 'disabled update preserved', 'named lifecycle', 'local package replacement'],
        'commands': evidence}, indent=2))


def prepare_legacy_browser(home):
    plugins = home / 'plugins'
    browser = plugins / 'mcp/talos_browser'
    browser.mkdir(parents=True)
    manifest = json.dumps({
        'name': 'talos_browser',
        'transport': {'type': 'stdio', 'command': '/old/talos', 'args': ['--browser-mcp']},
    }).encode()
    (browser / 'talos-mcp.json').write_bytes(manifest)
    size = len(manifest)
    digest_input = b'talos-mcp.json\0' + size.to_bytes(8, 'little') + b'\0'
    digest_input += hashlib.sha256(manifest).hexdigest().encode() + b'\0'
    registry = plugins / 'plugin-installs.json'
    registry.write_text(json.dumps({'schema_version': 1, 'installs': [{
        'id': 'install_5477e7af15e95fb7d303a4df',
        'plugin_id': 'builtin_browser',
        'kind': 'mcp_server',
        'name': 'talos_browser',
        'installed_path': str(browser),
        'enabled': True,
        'source': {'kind': 'manual'},
        'content_digest': {
            'algorithm': 'sha256', 'file_count': 1, 'total_size_bytes': size,
            'value': f'sha256:{hashlib.sha256(digest_input).hexdigest()}',
        },
        'installed_at_ms': 1,
        'updated_at_ms': 1,
    }]}))

    return registry, browser


def exercise_legacy_browser_upgrade(cli, registry, browser):
    listed = cli('mcp', 'list')['plugins']
    migrated, = json.loads(registry.read_text())['installs']
    assert migrated['plugin_id'] != 'builtin_browser' and migrated['enabled']
    assert migrated['source']['kind'] == 'marketplace'
    assert migrated['source']['path_in_source'] == 'mcp/browser'
    assert any(plugin['id'] == migrated['plugin_id'] for plugin in listed)
    assert json.loads((browser / 'talos-mcp.json').read_text())['transport']['command'] == 'talos'

    cli('mcp', 'list')
    assert json.loads(registry.read_text())['installs'] == [migrated]


def exercise_named_packages(cli, repo, report):
    sources = cli('marketplace', 'list')['sources']
    source = next(item for item in sources if item['location'].get('url') == repo.as_uri())
    catalog = cli('skill', 'add', f"cli-skill@{source['display_name']}")['install']
    assert catalog['source']['source_id'] == source['id']
    skill_file = repo / 'skills/cli-skill/SKILL.md'
    skill_file.write_text(skill_file.read_text().replace('VERSION_TWO', 'VERSION_THREE'))
    git(repo, 'add', '.')
    git(repo, 'commit', '-m', 'fixture: named update')
    updated = cli('skill', 'update', 'cli-skill')['install']
    assert updated['id'] == catalog['id'] and updated['source']['commit'] == git(repo, 'rev-parse', 'HEAD')
    assert cli('skill', 'remove', 'cli-skill')['uninstalled']

    def archive(path, files):
        with ZipFile(path, 'w') as package:
            for name, content in files.items():
                package.writestr(f'package/{name}', content)
        return str(path)

    skill = '---\nname: offline-demo\ndescription: Local plugin fixture.\n---\n'
    original = archive(report / 'offline-skill.zip', {'SKILL.md': skill + 'Version one.'})
    replacement = archive(report / 'offline-skill-v2.zip', {'SKILL.md': skill + 'Version two.'})
    mcp = {'name': 'offline-demo', 'transport': {
        'type': 'stdio', 'command': sys.executable, 'args': ['server.py', str(report / 'offline-peer'), 'normal']}}
    mcp_zip = archive(report / 'offline-mcp.zip', {
        'mcp.json': json.dumps(mcp),
        'server.py': (ROOT / 'talos-rs/crates/action/mcp/tests/fixtures/server.py').read_text(),
    })
    before = {row['id'] for row in cli('marketplace', 'list')['sources']}
    cli('mcp', 'add', '--file', original, failure='The package has no plugin of the selected type.')
    assert {row['id'] for row in cli('marketplace', 'list')['sources']} == before
    skill_install = cli('skill', 'add', '--file', original)['install']
    mcp_install = cli('mcp', 'add', '--file', mcp_zip)['install']
    assert skill_install['name'] == mcp_install['name'] == 'offline-demo'
    assert Path(mcp_install['installed_path'], 'server.py').is_file()
    package_sources = {row['id'] for row in cli('marketplace', 'list')['sources']
                       if row['kind'] == 'local_package'}
    assert {skill_install['source']['source_id'], mcp_install['source']['source_id']} <= package_sources
    assert cli('skill', 'disable', 'offline-demo')['plugin']['status']['enabled'] is False

    changed = cli('skill', 'add', '--file', replacement, '--replace')['install']
    assert changed['source']['source_id'] != skill_install['source']['source_id']
    assert changed['enabled'] is False
    assert 'Version two.' in Path(changed['installed_path'], 'SKILL.md').read_text()
    assert cli('skill', 'enable', 'offline-demo')['plugin']['status']['enabled'] is True
    Path(replacement).unlink()
    assert cli('skill', 'remove', 'offline-demo')['uninstalled']
    reinstalled = cli('skill', 'add', '--file', original)['install']
    assert reinstalled['source']['source_id'] == skill_install['source']['source_id']
    assert cli('skill', 'remove', 'offline-demo')['uninstalled']
    mcp = next(plugin for plugin in cli('mcp', 'list')['plugins']
               if plugin['metadata']['name'] == 'offline-demo')
    assert mcp['status']['status'] == 'installed'
    assert mcp['definition']['plugin']['server']['transport']['cwd'] == mcp_install['installed_path']
    assert cli('mcp', 'remove', 'offline-demo')['uninstalled']

    standalone = report / 'offline-mcp.json'
    standalone.write_text(json.dumps({
        'name': 'offline-config', 'transport': {'type': 'streamable_http', 'url': 'http://127.0.0.1:1'}}))
    direct = cli('mcp', 'add', '--file', str(standalone))['install']
    assert Path(direct['installed_path'], 'mcp.json').is_file()
    assert cli('mcp', 'remove', 'offline-config')['uninstalled']


def invoke_cli(args, evidence, environment=None, *, failure=None):
    environment = os.environ if environment is None else environment
    result = subprocess.run([environment['TALOS_E2E_CLI_BIN'], 'plugin', *args],
        env=environment, text=True, capture_output=True, timeout=90)
    if failure is not None:
        assert result.returncode != 0 and failure in result.stderr, result.stderr
        evidence.append({'args': list(args), 'error': failure})
        return None
    assert result.returncode == 0, result.stderr
    payload = json.loads(result.stdout)
    evidence.append({'args': list(args), 'result': payload})
    return payload


def remote_packages(node, container, environment, report):
    root = '/home/talos/.talos/package-fixtures'
    setup = """import json, sys
from pathlib import Path
from zipfile import ZipFile

root = Path(sys.argv[1])
root.mkdir()
with ZipFile(root / 'skill.zip', 'w') as package:
    package.writestr('skill/SKILL.md', '---\\nname: remote-offline-demo\\ndescription: Remote package fixture.\\n---\\n')
manifest = {'name': 'remote-offline-demo', 'transport': {
    'type': 'streamable_http', 'url': 'http://127.0.0.1:1'}}
(root / 'mcp.json').write_text(json.dumps(manifest))
(root / 'mcp-v2.json').write_text(json.dumps(dict(manifest, description='Version two.')))
"""
    docker = ['docker', 'exec', container]
    subprocess.run([*docker, 'python3', '-c', setup, root], check=True, capture_output=True)
    evidence = []

    def cli(*args, failure=None):
        return invoke_cli([*args, '--node', node], evidence, environment, failure=failure)

    def sources():
        return {item['id'] for item in cli('marketplace', 'list')['sources']}

    skill_file = f'{root}/skill.zip'
    assert not Path(skill_file).exists()
    before = sources()
    cli('mcp', 'add', '--file', skill_file, failure='The package has no plugin of the selected type.')
    assert sources() == before

    skill = cli('skill', 'add', '--file', skill_file)['install']
    mcp = cli('mcp', 'add', '--file', f'{root}/mcp.json')['install']
    name = 'remote-offline-demo'
    assert skill['name'] == mcp['name'] == name
    assert skill['enabled'] and mcp['enabled']
    assert cli('skill', 'add', '--file', skill_file, '--replace')['install']['enabled'] is True
    assert cli('mcp', 'disable', name)['plugin']['status']['enabled'] is False
    replacement = cli('mcp', 'add', '--file', f'{root}/mcp-v2.json', '--replace')['install']
    assert replacement['enabled'] is False
    assert replacement['source']['source_id'] != mcp['source']['source_id']
    manifest = subprocess.check_output([*docker, 'cat', f"{replacement['installed_path']}/mcp.json"], text=True)
    assert json.loads(manifest)['description'] == 'Version two.'

    local_state = Path(environment['TALOS_HOME']) / 'plugins/plugin-installs.json'
    if local_state.is_file():
        assert all(row['name'] != name for row in json.loads(local_state.read_text())['installs'])
    assert cli('mcp', 'remove', name)['uninstalled']
    assert cli('skill', 'remove', name)['uninstalled']
    (report / 'remote-package-acceptance.json').write_text(json.dumps({
        'status': 'passed', 'nodeId': node, 'commands': evidence,
        'architecture': subprocess.check_output([*docker, 'uname', '-m'], text=True).strip(),
        'wrongKindLeavesNoSource': True, 'replacementRemainsDisabled': True,
        'clientHasNoRemoteInstall': True,
    }, indent=2))
    print('PASS remote Computer package kind validation and disabled replacement', flush=True)


def remote_cli(url, node, container, environment, http, data, report):
    catalog_root = '/home/talos/.talos/remote-cli-catalog'
    files = {
        'skills/remote-cli-skill/SKILL.md': '---\nname: remote-cli-skill\ndescription: Remote CLI evidence.\n---\nVERSION_ONE\n',
        'mcp/remote_cli_mcp/talos-mcp.json': json.dumps({'name': 'remote_cli_mcp', 'transport': {
            'type': 'stdio', 'command': '/usr/bin/python3',
            'args': ['server.py', '/home/talos/.talos/remote-cli-peer', 'normal'], 'env': {}, 'cwd': None}}),
        'mcp/remote_cli_mcp/server.py': (ROOT / 'talos-rs/crates/action/mcp/tests/fixtures/server.py').read_text(),
        'mcp/remote_cli_mcp/README.md': 'VERSION_ONE\n',
    }
    def write_files():
        script = "import json,sys;from pathlib import Path;root=Path(sys.argv[1]);files=json.load(sys.stdin);[( (root/name).parent.mkdir(parents=True,exist_ok=True),(root/name).write_text(text)) for name,text in files.items()]"
        subprocess.run(['docker', 'exec', '-i', container, 'python3', '-c', script, catalog_root],
            input=json.dumps(files), text=True, check=True, capture_output=True)
    write_files()
    catalog = data(http(url + '/v1/plugin/sources', {'nodeId': node, 'source': {
        'kind': 'local_folder', 'path': catalog_root, 'sparse_paths': []}, 'refresh': True}))
    assert {plugin['kind'] for plugin in catalog['plugins']} == {'skill', 'mcp_server'}
    evidence = []
    def cli(*args):
        return invoke_cli([*args, '--node', node], evidence, environment)
    installed = []
    for plugin in catalog['plugins']:
        install = cli('install', plugin['id'], '--disabled')['install']
        assert install['installed_path'].startswith('/home/talos/.talos/plugins/') and not install['enabled']
        installed.append(install)
        assert cli('enable', install['id'])['plugin']['status']['enabled']
        assert not cli('disable', install['id'])['plugin']['status']['enabled']
    listed = {row['id'] for row in cli('list')['plugins']}
    assert all(install['plugin_id'] in listed for install in installed)
    files = {name: text.replace('VERSION_ONE', 'VERSION_TWO') for name, text in files.items()}
    write_files()
    for install in installed:
        updated = cli('update', install['id'])['install']
        assert updated['id'] == install['id'] and not updated['enabled']
        assert updated['content_digest'] != install['content_digest']
        assert cli('uninstall', install['id'])['uninstalled']
        assert subprocess.run(['docker', 'exec', container, 'test', '-e', install['installed_path']]).returncode != 0
    local = json.loads((Path(environment['TALOS_HOME']) / 'plugins/plugin-installs.json').read_text())['installs']
    assert not any(row['name'] in ('remote_cli_mcp', 'remote-cli-skill') for row in local)
    (report / 'remote-cli-acceptance.json').write_text(json.dumps({
        'status': 'passed', 'nodeId': node, 'kinds': ['skill', 'mcp_server'],
        'clientHasNoRemoteInstall': True, 'commands': evidence}, indent=2))
    print('PASS real CLI -> Service -> outbound Docker Computer Plugin lifecycle; no remote installation on client', flush=True)
    remote_packages(node, container, environment, report)


if __name__ == '__main__':
    run()
