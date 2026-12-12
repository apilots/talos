"""Shared production Electron startup for disposable desktop acceptance profiles."""
import json
import os
from pathlib import Path
import subprocess
import urllib.request

ROOT = Path(__file__).resolve().parents[3]


def prepare_entry(home):
    """Only select the disposable Electron profile before loading production main."""
    entry = home / 'production-entry'
    entry.mkdir(parents=True, exist_ok=True)
    (home / 'electron-profile').mkdir(mode=0o700, exist_ok=True)
    package = json.loads((ROOT / 'talos-app/desktop/package.json').read_text())
    (entry / 'package.json').write_text(json.dumps({
        'name': 'talos-desktop-resources-e2e', 'version': package['version'],
        'type': 'module', 'main': 'main.mjs'}))
    (entry / 'main.mjs').write_text('''import path from 'node:path';
import {pathToFileURL} from 'node:url';
import {app} from 'electron';
app.setPath('userData', path.join(process.env.TALOS_HOME, 'electron-profile'));
app.commandLine.appendSwitch('remote-debugging-address', '127.0.0.1');
await import(pathToFileURL(path.join(process.env.TALOS_RESOURCE_DIR, 'talos-app/desktop/dist/main.js')).href);
''')
    return entry


def prepare_renderer(home, report):
    """Build the product hash-router renderer without replacing shared build output."""
    destination = home / 'renderer'
    env = dict(os.environ, VITE_TALOS_DESKTOP='1', TALOS_WEB_BASE='./')
    with (report / 'desktop-resources-renderer-build.log').open('wb') as output:
        subprocess.run(['pnpm', '--dir', str(ROOT / 'talos-app/web'), 'exec', 'vite',
                        'build', '--outDir', str(destination)], env=env,
                       stdout=output, stderr=subprocess.STDOUT, check=True, timeout=180)
    renderer = destination / 'index.html'
    if not renderer.is_file():
        raise RuntimeError('Desktop product renderer was not built')
    return renderer


def cdp_ready(process, endpoint):
    if process.poll() is not None:
        raise RuntimeError('Owned production Desktop exited before CDP admission')
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(endpoint + '/json/version', timeout=2) as response:
        document = json.load(response)
    return bool(document.get('webSocketDebuggerUrl'))
