"""Exercise the Git composer against the production Desktop and local runtime."""
import re
import subprocess
from urllib.parse import urlsplit
from uuid import uuid4

from desktop_resources import invoke
from fixture import REPORT, require
from playwright.sync_api import expect
from preview_fixture import ModelReply


def git(directory, *args):
    return subprocess.check_output(['git', '-C', str(directory),
        '-c', 'user.name=Talos Test', '-c', 'user.email=talos@example.test',
        '-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null',
        *args], text=True).strip()


def exercise_git_composer(page, token, home, model, node):
    repository = home.resolve() / 'composer-git'
    repository.mkdir()
    git(repository, 'init', '--quiet', '--template=', '--initial-branch=main')
    notes = repository / 'NOTES.md'
    notes.write_text('# Main branch notes\n')
    git(repository, 'add', 'NOTES.md')
    git(repository, 'commit', '--quiet', '-m', 'Seed main')
    git(repository, 'switch', '--quiet', '-c', 'fixture')
    notes.write_text('# Fixture branch notes\n')
    git(repository, 'commit', '--quiet', '-am', 'Seed fixture')
    git(repository, 'switch', '--quiet', 'main')
    outside = home.resolve() / 'git-outside-project.md'
    outside.write_text('# Outside the Git project\n')
    project = invoke(page, token, 'project/create', {
        'nodeId': node, 'name': 'Composer Git project', 'directory': str(repository),
    })['project']
    session = f'sess_{uuid4().hex}'
    ModelReply.text = f'Open `NOTES.md` or [Outside Git project](<{outside}>)'
    invoke(page, token, 'turn/start', {
        'providerKind': 'kernel',
        'nodeId': node, 'sessionId': session, 'projectId': project['project_id'],
        'currentDirectory': None, 'clientRequestId': str(uuid4()), 'userPermissionMode': 'fullAccess',
        'modelSelection': {'modelRef': model, 'reasoningEffort': None},
        'input': {'content': [{'type': 'text', 'text': 'Inspect the Git project.'}]},
    })
    page.goto(page.url.split('#', 1)[0] + '#/sessions/' + session)
    workspace = page.get_by_role('dialog', name='Right workspace', exact=True)
    page.get_by_role('link', name='Outside Git project', exact=True).click(timeout=45_000)
    expect(workspace.get_by_role('heading', name='Outside the Git project')).to_be_visible()
    page.get_by_role('link', name='NOTES.md', exact=True).click()
    expect(workspace.get_by_role('heading', name='Main branch notes')).to_be_visible()

    settings = page.get_by_role('button', name='Additional settings', exact=True)
    editor = page.locator('[data-smoke=chat-composer-input]')

    def open_settings():
        expect(settings).to_have_count(0)
        row = page.locator('[data-sidebar-project-row]').filter(
            has=page.get_by_role('button', name='Composer Git project', exact=True))
        row.hover()
        row.get_by_role('button', name='New chat in project').click()
        expect(settings).to_be_enabled(timeout=45_000)
        settings.click()

    def choose_branch(name, current):
        page.get_by_role('button', name=f'Branch {current}', exact=True).click()
        search = page.get_by_role('searchbox', name='Search branches', exact=True)
        expect(search).to_be_focused()
        search.fill(name)
        page.get_by_role('button', name=name, exact=True).click()

    def send(message):
        editor.fill(message)
        editor.press('Enter')

    open_settings()
    expect(page.get_by_role('switch', name='New worktree')).not_to_be_checked()
    choose_branch('fixture', 'main')
    send('Switch to the selected checkout.')
    page.get_by_role('link', name='NOTES.md', exact=True).click(timeout=45_000)
    expect(workspace.get_by_role('heading', name='Fixture branch notes')).to_be_visible(timeout=45_000)
    expect(page.get_by_text('Switched to branch fixture.', exact=True)).to_be_visible()
    require(git(repository, 'branch', '--show-current') == 'fixture', 'Branch mode did not switch the selected checkout')

    open_settings()
    page.get_by_role('button', name='Branch fixture', exact=True).click()
    page.get_by_role('searchbox', name='Search branches', exact=True).fill('no matching branch')
    page.get_by_role('button', name='Create and checkout new branch…', exact=True).click()
    page.get_by_role('textbox', name='New branch name', exact=True).fill('composer/fixture')
    page.get_by_role('button', name='Use new branch', exact=True).click()
    send('Create the staged branch.')
    expect(page.get_by_text('Creating branch…', exact=True)).to_be_visible(timeout=45_000)
    expect(page.get_by_text('Created branch composer/fixture.', exact=True)).to_be_visible()
    require(git(repository, 'branch', '--show-current') == 'composer/fixture', 'The named branch was not created in place')

    open_settings()
    page.get_by_role('switch', name='New worktree').click()
    choose_branch('main', 'composer/fixture')
    send('Create the selected linked worktree.')
    expect(page.get_by_text('Creating worktree…', exact=True)).to_be_visible(timeout=45_000)
    expect(page.get_by_text(re.compile(r'^Created worktree at '))).to_have_count(1)
    session = urlsplit(page.url).fragment.split('?', 1)[0].rsplit('/', 1)[-1]
    source = {'source': {'kind': 'session', 'sessionId': session}}
    first = invoke(page, token, 'git/checkout/read', source)['checkout']
    require(first['checkoutRoot'].startswith(str(home.resolve() / 'worktrees') + '/'),
            'The Session did not bind a linked checkout under Computer home')
    page.get_by_role('link', name='Outside Git project', exact=True).click()
    page.get_by_role('link', name='NOTES.md', exact=True).click()
    expect(workspace.get_by_role('heading', name='Main branch notes')).to_be_visible()

    expect(settings).to_have_count(0)
    prompt = 'Implement this in a new worktree. Do not change the public API.'
    ModelReply.tool_plans[prompt] = [
        ('ToolSearch', {'query': 'worktree'}),
        ('worktree', {'action': 'create', 'baseRef': None}),
        ('Write', {'path': 'computer-context.txt', 'content': 'Written after binding in the same Turn.'}),
    ]
    ModelReply.text = 'Worktree tool completed.'
    send(prompt)
    expect(page.get_by_text('Worktree tool completed.', exact=True)).to_be_visible(timeout=45_000)
    expect(settings).to_have_count(0)
    second = invoke(page, token, 'git/checkout/read', source)['checkout']
    require(first['checkoutRoot'] != second['checkoutRoot'], 'Model worktree tool did not rebind the same Session')
    from pathlib import Path
    require((Path(second['checkoutRoot']) / 'computer-context.txt').read_text() == 'Written after binding in the same Turn.',
            'The next Write tool did not use the new Computer checkout')
    require(not (Path(first['checkoutRoot']) / 'computer-context.txt').exists(),
            'The tool wrote into the previous checkout')
    require(git(first['checkoutRoot'], 'branch', '--show-current') == first['currentBranch'].removeprefix('refs/heads/'),
            'Worktree rebinding modified or removed the previous checkout')
    workspace.get_by_role('tab', name=outside.name, exact=True).click()
    expect(workspace.get_by_role('heading', name='Outside the Git project')).to_be_visible()

    page.reload()
    expect(page.get_by_text('Worktree tool completed.', exact=True)).to_be_visible(timeout=45_000)
    page.screenshot(path=str(REPORT / 'native-composer-git-timeline.png'), full_page=True)
