"""Disposable Computer deletion acceptance against real Cloud Auth and Talos HTTP/RPC."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import urllib.error
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'multi_computer'))
from e2e_net import connection_post, http_json_response
from fixture import Cluster, ROOT, REPORT, data, free_port, require, wait_for
from playwright.sync_api import sync_playwright, expect


def public(cluster, path, method='GET', body=None, user='alice', computer_id=None):
    return http_json_response(
        cluster.url + path,
        body=body,
        token=cluster.users[user]['access_token'],
        timeout=20,
        method=method,
        computer_id=computer_id,
    )[1]


def run(cluster):
    port = free_port()
    url = cluster.web_origin(port)
    cluster.start_connections()
    records = []
    for name in ('开发笔记本', '旧测试工作站'):
        records.append(data(public(cluster, '/v1/computers', 'POST', {'displayName': name, 'credentialExpiresAt': 2_000_000_000})))
    report = {
        'os': 'linux', 'osVersion': 'Ubuntu 24.04',
        'architecture': 'x86_64', 'hostname': 'fixture-computer', 'cpuModel': 'AMD Ryzen 7 7700',
        'logicalCpuCount': 16, 'memoryBytes': 32 * 1024**3, 'boardModel': 'ASUS TUF B650',
        'networkInterfaces': [], 'graphics': ['AMD Radeon Graphics'], 'runtimeVersion': '0.1.20',
    }
    for record in records:
        node_id = record['node']['nodeId']
        reg_status, reg_body = connection_post(
            cluster.connections_url + '/v1/connections/register',
            node_id,
            record['credential']['token'],
            {'systemInfo': report},
            cafile=str(cluster.cert),
        )
        require(reg_status == 200, f'Offline fixture registration failed ({reg_status}): {reg_body}')
        lease_token = data(reg_body)['leaseToken']
        unreg_status, unreg_body = connection_post(
            cluster.connections_url + '/v1/connections/unregister',
            node_id,
            lease_token,
            cafile=str(cluster.cert),
        )
        require(unreg_status == 200 and data(unreg_body)['unregistered'], f'Unregister failed ({unreg_status}): {unreg_body}')
        offline = data(public(cluster, '/v1/computers/' + node_id))
        require(not offline['available'], 'Unregistered Computer is still available')
        require(offline['systemInfo']['hostname'] == report['hostname'], 'Offline Computer lost its system report')
        require(offline['lastHeartbeatAt'] is not None, 'Offline Computer lost its last heartbeat')
    nodes = [record['node']['nodeId'] for record in records]
    old = nodes[1]
    path = '/v1/computers/' + old
    require(public(cluster, path, 'DELETE', user='bob')['error']['code'] == 'resourceNotFound', 'Non-owner deletion was accepted')
    env = dict(os.environ, VITE_API_PROXY_TARGET=cluster.url)
    cluster.start_process('web', ['pnpm', '--dir', str(ROOT / 'talos-app'), '--filter', 'talos-web', 'dev', '--host', '127.0.0.1', '--port', str(port), '--strictPort'], env)
    upstream = f'http://127.0.0.1:{port}'
    wait_for(lambda: urllib.request.build_opener(urllib.request.ProxyHandler({})).open(upstream, timeout=2).status == 200, 'Web development server')
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=os.environ.get('TALOS_E2E_CHROME_BIN', '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'), headless=True,
                args=['--ignore-certificate-errors-spki-list=' + cluster.web_spki()])
        context = browser.new_context(viewport={'width': 1560, 'height': 1050}, locale='zh-CN', timezone_id='Asia/Shanghai')
        context.add_init_script('sessionStorage.setItem("talos-web-auth-token", ' + json.dumps(cluster.web_session('alice')) + ');')
        # Seed before the store mounts: a late auth-state persistence write must
        # not overwrite a locale injected into an already running page.
        context.add_init_script('if (!localStorage.getItem("talos-web-ui")) localStorage.setItem("talos-web-ui", JSON.stringify({state:{locale:"zh-CN",uiTheme:"light"},version:0}));')
        page = context.new_page()
        page.goto(url + '/computers')
        expect(page.locator('html')).to_have_attribute('lang', 'zh-CN')
        topology = page.get_by_role('region', name='连接拓扑', exact=True)
        personal = topology.get_by_role('button', name=re.compile('开发笔记本'))
        personal_heading = topology.get_by_role('heading', name='个人电脑', exact=True)
        connections = topology.get_by_role('button', name='查看 Talos 连接 的详情')
        expect(personal).to_be_visible()
        expect(personal_heading).to_be_visible()
        expect(topology.get_by_role('heading', name='云电脑 Worker', exact=True)).to_have_count(0)
        expect(connections).to_be_visible()
        require(personal.bounding_box()['x'] < connections.bounding_box()['x'],
                'Wide topology does not place personal computers left of Talos Connections')
        curve = topology.get_by_test_id(f'rf__edge-computer:{nodes[0]}').locator('.react-flow__edge-path')
        expect(curve).to_have_attribute('d', re.compile(r'C'))
        connections.click()
        inspector = page.get_by_role('complementary', name='管理 Computer')
        expect(connections.get_by_text('在线', exact=True)).to_be_visible()
        expect(inspector.get_by_role('status')).to_have_text('在线')
        expect(inspector.get_by_text('talos-connections', exact=True)).to_be_visible()
        expect(inspector.get_by_text('已启用', exact=True)).to_be_visible()
        expect(inspector.get_by_text('服务端时间', exact=True)).to_be_visible()
        expect(personal.get_by_text('离线', exact=True)).to_be_visible()
        inspector.screenshot(path=str(REPORT / 'connections-online.png'))
        before = personal.bounding_box()
        before_curve = curve.get_attribute('d')
        page.mouse.move(before['x'] + before['width'] / 2, before['y'] + before['height'] / 2)
        page.mouse.down()
        page.mouse.move(before['x'] + before['width'] / 2 + 24, before['y'] + before['height'] / 2 + 30, steps=8)
        page.mouse.up()
        require(personal.bounding_box()['y'] > before['y'] + 15, 'Computer did not move with the drag')
        expect(curve).not_to_have_attribute('d', before_curve)
        expect(page.locator('.cmp-inspector h2')).to_have_text('Talos 连接')
        viewport = topology.locator('.react-flow__viewport')
        transform = viewport.evaluate('(node) => node.style.transform')
        canvas = topology.bounding_box()
        page.mouse.move(canvas['x'] + 12, canvas['y'] + canvas['height'] - 16)
        page.mouse.down()
        page.mouse.move(canvas['x'] + 42, canvas['y'] + canvas['height'] - 30, steps=8)
        page.mouse.up()
        expect(viewport).not_to_have_attribute('style', re.compile(re.escape(transform)))
        transform = viewport.evaluate('(node) => node.style.transform')
        topology.get_by_role('button', name='放大', exact=True).click()
        expect(viewport).not_to_have_attribute('style', re.compile(re.escape(transform)))
        topology.get_by_role('button', name='适应视图', exact=True).click()
        page.screenshot(path=str(REPORT / 'computers-topology-wide.png'), full_page=True)
        page.set_viewport_size({'width': 390, 'height': 900})
        expect(topology.locator('.react-flow__handle-bottom')).to_have_count(1)
        expect(topology.locator('.react-flow__handle-top')).to_have_count(len(nodes))
        expect(personal).to_be_visible()
        expect(connections).to_be_visible()
        require(connections.bounding_box()['y'] < personal.bounding_box()['y'],
                'Narrow topology does not show Talos Connections above its Computers')
        page.screenshot(path=str(REPORT / 'computers-topology-narrow.png'), full_page=True)
        page.set_viewport_size({'width': 1560, 'height': 1050})
        print('CASE connections_centered_computer_topology PASS', flush=True)

        page.locator('.cmp-content').get_by_role('button', name=re.compile('旧测试工作站')).first.click()
        expect(page.locator('.cmp-inspector h2')).to_have_text('旧测试工作站')
        expect(inspector.get_by_text('Talos 版本', exact=True)).to_be_visible()
        expect(inspector.get_by_text('最近心跳', exact=True)).to_be_visible()
        expect(inspector.get_by_text('Ubuntu 24.04', exact=True)).to_be_visible()
        expect(inspector.get_by_text('fixture-computer', exact=True)).to_be_visible()
        expect(inspector.get_by_text('0.1.20', exact=True)).to_be_visible()
        expect(inspector.get_by_text('最近心跳', exact=True).locator('..').locator('dd')).not_to_have_text('N/A')
        print('CASE offline_computer_retains_hardware_and_heartbeat PASS', flush=True)
        # Project details live on each Computer. Use the same path on both Computers
        # so switching the sidebar must follow the selected Computer's identity.
        project_names = ('Laptop Project', 'Workstation Project')
        directory = cluster.root / 'shared-project'
        directory.mkdir()
        for node, record in zip(nodes, records):
            cluster.start_node(
                node,
                owner='alice',
                node_id=node,
                credential_token=record['credential']['token'],
            )
        for node, name in zip(nodes, project_names):
            data(public(cluster, '/v1/projects', 'POST', {'nodeId': node, 'name': name, 'directory': str(directory)}, computer_id=node))
        page.get_by_role('button', name='进入电脑', exact=True).click()
        project_rows = page.locator('#talos-sidebar [data-sidebar-project-row] > button')
        expect(project_rows).to_have_text([project_names[1]])
        for index in (0, 1):
            computer = page.locator(f'aside button[data-computer-id="{nodes[index]}"]')
            computer.click()
            expect(computer).to_have_attribute('aria-pressed', 'true')
            expect(project_rows).to_have_text([project_names[index]])
        print('CASE web_project_sidebar_follows_selected_computer PASS', flush=True)
        for node in nodes:
            cluster.stop(cluster.nodes[node]['process'])
            wait_for(lambda node=node: not cluster.info(node).get('available'), 'Computer offline before deletion')
        page.goto(url + '/computers')
        page.locator('.cmp-content').get_by_role('button', name=re.compile('旧测试工作站')).first.click()
        actions = page.locator('.cmp-registration-actions')
        expect(actions.get_by_role('button', name='停用', exact=True)).to_be_visible()
        expect(actions.get_by_role('button', name='移除注册', exact=True)).to_be_visible()
        rects = actions.locator('button').evaluate_all('(buttons)=>buttons.map(b=>{const r=b.getBoundingClientRect();return {top:r.top,left:r.left,width:r.width}})')
        require(abs(rects[0]['top'] - rects[1]['top']) < 2 and rects[1]['left'] > rects[0]['left'], 'Bottom actions are not side by side')
        actions.scroll_into_view_if_needed()
        page.screenshot(path=str(REPORT / 'computers-actions-zh.png'), full_page=True)
        viewport = page.viewport_size
        page.set_viewport_size({**viewport, 'height': 1560})
        inspector.get_by_role('heading', name='旧测试工作站', level=2, exact=True).scroll_into_view_if_needed()
        page.locator('.cmp-inspector').screenshot(path=str(REPORT / 'computer-details-zh.png'))
        page.set_viewport_size(viewport)
        previously_reported = data(public(cluster, path))
        actions.get_by_role('button', name='停用', exact=True).click()
        expect(actions.get_by_role('button', name='启用', exact=True)).to_be_visible()
        disabled = data(public(cluster, path))
        require(disabled['status'] == 'disabled' and not disabled['available'], 'Disable did not reach the real Service')
        require(disabled['systemInfo'] == previously_reported['systemInfo'] and
                disabled['lastHeartbeatAt'] == previously_reported['lastHeartbeatAt'], 'Disable cleared reported Computer details')
        actions.get_by_role('button', name='启用', exact=True).click()
        expect(actions.get_by_role('button', name='停用', exact=True)).to_be_visible()
        enabled = data(public(cluster, path))
        require(enabled['status'] == 'enabled' and not enabled['available'], 'Enable must wait for a new lease')
        require(enabled['lastHeartbeatAt'] == previously_reported['lastHeartbeatAt'], 'Enable cleared the last heartbeat')
        print('CASE personal_computer_retains_report_through_disable_enable PASS', flush=True)
        actions.get_by_role('button', name='移除注册', exact=True).click()
        dialog = page.get_by_role('dialog')
        expect(dialog).to_contain_text('工作区文件均会保留')
        page.screenshot(path=str(REPORT / 'computers-confirm-zh.png'), full_page=True)
        dialog.get_by_role('button', name='取消', exact=True).click()
        require(data(public(cluster, '/v1/computers'))['total'] == 2, 'Cancel changed registration')
        page.evaluate('const s=JSON.parse(localStorage.getItem("talos-web-ui"));s.state.locale="en";localStorage.setItem("talos-web-ui",JSON.stringify(s))')
        page.reload()
        page.locator('.cmp-content').get_by_role('button', name=re.compile('旧测试工作站')).first.click()
        page.locator('.cmp-registration-actions').get_by_role('button', name='Remove registration', exact=True).click()
        expect(page.get_by_role('dialog')).to_contain_text('Projects, sessions, history and Workspace files are kept')
        page.screenshot(path=str(REPORT / 'computers-confirm-en.png'), full_page=True)
        page.get_by_role('dialog').get_by_role('button', name='Remove registration', exact=True).click()
        expect(page.get_by_role('dialog')).to_have_count(0)
        expect(page.locator('.cmp-content')).not_to_contain_text('旧测试工作站')
        require(data(public(cluster, '/v1/computers'))['total'] == 1, 'Successful deletion left an authoritative directory entry')
        page.screenshot(path=str(REPORT / 'computers-removed-en.png'), full_page=True)
        saved = page.evaluate('JSON.parse(localStorage.getItem("talos-web-ui")).state.selectedComputers')
        require('' in saved.values() and old not in saved.values(), 'Deleted selection redirected or remained selected')
        rej_status, rejected = connection_post(
            cluster.connections_url + '/v1/connections/register',
            old,
            records[1]['credential']['token'],
            {'systemInfo': None},
            cafile=str(cluster.cert),
        )
        require(
            rej_status == 401 and rejected.get('error', {}).get('code') == 'unauthenticated',
            f'Deleted registration credential was accepted: status={rej_status} body={rejected}',
        )
        require(data(public(cluster, path, 'DELETE'))['nodeId'] == old, 'Deletion retry is not idempotent')

        # Clearing a removed selection must lead to a usable homepage, not an
        # empty Projects/Chats sidebar. The remaining registered Computer is offline.
        page.goto(url + '/')
        expect(page.get_by_role('heading', name='Choose a computer', exact=True)).to_be_visible()
        expect(page.get_by_role('banner')).to_have_count(0)
        require(page.get_by_role('main').bounding_box()['y'] <= 1, 'Hidden homepage header left empty space')
        expect(page.locator('#talos-sidebar')).to_have_count(0)
        expect(page.get_by_role('link', name='New chat', exact=True)).to_have_count(0)
        page.screenshot(path=str(REPORT / 'homepage-choose-computer.png'), full_page=True)
        page.locator('main').get_by_role('button', name=re.compile('开发笔记本')).click()
        expect(page.locator('#talos-sidebar')).to_be_visible()
        expect(page.get_by_role('heading', name='Start with one clear prompt')).to_be_visible()
        remaining = records[0]['node']['nodeId']
        require(data(public(cluster, '/v1/computers/' + remaining, 'DELETE'))['nodeId'] == remaining,
                'Final disposable Computer was not removed')
        personal = page.get_by_role('region', name='Home', exact=True)
        expect(personal.get_by_role('heading', name='Connect a personal computer')).to_be_visible(timeout=15000)
        expect(page.locator('#talos-sidebar')).to_have_count(0)
        for width in (1560, 390):
            page.set_viewport_size({'width': width, 'height': 900})
            page.reload()
            expect(personal.get_by_role('heading', name='Connect a personal computer')).to_be_visible()
            expect(personal).to_contain_text('same account')
            expect(page.get_by_role('banner')).to_have_count(0)
            require(page.get_by_role('main').bounding_box()['y'] <= 1, 'Empty directory retained a header spacer')
            expect(page.get_by_role('dialog')).to_have_count(0)
            expect(page.get_by_role('tablist')).to_have_count(0)
            expect(page.get_by_role('tab', name='Talo', exact=True)).to_have_count(0)
        page.screenshot(path=str(REPORT / 'homepage-no-computers.png'), full_page=True)
        print('CASE computer_home_selection_inline_guide_and_restricted_talo PASS', flush=True)

        # Search must discover a Computer outside the initial directory response.
        registered = [data(public(cluster, '/v1/computers', 'POST', {
            'displayName': f'Homepage Computer {index:02}', 'credentialExpiresAt': 2_000_000_000,
        }))['node'] for index in range(1, 26)]
        initial = data(public(cluster, '/v1/computers?limit=20'))
        loaded = {node['nodeId'] for node in initial['data']}
        target = next(node for node in registered if node['nodeId'] not in loaded)
        page.set_viewport_size({'width': 1560, 'height': 900})
        page.reload()
        search = page.get_by_role('searchbox', name='Search personal computers')
        expect(search).to_be_visible()
        rows = page.locator('main [data-computer-id]')
        expect(rows).to_have_count(len(initial['data']))
        expect(page.get_by_role('button', name='Show more', exact=True)).to_have_count(0)
        require(rows.first.evaluate('(row) => row.parentElement.scrollHeight > row.parentElement.clientHeight'),
                'Long homepage list does not scroll internally')
        page.screenshot(path=str(REPORT / 'homepage-long-list.png'), full_page=True)
        search.fill(target['displayName'])
        expect(rows).to_have_count(1)
        expect(page.locator(f'main [data-computer-id="{target["nodeId"]}"]')).to_be_visible()
        page.screenshot(path=str(REPORT / 'homepage-search-match.png'), full_page=True)
        search.fill('no-such-homepage-computer')
        expect(page.locator('main').get_by_text('No personal computers found', exact=True)).to_be_visible()
        expect(page.get_by_role('heading', name='Choose a computer', exact=True)).to_be_visible()
        search.fill('')
        expect(rows).to_have_count(len(initial['data']))
        print('CASE computer_home_long_list_server_search_and_clear PASS', flush=True)
        browser.close()
    print('CASE computer_delete_owner_offline_status_cancel_confirm_i18n_selection_credentials PASS', flush=True)


if __name__ == '__main__':
    if '--contract-auth' in sys.argv:
        from deletion_auth_fixture import ContractAuthCluster
        cluster = ContractAuthCluster()
        print('DETAIL auth=explicit-contract-fixture; Computer Gateway/Service/Store are real', flush=True)
    else:
        cluster = Cluster()
        print('DETAIL auth=real-isolated-cloud', flush=True)
    try:
        run(cluster)
    finally:
        cluster.close()
