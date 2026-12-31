"""Package ownership and additive hosted acceptance selection (no network/tools required)."""
from __future__ import annotations

from dataclasses import dataclass, field
import importlib.util
import json
import os
from pathlib import Path
import tomllib

ROOT = Path(__file__).resolve().parents[2]
CATEGORIES = ('webui', 'desktop', 'tui', 'server')
CI_PROVIDED_ENV = frozenset({'TALOS_E2E_SERVER_IMAGE', 'TALOS_E2E_CONNECTIONS_IMAGE'})
MIGRATION_GROUPS = frozenset({
    '06_tools', '08_tui', '09_app_server', '13_interaction', '17_multi_computer', '18_computer_workspace',
})
AUTOMATION_TARGET = 'case:24_automation/01_session_automation'
AUTOMATION_WEB_TARGET = 'case:24_automation/02_web_entry'
AUTOMATION_TUI_TARGET = 'case:24_automation/03_tui_entry'
HTTP_CHAT_TARGET = (
    'case:02_session_lifecycle\n'
    'case:03_messages_http_sse\n'
    'case:05_cli/bilingual_chat\n'
    'case:06_tools/http_bash'
)
CLI_MOCK_TARGET = 'case:05_cli/full_flow\ncase:06_tools/cli_bash'
MULTI_COMPUTER_TARGET = (
    'case:17_multi_computer/01_registration\n'
    'case:17_multi_computer/07_lease_expiry\n'
    'case:17_multi_computer/08_rpc_boundaries'
)
SERVER_TARGETS = {
    'models': 'group:01_models',
    'http-chat': HTTP_CHAT_TARGET,
    'memory': 'case:07_memory/workspace_docs_api',
    'app-server': 'case:09_app_server/smoke_e2e\ncase:09_app_server/desktop_recovery\ncase:09_app_server/session_ownership',
    'automation': AUTOMATION_TARGET,
    'gateway-contracts': 'group:25_gateway_contracts',
    'agent-team': 'group:26_agent_team',
    'registration': 'case:09_app_server/computer_deletion',
    'files': 'group:12_files', 'sandbox': 'group:14_sandbox',
    'output-logs': 'case:06_tools/output_logs',
    'multi-computer': MULTI_COMPUTER_TARGET,
    'computer-output-logs': 'case:18_computer_workspace/12_output_logs',
}


def scenario_runner(root: Path = ROOT):
    spec = importlib.util.spec_from_file_location('ci_runner', root / 'talos-e2e/scripts/runner.py')
    runner = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(runner)
    return runner


EXISTING_MOCK_OWNED = frozenset(
    item.split(':', 1)[1] + '.sh'
    for target in (HTTP_CHAT_TARGET, CLI_MOCK_TARGET)
    for item in target.splitlines()
)


def migrated_tasks(root: Path = ROOT) -> list[tuple[str, str, tuple[str, ...], str]]:
    """Single catalog pass for newly mock-migrated cases in groups 06/08/09/13/17/18."""
    runner = scenario_runner(root)
    scenario_root = root / 'talos-e2e/scenarios'
    buckets: dict[tuple[str, str, bool, bool, bool], list[str]] = {}
    for case in runner.discover(scenario_root):
        group = case.split('/', 1)[0]
        if group not in MIGRATION_GROUPS or case in EXISTING_MOCK_OWNED:
            continue
        req = runner.requirements(scenario_root, case, model_mode='mock')
        if runner.case_model_classification(req) != 'mock':
            continue
        checks = set(req.get('checks', []))
        if 'cloud' in checks or (set(req.get('env', [])) - CI_PROVIDED_ENV):
            continue
        binaries = set(req.get('binaries', []))
        category = (
            'desktop' if 'display' in checks
            else 'webui' if 'chrome' in checks
            else 'tui' if ('cli' in binaries and 'server' not in binaries)
            else 'server'
        )
        # Keep workspace installs out of Rust-only scenarios in the same group.
        workspace = 'pnpm' in req.get('commands', [])
        buckets.setdefault((group, category, 'multi_computer_auth' in checks, 'caddy' in checks, workspace), []).append(case)
    return [
        (group, category, tuple(ordered := sorted(cases)), '\n'.join('case:' + c.removesuffix('.sh') for c in ordered))
        for (group, category, *_), cases in sorted(buckets.items())
    ]


def select_migrated(
    tasks: list[tuple[str, str, tuple[str, ...], str]],
    *,
    groups: set[str] | frozenset[str] | None = None,
    categories: set[str] | frozenset[str] | None = None,
    case: str | None = None,
) -> dict[str, set[str]]:
    selected: dict[str, set[str]] = {c: set() for c in CATEGORIES}
    for group, category, cases, target in tasks:
        if (groups is not None and group not in groups) or (categories is not None and category not in categories):
            continue
        if case is not None and case not in cases:
            continue
        selected[category].add(target)
    return selected


def client_group_targets(group: str, root: Path = ROOT) -> dict[str, set[str]]:
    """Use the existing catalog and prerequisites, not case names, for client groups."""
    runner = scenario_runner(root)
    scenario_root = root / 'talos-e2e/scenarios'
    targets = {category: set() for category in CATEGORIES}
    for case in runner.select(scenario_root, group=group):
        checks = set(runner.requirements(scenario_root, case).get('checks', []))
        category = ('server' if 'server_image' in checks else
                    'desktop' if 'display' in checks else 'webui')
        targets[category].add('case:' + case.removesuffix('.sh'))
    return targets


WORKSPACE_CASES = client_group_targets('22_workspace_resources')
PREVIEW_CASES = client_group_targets('21_resource_preview')
NATIVE_BROWSER_CASES = client_group_targets('20_browser_workspace')['desktop']
CONTAINER_CASES = client_group_targets('23_browser_container')
SERVER_CONTAINER_CASES = CONTAINER_CASES['server']
BROWSER_CASES = (WORKSPACE_CASES['webui'] | WORKSPACE_CASES['desktop']
                 | NATIVE_BROWSER_CASES | CONTAINER_CASES['desktop'])
RUNNING_TURN_TARGET = 'case:09_app_server/running_turn'
TUI_TARGET = 'case:08_tui/controlled_chat'
EXEC_TARGET = 'case:05_cli/exec_unattended'
IMAGE_EVIDENCE_TARGET = 'case:05_cli/exec_image_evidence'
PLUGIN_CLI_TARGET = 'case:05_cli/plugin_lifecycle'
GATEWAY_CLI_TARGET = 'case:05_cli/gateway_attachment'
PLUGIN_API_TARGET = 'case:09_app_server/plugin_api_lifecycle'
MEDIA_OWNERS = ('desktop-media', 'desktop-ipc', 'desktop-server-requests', 'ipc-guard',
                'ipc.', 'preload.', 'app-server-controller')


def is_document(path: str) -> bool:
    if not path.lower().endswith(('.md', '.mdx', '.rst', '.adoc')):
        return False
    if not path.startswith(('docs/', 'spec/')) and any(
            part in Path(path).parts for part in ('resources', 'templates', 'fixtures', 'prompts')):
        return False
    name = Path(path).name.lower()
    return (path.startswith(('docs/', 'spec/', '.github/')) or '/' not in path
            or name.startswith(('readme.', 'readme_', 'changelog.', 'contributing.', 'contributing_'))
            or name in ('agents.md', 'lifecycle.md', 'implementation_plan.md'))


@dataclass
class PackageGraph:
    roots: dict[str, str]
    dependencies: dict[str, set[str]]

    def closure(self, names: set[str], *, reverse: bool = False) -> set[str]:
        edges = self.dependencies
        if reverse:
            edges = {name: {n for n, deps in edges.items() if name in deps} for name in self.roots}
        result, pending = set(names), list(names)
        while pending:
            for name in edges.get(pending.pop(), set()) - result:
                result.add(name)
                pending.append(name)
        return result

    def owner(self, path: str) -> str | None:
        return next((n for n, root in sorted(self.roots.items(), key=lambda p: -len(p[1]))
                     if path.startswith(root + '/')), None)


def rust_graph(root: Path = ROOT) -> PackageGraph:
    workspace = tomllib.loads((root / 'talos-rs/Cargo.toml').read_text())
    roots, dependencies = {}, {}
    for member in workspace['workspace']['members']:
        path = root / 'talos-rs' / member / 'Cargo.toml'
        # A deleted/moved member must fail planning until its manifest is consistent.
        data = tomllib.loads(path.read_text())
        name = data['package']['name']
        roots[name] = Path(os.path.normpath(path.parent)).relative_to(root).as_posix()
        deps = set()
        for table in [data, *data.get('target', {}).values()]:
            for key in ('dependencies', 'dev-dependencies', 'build-dependencies'):
                for alias, dep in table.get(key, {}).items():
                    if isinstance(dep, dict) and dep.get('workspace'):
                        dep = workspace.get('workspace', {}).get('dependencies', {}).get(alias)
                    if isinstance(dep, dict) and 'path' in dep:
                        deps.add(dep.get('package', alias))
        dependencies[name] = deps
    return PackageGraph(roots, dependencies)


def frontend_graph(root: Path = ROOT) -> PackageGraph:
    manifests = [root / 'talos-app/web/package.json', root / 'talos-app/desktop/package.json',
                 *sorted((root / 'sdk/typescript/packages').glob('*/package.json'))]
    roots, dependencies = {}, {}
    for path in manifests:
        data = json.loads(path.read_text())
        name = data['name']
        roots[name] = path.parent.relative_to(root).as_posix()
        dependencies[name] = {n for key in ('dependencies', 'devDependencies', 'peerDependencies')
                              for n, version in data.get(key, {}).items() if version.startswith('workspace:')}
    return PackageGraph(roots, dependencies)


@dataclass
class Impact:
    rust: set[str] = field(default_factory=set)
    frontend: set[str] = field(default_factory=set)
    targets: dict[str, set[str]] = field(default_factory=lambda: {c: set() for c in CATEGORIES})
    installer: bool = False
    mcp: bool = False
    harness: bool = False
    is_full: bool = False

    def full(self, rust: PackageGraph, frontend: PackageGraph, *, frontend_checks: bool = True) -> None:
        self.rust.update(rust.roots)
        if frontend_checks:
            self.frontend.update(frontend.roots)
        self.targets['server'].update(SERVER_TARGETS.values())
        self.targets['server'].add(PLUGIN_API_TARGET)
        self.targets['server'].update(CONTAINER_CASES['server'])
        self.targets['desktop'].update(BROWSER_CASES - WORKSPACE_CASES['webui'])
        self.targets['webui'].update(WORKSPACE_CASES['webui'] | {RUNNING_TURN_TARGET})
        for category, cases in PREVIEW_CASES.items():
            self.targets[category].update(cases)
        self.targets['tui'].update({TUI_TARGET, AUTOMATION_TUI_TARGET, EXEC_TARGET, IMAGE_EVIDENCE_TARGET, PLUGIN_CLI_TARGET, GATEWAY_CLI_TARGET, CLI_MOCK_TARGET})
        self.targets['webui'].add(AUTOMATION_WEB_TARGET)
        self.installer = self.mcp = self.harness = self.is_full = True


def impact(paths: list[str], root: Path = ROOT) -> Impact:
    rust, frontend = rust_graph(root), frontend_graph(root)
    migrated = migrated_tasks(root)
    migrated_cases = {case for _, _, cases, _ in migrated for case in cases}
    result = Impact()
    direct_rust, direct_frontend = set(), set()

    def add_migrated(*, groups=None, categories=None, case=None) -> None:
        for category, targets in select_migrated(migrated, groups=groups, categories=categories, case=case).items():
            result.targets[category].update(targets)
    for path in paths:
        if is_document(path):
            continue
        if path.startswith(('talos-rs/', 'sdk/rust/')):
            owner = rust.owner(path)
            if owner:
                direct_rust.add(owner)
                if owner == 'talos-llm-provider':
                    result.targets['tui'].add(CLI_MOCK_TARGET)
                    result.targets['server'].add(SERVER_TARGETS['http-chat'])
                if owner == 'talos-llm-provider' or path.startswith((
                        'talos-rs/apps/tui/src/cli/', 'talos-rs/apps/cli/src/types.rs',
                        'talos-rs/crates/action/tools/src/tools/read',
                        'talos-rs/crates/action/tools/src/runtimes/fs_read')):
                    result.targets['tui'].add(IMAGE_EVIDENCE_TARGET)
                if owner == 'talos-cli' or path.startswith('talos-rs/apps/tui/src/cli/'):
                    result.targets['tui'].update({PLUGIN_CLI_TARGET, CLI_MOCK_TARGET})
                    add_migrated(groups={'06_tools'}, categories={'tui'})
                if owner == 'talos-cli' or path.startswith((
                        'talos-rs/apps/tui/src/main.rs',
                        'sdk/rust/src/connection',
                        'sdk/rust/src/app_server/request.rs',
                        'sdk/rust/src/app_server/product.rs',
                        'talos-rs/crates/gateway/http/src/server/app_request.rs',
                        'talos-rs/crates/gateway/http/src/server/auth.rs',
                        'talos-rs/crates/app/talos-base/src/local_gateway.rs',
                        'talos-rs/crates/app/talos-base/src/desktop_cloud.rs',
                        'talos-rs/crates/app/talos-base/src/server_routing.rs',
                        'talos-rs/crates/app/talos-base/src/server_runtime.rs',
                        'talos-rs/crates/app/talos-base/src/lib.rs')):
                    result.targets['tui'].add(GATEWAY_CLI_TARGET)
                if owner == 'talos-plugin':
                    result.targets['tui'].add(PLUGIN_CLI_TARGET)
                    result.targets['server'].add(PLUGIN_API_TARGET)
                if path in ('talos-rs/crates/gateway/app-server/src/application/dispatch.rs',
                            'talos-rs/apps/app-server-test-client/src/plugin_lifecycle.rs',
                            'talos-rs/apps/app-server-test-client/src/main.rs',
                            'talos-rs/apps/app-server-test-client/src/scenario.rs'):
                    result.targets['server'].add(PLUGIN_API_TARGET)
                if path in ('talos-rs/apps/tui/src/cli/mod.rs', 'talos-rs/apps/cli/src/types.rs',
                            'talos-rs/apps/cli/src/lib.rs', 'talos-rs/apps/cli/src/model.rs',
                            'talos-rs/apps/tui/src/cli/trajectory.rs', 'talos-rs/apps/tui/src/main.rs', 'talos-rs/apps/tui/src/model_selection.rs'):
                    result.targets['tui'].update({EXEC_TARGET, CLI_MOCK_TARGET})
                    add_migrated(groups={'06_tools'}, categories={'tui'})
                if path == 'talos-rs/apps/tui/src/input.rs':
                    result.targets['server'].update(SERVER_CONTAINER_CASES)
                if path.startswith('talos-rs/crates/action/tools/src/runtimes/bash/output_log'):
                    result.targets['server'].add(SERVER_TARGETS['computer-output-logs'])

            else:
                result.full(rust, frontend, frontend_checks=False)
        elif path.startswith(('talos-app/', 'sdk/typescript/')):
            owner = frontend.owner(path)
            if owner:
                direct_frontend.add(owner)
                if owner == 'talos-desktop':
                    result.targets['desktop'].update(NATIVE_BROWSER_CASES | WORKSPACE_CASES['desktop'])
                    if path.startswith('talos-app/desktop/scripts/'):
                        add_migrated(groups={'18_computer_workspace'}, categories={'webui'})
                    if not path.startswith(('talos-app/desktop/src/', 'talos-app/desktop/resources/')) or any(
                            path.startswith('talos-app/desktop/src/' + name) for name in MEDIA_OWNERS):
                        result.targets['desktop'].update(CONTAINER_CASES['desktop'])
                elif owner == 'talos-web':
                    result.targets['webui'].update({SERVER_TARGETS['registration']} | WORKSPACE_CASES['webui'])
                    # The shared renderer is shipped inside the native Desktop host.
                    result.targets['desktop'].update(WORKSPACE_CASES['desktop'])
                    if path.startswith('talos-app/web/src/features/computers/ComputerDesktop'):
                        result.targets['desktop'].update(CONTAINER_CASES['desktop'])
                else:
                    result.targets['webui'].update({SERVER_TARGETS['registration']} | WORKSPACE_CASES['webui'])
                    result.targets['desktop'].update(BROWSER_CASES - WORKSPACE_CASES['webui'])
            elif path.startswith('talos-app/shared/'):
                direct_frontend.update({'talos-web', 'talos-desktop'})
                result.targets['webui'].update(WORKSPACE_CASES['webui'])
                result.targets['desktop'].update(BROWSER_CASES - WORKSPACE_CASES['webui'])
                if path.startswith('talos-app/shared/app-icons/'):
                    result.targets['webui'].update(PREVIEW_CASES['webui'])
                    result.targets['desktop'].update(PREVIEW_CASES['desktop'])
                    result.targets['server'].update(SERVER_CONTAINER_CASES)
            else:
                # Frontend lockfiles, workspace config, generators and unknown inputs
                # expand within their ecosystem, never to unrelated Rust test suites.
                direct_frontend.update(frontend.roots)
                result.targets['webui'].update({SERVER_TARGETS['registration']} | WORKSPACE_CASES['webui'])
                result.targets['desktop'].update(BROWSER_CASES - WORKSPACE_CASES['webui'])
        elif path.startswith(('deploy/install/', '.github/workflows/release-install',
                              '.github/workflows/release-preflight')) or path == '.github/workflows/release.yml':
            result.installer = True
        elif path == 'build.sh' or path.startswith('build/scripts/'):
            result.full(rust, frontend)
        elif path.startswith('build/runtime/'):
            result.targets['desktop'].update(CONTAINER_CASES['desktop'])
            if path.startswith('build/runtime/browser/'):
                result.targets['server'].update(SERVER_CONTAINER_CASES)
        elif path.startswith(('build/server/', 'build/connections/')):
            result.targets['server'].update(SERVER_TARGETS.values())
            result.targets['server'].update(SERVER_CONTAINER_CASES)
            add_migrated(categories={'server'})
        elif path.startswith('build/container/'):
            result.targets['desktop'].update(CONTAINER_CASES['desktop'])
            result.targets['server'].update(SERVER_CONTAINER_CASES)
        elif path.startswith('build/'):
            result.full(rust, frontend)
        elif path.startswith('talos-e2e/'):
            result.harness = True
            rel_case = path.removeprefix('talos-e2e/scenarios/')
            if path.startswith('talos-e2e/scenarios/') and rel_case in migrated_cases:
                add_migrated(case=rel_case)
            elif path.startswith(('talos-e2e/scenarios/21_resource_preview/', 'talos-e2e/scripts/resource_preview/', 'talos-e2e/fixtures/resource-preview/')):
                for category, cases in client_group_targets('21_resource_preview', root).items():
                    result.targets[category].update(cases)
            elif path.startswith('talos-e2e/scenarios/22_workspace_resources/'):
                for category, cases in client_group_targets('22_workspace_resources', root).items():
                    result.targets[category].update(cases)
            elif path.startswith('talos-e2e/scripts/workspace_resources/'):
                if path == 'talos-e2e/scripts/workspace_resources/desktop_runtime.py':
                    result.targets['desktop'].add('case:20_browser_workspace/04_desktop_mcp')
                # The format-preview group reuses this Web/Desktop workspace harness.
                for group in ('22_workspace_resources', '21_resource_preview'):
                    for category, cases in client_group_targets(group, root).items():
                        result.targets[category].update(cases)
            elif path.startswith('talos-e2e/scenarios/20_browser_workspace/'):
                result.targets['desktop'].update(NATIVE_BROWSER_CASES)
            elif path.startswith('talos-e2e/scenarios/23_browser_container/'):
                for category, cases in CONTAINER_CASES.items():
                    result.targets[category].update(cases)
            elif path in ('talos-e2e/scripts/gateway_attachment.py',
                          'talos-e2e/scenarios/05_cli/gateway_attachment.sh'):
                result.targets['tui'].add(GATEWAY_CLI_TARGET)
            elif path == 'talos-e2e/scripts/cli_gateway.py':
                result.targets['tui'].update({GATEWAY_CLI_TARGET, EXEC_TARGET, PLUGIN_CLI_TARGET, CLI_MOCK_TARGET})
                result.targets['server'].add(AUTOMATION_TARGET)
                add_migrated(groups={'06_tools'}, categories={'tui'})
                result.installer = True
            elif path in ('talos-e2e/scripts/exec_image_evidence.py',
                          'talos-e2e/scenarios/05_cli/exec_image_evidence.sh'):
                result.targets['tui'].add(IMAGE_EVIDENCE_TARGET)
            elif path in ('talos-e2e/scripts/exec_unattended.py',
                          'talos-e2e/scenarios/05_cli/exec_unattended.sh'):
                result.targets['tui'].add(EXEC_TARGET)
            elif path in ('talos-e2e/scenarios/05_cli/full_flow.sh',
                          'talos-e2e/scenarios/06_tools/cli_bash.sh'):
                result.targets['tui'].add(CLI_MOCK_TARGET)
            elif path in ('talos-e2e/scenarios/02_session_lifecycle.sh',
                          'talos-e2e/scenarios/03_messages_http_sse.sh',
                          'talos-e2e/scenarios/requirements.json',
                          'talos-e2e/scenarios/05_cli/bilingual_chat.sh',
                          'talos-e2e/scenarios/06_tools/http_bash.sh'):
                result.targets['server'].add(SERVER_TARGETS['http-chat'])
            elif path in ('talos-e2e/scripts/gateway_contract.py',
                          'talos-e2e/scenarios/25_gateway_contracts/requirements.json'):
                result.targets['server'].add(SERVER_TARGETS['gateway-contracts'])
            elif rel_case.startswith('25_gateway_contracts/') and rel_case.endswith('.sh'):
                result.targets['server'].add('case:' + rel_case.removesuffix('.sh'))
            elif path.startswith('talos-e2e/scripts/mock') and path.endswith('.py'):
                result.targets['server'].add(SERVER_TARGETS['http-chat'])
                result.targets['tui'].add(CLI_MOCK_TARGET)
                add_migrated()
            elif path in ('talos-e2e/scripts/multi_computer/fixture.py',
                          'talos-e2e/scripts/computer_workspace/deletion_auth_fixture.py'):
                result.targets['server'].update({SERVER_TARGETS['multi-computer'], SERVER_TARGETS['registration']})
                add_migrated(groups={'17_multi_computer', '18_computer_workspace'})
                for group_cases in (PREVIEW_CASES, WORKSPACE_CASES):
                    for category, cases in group_cases.items():
                        result.targets[category].update(cases)
                result.targets['webui'].add(AUTOMATION_WEB_TARGET)
            elif path in ('talos-e2e/scenarios/07_memory/workspace_docs_api.sh',
                          'talos-e2e/scenarios/07_memory/requirements.json'):
                result.targets['server'].add(SERVER_TARGETS['memory'])
            elif path.startswith('talos-e2e/scripts/agent_team') or rel_case.startswith('26_agent_team/'):
                result.targets['server'].add(SERVER_TARGETS['agent-team'])
            elif path in ('talos-e2e/scripts/session_ownership.py', 'talos-e2e/scripts/app_server_client.py'):
                result.targets['server'].add(SERVER_TARGETS['app-server'])
            elif path in ('talos-e2e/scenarios/18_computer_workspace/12_output_logs.sh',
                          'talos-e2e/scripts/output_logs/docker_acceptance.py'):
                result.targets['server'].add(SERVER_TARGETS['computer-output-logs'])
            elif path == 'talos-e2e/scenarios/18_computer_workspace/requirements.json':
                result.targets['server'].add(SERVER_TARGETS['computer-output-logs'])
                add_migrated(groups={'18_computer_workspace'})
            elif path in ('talos-e2e/scenarios/17_multi_computer/01_registration.sh',
                          'talos-e2e/scenarios/17_multi_computer/07_lease_expiry.sh',
                          'talos-e2e/scenarios/17_multi_computer/08_rpc_boundaries.sh',
                          'talos-e2e/scenarios/17_multi_computer/requirements.json',
                          'talos-e2e/scripts/multi_computer/run.sh',
                          'talos-e2e/scripts/multi_computer/scenarios.py'):
                result.targets['server'].add(SERVER_TARGETS['multi-computer'])
                if path == 'talos-e2e/scripts/multi_computer/scenarios.py':
                    add_migrated(groups={'17_multi_computer', '18_computer_workspace'})
                elif path in ('talos-e2e/scenarios/17_multi_computer/requirements.json',
                              'talos-e2e/scripts/multi_computer/run.sh'):
                    add_migrated(groups={'17_multi_computer'})
            elif path in ('talos-e2e/scripts/plugin_cli.py',
                        'talos-e2e/scenarios/05_cli/plugin_lifecycle.sh',
                        'talos-e2e/scenarios/05_cli/requirements.json'):
                result.targets['tui'].add(PLUGIN_CLI_TARGET)
                if path == 'talos-e2e/scenarios/05_cli/requirements.json':
                    result.targets['tui'].update({EXEC_TARGET, IMAGE_EVIDENCE_TARGET, CLI_MOCK_TARGET, GATEWAY_CLI_TARGET})
                    result.targets['server'].add(SERVER_TARGETS['http-chat'])
                if path == 'talos-e2e/scripts/plugin_cli.py':
                    result.targets['desktop'].update(CONTAINER_CASES['desktop'])
            elif path in ('talos-e2e/scripts/plugin_fixture.py',
                          'talos-e2e/scenarios/09_app_server/plugin_api_lifecycle.sh'):
                result.targets['server'].add(PLUGIN_API_TARGET)
                if path == 'talos-e2e/scripts/plugin_fixture.py':
                    result.targets['tui'].add(PLUGIN_CLI_TARGET)
            elif path.startswith(('talos-e2e/scenarios/15_tui_install/', 'talos-e2e/scripts/tui_install.sh',
                                'talos-e2e/tests/tui_install_target_test.sh', 'talos-e2e/docker/tui-install-')):
                result.installer = True
            elif path.startswith(('talos-e2e/scenarios/08_tui/', 'talos-e2e/scripts/tui')):
                result.targets['tui'].add(TUI_TARGET)
                add_migrated(groups={'08_tui'})
            elif path in ('talos-e2e/scripts/running_turn.py', 'talos-e2e/scenarios/09_app_server/running_turn.sh'):
                result.targets['webui'].add(RUNNING_TURN_TARGET)
            elif path in ('talos-e2e/scripts/automation_model_fixture.py',
                          'talos-e2e/scenarios/24_automation/requirements.json'):
                result.targets['server'].add(AUTOMATION_TARGET)
                result.targets['webui'].add(AUTOMATION_WEB_TARGET)
                result.targets['tui'].add(AUTOMATION_TUI_TARGET)
            elif path in ('talos-e2e/scripts/automation_cli_acceptance.py',
                          'talos-e2e/scenarios/24_automation/01_session_automation.sh'):
                result.targets['server'].add(AUTOMATION_TARGET)
            elif path in ('talos-e2e/scripts/automation_web.py',
                          'talos-e2e/scripts/session_pinning.py',
                          'talos-e2e/scenarios/24_automation/02_web_entry.sh'):
                result.targets['webui'].add(AUTOMATION_WEB_TARGET)
            elif path in ('talos-e2e/scripts/automation_tui.py',
                          'talos-e2e/scenarios/24_automation/03_tui_entry.sh'):
                result.targets['tui'].add(AUTOMATION_TUI_TARGET)
            elif path == 'talos-e2e/scripts/computer_workspace/deletion.py':
                result.targets['webui'].add(SERVER_TARGETS['registration'])
            elif path.startswith('talos-e2e/scripts/computer_workspace/'):
                add_migrated(groups={'18_computer_workspace'})
                if path == 'talos-e2e/scripts/computer_workspace/registration.py':
                    result.targets['desktop'].update(WORKSPACE_CASES['desktop'] | PREVIEW_CASES['desktop'])
            elif path == 'talos-e2e/scenarios/13_interaction/requirements.json':
                add_migrated(groups={'13_interaction'})
            elif path.startswith('talos-e2e/scripts/browser-runtime/'):
                result.targets['desktop'].update(NATIVE_BROWSER_CASES | CONTAINER_CASES['desktop'])
                result.targets['server'].update(SERVER_CONTAINER_CASES)
                if path == 'talos-e2e/scripts/browser-runtime/fixture.py':
                    result.targets['server'].add(SERVER_TARGETS['computer-output-logs'])
            elif path.startswith('talos-e2e/scenarios/') and any(
                    path.startswith('talos-e2e/scenarios/' + prefix) for prefix in
                    ('01_models/', '09_app_server/', '12_files/', '14_sandbox/', '06_tools/')):
                group = path.split('/')[2]
                key = {'01_models': 'models', '09_app_server': 'app-server',
                       '12_files': 'files', '14_sandbox': 'sandbox', '06_tools': 'output-logs'}[group]
                result.targets['server'].add(SERVER_TARGETS[key])
                if path == 'talos-e2e/scenarios/06_tools/requirements.json':
                    result.targets['server'].add(SERVER_TARGETS['http-chat'])
                    result.targets['tui'].add(CLI_MOCK_TARGET)
                    add_migrated(groups={'06_tools'})
                if path == 'talos-e2e/scenarios/09_app_server/requirements.json':
                    result.targets['server'].add(PLUGIN_API_TARGET)
                    result.targets['webui'].update({RUNNING_TURN_TARGET, SERVER_TARGETS['registration']})
                    add_migrated(groups={'09_app_server'})
                if path.endswith('computer_deletion.sh'):
                    result.targets['webui'].add('case:09_app_server/computer_deletion')
            else:
                # Shared runner/fixtures and provider-backed scenario edits retain the
                # public representative suites instead of silently skipping behavior.
                result.full(rust, frontend, frontend_checks=False)
        elif path.startswith('talos-bench/runtime/'):
            result.harness = True
        elif path.startswith('talos-bench/'):
            # Full benchmark trials remain local acceptance.
            continue
        elif path.startswith(('conf/', 'talos-rs/.cargo/')) or path in ('justfile', '.github/release-toolchain.env', '.github/ci-toolchain.env', '.github/sandbox-base.env'):
            result.full(rust, frontend, frontend_checks=path == '.github/release-toolchain.env')
        elif path in ('.github/scripts/preview-office.lock',
                      '.github/scripts/preview-system-packages.txt', '.github/preview-apt-base.env'):
            for category, cases in client_group_targets('21_resource_preview', root).items():
                result.targets[category].update(cases)
        elif path.startswith(('.github/scripts/ci_', '.github/scripts/pr_change_scope',
                              '.github/actions/ci-', '.github/workflows/ci-',
                              '.github/workflows/talos-', '.github/workflows/pr-e2e')):
            result.full(rust, frontend)
        elif path.startswith('scripts/check_error_contract'):
            result.rust.update(rust.roots)
            result.frontend.update(frontend.roots)
        elif path.startswith(('docs/', 'spec/', '.github/', 'deploy/', '.githooks/')) or path in (
                'LICENSE', 'NOTICE', '.gitignore', '.gitattributes'):
            continue
        else:
            # Unclassified product/build inputs must never become an implicit skip.
            result.full(rust, frontend)
    if any(path.startswith(('talos-e2e/scripts/multi_computer/fixture.py',
                            'talos-e2e/scripts/computer_workspace/deletion_auth_fixture.py',
                            'talos-e2e/scripts/mock_common.py', 'talos-e2e/scripts/mock_config.py',
                            'talos-e2e/scripts/mock_tool_helpers.py', 'talos-rs/crates/common/llm/mock/'))
           for path in paths):
        result.targets['server'].add(SERVER_TARGETS['gateway-contracts'])
    if any(path in ('talos-e2e/scripts/app_server_client.py', 'talos-e2e/scripts/automation_model_fixture.py',
                    'talos-e2e/scripts/mock_common.py', 'talos-e2e/fixtures/file-attachment.png') for path in paths):
        result.targets['server'].add(SERVER_TARGETS['agent-team'])
    if any(path.startswith('talos-rs/crates/common/llm/mock/') for path in paths):
        result.targets['server'].add(SERVER_TARGETS['agent-team'])
        result.harness = True
        result.targets['tui'].update({EXEC_TARGET, IMAGE_EVIDENCE_TARGET, CLI_MOCK_TARGET})
        result.targets['server'].update({
            SERVER_TARGETS['http-chat'],
            SERVER_TARGETS['app-server'],
            SERVER_TARGETS['computer-output-logs'],
        })
        add_migrated()
        for category, cases in PREVIEW_CASES.items():
            result.targets[category].update(cases)
    if any(path.startswith(('talos-app/web/src/features/chat/',
                            'talos-app/web/src/pages/chat/useChatSessionAutoScroll',
                            'talos-app/web/src/widgets/message-list/',
                            'talos-rs/crates/orchestration/service/src/timeline/',
                            'talos-rs/crates/common/agent-api/src/event.rs')) for path in paths):
        result.targets['webui'].update({RUNNING_TURN_TARGET, AUTOMATION_WEB_TARGET})
    if any(path.startswith(('talos-app/web/src/features/automation/',
                            'talos-app/web/src/pages/automation/')) for path in paths):
        result.targets['webui'].add(AUTOMATION_WEB_TARGET)
    affected = rust.closure(direct_rust, reverse=True)
    result.rust.update(affected)
    if affected & {'talos-app-server-test-client', 'app-server'}:
        result.targets['server'].update({SERVER_TARGETS['gateway-contracts'], SERVER_TARGETS['agent-team']})
    if affected & {'talos-service', 'talos-tools', 'talos-skills', 'talos-sdk'}:
        result.targets['server'].add(AUTOMATION_TARGET)
        result.targets['webui'].add(AUTOMATION_WEB_TARGET)
        result.targets['tui'].add(AUTOMATION_TUI_TARGET)
    if direct_rust & {'talos-types', 'talos-app-protocol', 'agent-protocol'}:
        # Generated wire contracts have both Rust and TypeScript consumers.
        direct_frontend.update(frontend.roots)
    result.frontend.update(frontend.closure(direct_frontend, reverse=True))
    if '@talos/sdk-app-server' in result.frontend:
        add_migrated(case='09_app_server/sdk_stdio.sh')
    if 'talos-web' in result.frontend:
        result.targets['webui'].update(PREVIEW_CASES['webui'] | {AUTOMATION_WEB_TARGET})
        result.targets['desktop'].update(PREVIEW_CASES['desktop'])
        add_migrated(groups={'18_computer_workspace'}, categories={'webui'})
    elif 'talos-desktop' in result.frontend:
        result.targets['desktop'].update(PREVIEW_CASES['desktop'])
    if 'talos-desktop' in result.frontend:
        add_migrated(groups={'13_interaction', '18_computer_workspace'}, categories={'desktop'})
    if any(path.startswith(('talos-rs/crates/orchestration/service/src/file/',
                            'talos-rs/crates/orchestration/service/src/fs/preview',
                            'talos-rs/crates/orchestration/service/src/service/file_preview',
                            'talos-rs/crates/common/fs/src/rooted',
                            'talos-rs/crates/gateway/http/src/server/file_preview',
                            'talos-rs/crates/infra/config/src/domains/storage')) for path in paths):
        for category, cases in PREVIEW_CASES.items():
            result.targets[category].update(cases)
    if any(path.startswith(('talos-rs/apps/tui/src/automation',
                            'talos-rs/apps/cli/src/automation', 'talos-rs/apps/cli/src/types.rs',
                            'talos-rs/apps/cli/src/lib.rs')) for path in paths):
        result.targets['server'].add(AUTOMATION_TARGET)
    # Expand each owner's acceptance independently, then union the results. A
    # TUI+MCP edit must not accidentally take a broader route than those edits alone.
    for owner in direct_rust:
        consumers = rust.closure({owner}, reverse=True)
        if owner == 'talos-llm-provider':
            add_migrated(groups={'06_tools'})
        if 'talos-tui' in consumers:
            result.targets['tui'].update({TUI_TARGET, AUTOMATION_TUI_TARGET})
            add_migrated(groups={'08_tui'})
            add_migrated(groups={'13_interaction'}, categories={'tui'})
        focused = rust.roots[owner].startswith((
            'talos-rs/crates/action/', 'talos-rs/apps/sdk', 'sdk/rust'))
        if focused:
            result.targets['server'].update({SERVER_TARGETS['app-server'], AUTOMATION_TARGET})
            add_migrated(groups={'09_app_server'})
            if owner in {'talos-tools', 'talos-tools-policy', 'talos-tools-sandbox',
                         'talos-linux-sandbox', 'talos-macos-sandbox', 'talos-browser'}:
                result.targets['server'].update(SERVER_TARGETS[k] for k in ('models', 'http-chat', 'output-logs', 'sandbox', 'files'))
                add_migrated(groups={'06_tools'}, categories={'server'})
                if owner in {'talos-tools', 'talos-tools-policy'}:
                    add_migrated(groups={'13_interaction'}, categories={'server', 'tui'})
                if owner == 'talos-tools':
                    result.targets['tui'].add(CLI_MOCK_TARGET)
                    add_migrated(groups={'06_tools'}, categories={'tui'})
            if owner in {'talos-skills', 'talos-plugin'}:
                result.targets['server'].add(SERVER_TARGETS['models'])
            if owner in {'talos-plugin', 'talos-mcp', 'talos-browser'}:
                result.targets['server'].update(SERVER_CONTAINER_CASES)
            if owner == 'talos-mcp':
                result.targets['desktop'].update(NATIVE_BROWSER_CASES)
            if owner == 'talos-browser':
                result.targets['desktop'].update(BROWSER_CASES - WORKSPACE_CASES['webui'])
        elif consumers & {'talos-server', 'talos-connections-bin'}:
            result.targets['server'].update(SERVER_TARGETS.values())
            result.targets['server'].update(SERVER_CONTAINER_CASES)
            result.targets['webui'].update(WORKSPACE_CASES['webui'])
            result.targets['desktop'].update(BROWSER_CASES - WORKSPACE_CASES['webui'])
            add_migrated(categories={'server'})
            add_migrated(groups={'09_app_server'}, categories={'webui'})
            add_migrated(groups={'18_computer_workspace'}, categories={'webui', 'desktop'})
            add_migrated(groups={'13_interaction'}, categories={'desktop'})
            if 'talos-tui' in consumers:
                add_migrated(groups={'06_tools'}, categories={'tui'})
        elif consumers & {'app-server', 'talos-app-server-test-client'}:
            result.targets['server'].add(SERVER_TARGETS['app-server'])
            result.targets['desktop'].update(BROWSER_CASES - WORKSPACE_CASES['webui'])
            add_migrated(groups={'09_app_server', '18_computer_workspace'})
            add_migrated(groups={'13_interaction'}, categories={'desktop'})
    if result.is_full:
        add_migrated()
    if SERVER_TARGETS['gateway-contracts'] in result.targets['server']:
        result.targets['server'] = {target for target in result.targets['server']
                                    if not target.startswith('case:25_gateway_contracts/')}
    result.mcp |= 'talos-mcp' in affected
    return result
