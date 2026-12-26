"""Drive real managed turns through the production Electron renderer and preload."""
import re
import subprocess
import threading
import uuid

from playwright.sync_api import expect, sync_playwright

import fixture
from e2e_net import MACOS_BROWSER_FLAGS
from lifecycle import own_process
from native_engine import stop_owned
from workspace_resources.desktop_runtime import cdp_ready, prepare_entry, prepare_renderer


def check_turn(page, mock, mode):
    # Hold the model at navigation and click so the user can type and collapse
    # between real MCP actions regardless of renderer or model timing.
    navigate, filled, click = threading.Event(), threading.Event(), threading.Event()

    def before_action(action):
        if action == 'browser_navigate':
            fixture.require(navigate.wait(45), 'Chat did not become ready')
        if action == 'browser_click':
            filled.set()
            fixture.require(click.wait(45), 'Workspace was not collapsed')

    mock.before_browser_action = before_action
    try:
        drive_turn(page, mode, navigate, filled, click)
    finally:
        navigate.set()
        click.set()
        mock.before_browser_action = None


def drive_turn(page, mode, navigate, filled, click):
    session = str(uuid.uuid4())
    prompt = f'Fill and submit the {mode} browser fixture.'
    fixture.data(page.evaluate("""params => window.talos.invoke('turn/start', params)""", {
        'providerKind': 'kernel',
        'nodeId': 'local', 'sessionId': session, 'clientRequestId': str(uuid.uuid4()),
        'input': {'content': [{'type': 'text', 'text': prompt}]},
        'modelSelection': {'modelRef': {'provider': fixture.MODEL_PROVIDER, 'id': fixture.MODEL['id']},
                           'reasoningEffort': None},
        'projectId': None, 'currentDirectory': None, 'userPermissionMode': 'fullAccess'}))
    panel = page.locator('#talos-right-workspace[open]')
    if mode == 'background':
        navigate.set()
        fixture.require(filled.wait(45), 'Background form was not filled')
        expect(panel).to_have_count(0)
    page.evaluate('id => { location.hash = "/sessions/" + id }', session)
    page.get_by_text(prompt, exact=True).last.wait_for()
    editor = page.locator('textarea:visible, [contenteditable=true]:visible').last
    toggle = page.locator('#talos-workspace-toggle')
    editor.fill('Draft')
    expect(editor).to_be_focused()
    expect(panel).to_have_count(0)
    navigate.set()
    fixture.require(filled.wait(45), 'Form was not filled')
    if mode == 'wide':
        expect(panel).to_have_attribute('data-presentation', 'split')
        expect(editor).to_be_focused()
        page.keyboard.insert_text(' continues')
        assert editor.evaluate('el => el.value ?? el.innerText') == 'Draft continues'
    elif mode == 'narrow':
        expect(toggle).to_have_text(re.compile('View browser|查看浏览器'))
        expect(panel).to_have_count(0)
        expect(editor).to_be_focused()
        toggle.click()
        expect(panel).to_have_attribute('data-presentation', 'modal')
    if mode != 'background':
        expect(panel.get_by_role('tab', selected=True)).to_have_text('Native Computer fixture')
        page.screenshot(path=fixture.REPORT / f'agent-{mode}.png')
        toggle.click()
    expect(panel).to_have_count(0)
    click.set()
    page.get_by_text('BROWSER_COMPUTER_ACCEPTANCE_OK').last.wait_for(timeout=45_000)
    expect(panel).to_have_count(0)


def exercise_panel(home, electron, env, mock):
    renderer = prepare_renderer(home, fixture.REPORT)
    port = fixture.free_port()
    endpoint = f'http://127.0.0.1:{port}'
    process = subprocess.Popen([str(electron), *MACOS_BROWSER_FLAGS, str(prepare_entry(home)), f'--remote-debugging-port={port}'],
        env=dict(env, TALOS_DESKTOP_RENDERER_URL=renderer.as_uri()), start_new_session=True)
    own_process(process)
    try:
        fixture.wait(lambda: cdp_ready(process, endpoint), 'Production Desktop CDP')
        with sync_playwright() as playwright:
            context = playwright.chromium.connect_over_cdp(endpoint).contexts[0]
            page = context.pages[0] if context.pages else context.wait_for_event('page')
            page.wait_for_url(re.compile('^' + re.escape(renderer.as_uri())))
            expect(page.locator('#talos-workspace-toggle')).to_be_enabled(timeout=45_000)
            for width, mode in [(1280, 'wide'), (1280, 'background'), (980, 'narrow')]:
                page.set_viewport_size({'width': width, 'height': 760})
                check_turn(page, mock, mode)
    finally:
        stop_owned(process)
