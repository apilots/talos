"""Exercise a cold Docker desktop while the packaged Chromium cannot execute."""
import json
import subprocess
import uuid

from home import WORKSPACE, desktop_windows
from media import Viewer


def desktop_without_chromium(url, node, container, http, data, wait, report):
    def state():
        return data(http(url + '/v1/browser', {'nodeId': node, 'operation': {'kind': 'read'}}, computer_id=node))

    package = json.loads(subprocess.check_output(
        ['docker', 'exec', container, 'cat', '/opt/talos/browser/runtime.json']))
    subprocess.run(['docker', 'exec', '--user', '0', container, 'chmod', 'a-x', package['chromium']],
                   check=True)
    viewer_id = str(uuid.uuid4())
    snapshot = state()
    grant = {'nodeId': node, 'targetId': 'managed', 'viewerId': viewer_id,
             'generation': snapshot['control']['generation'], 'inputMode': 'readOnly',
             'controllerId': None, 'inputEpoch': None}
    viewer = Viewer(url, data(http(url + '/v1/desktop/open', grant, computer_id=node)))
    try:
        viewer.frame()
        wait(lambda: state()['targets'][0]['readiness']['status'] == 'unavailable',
             'Failed Chromium reported independently of the live desktop')
    finally:
        viewer.close()
    handoff = data(http(url + '/v1/browser', {'nodeId': node, 'operation': {
        'kind': 'takeControl', 'expectedRevision': state()['control']['revision']}}, computer_id=node))['control']
    grant.update(generation=handoff['generation'], inputMode='control',
                 controllerId=handoff['owner']['controllerId'], inputEpoch=handoff['epoch'])
    viewer = Viewer(url, data(http(url + '/v1/desktop/open', grant, computer_id=node)))
    try:
        wait(lambda: state()['control']['owner']['kind'] == 'human', 'Desktop control handshake')
        viewer.click(708, 852)
        wait(lambda: any('= "Terminal"' in w['properties'] for w in desktop_windows(container)),
             'Terminal opened through the dock')
        viewer.text('echo desktop-reachable > terminal-proof.txt')
        viewer.press(0xff0d)
        def written():
            result = subprocess.run(['docker', 'exec', container, 'cat', WORKSPACE + '/terminal-proof.txt'],
                                    text=True, capture_output=True)
            return result.returncode == 0 and result.stdout == 'desktop-reachable\n'
        wait(written, 'Terminal wrote into the desktop workspace')
        viewer.click(750, 852)
        wait(lambda: any('"pcmanfm"' in w['properties'].lower() for w in desktop_windows(container)),
             'File manager opened through the dock')
        viewer.frame(report / 'desktop-without-chromium.png')
        assert state()['targets'][0]['readiness']['status'] == 'unavailable'
    finally:
        viewer.close()
