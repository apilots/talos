"""Package ownership and additive hosted acceptance selection (no network/tools required)."""
from __future__ import annotations

from dataclasses import dataclass, field
import importlib.util
import json
from pathlib import Path
import tomllib

ROOT = Path(__file__).resolve().parents[2]
CATEGORIES = ('webui', 'desktop', 'tui', 'server')
AUTOMATION_TARGET = 'case:24_automation/01_session_automation'
AUTOMATION_WEB_TARGET = 'case:24_automation/02_web_entry'
AUTOMATION_TUI_TARGET = 'case:24_automation/03_tui_entry'
SERVER_TARGETS = {
    'models': 'group:01_models',
    'app-server': 'case:09_app_server/smoke_e2e\ncase:09_app_server/desktop_recovery',
    'automation': AUTOMATION_TARGET,
    'registration': 'case:09_app_server/computer_deletion',
    'files': 'group:12_files', 'sandbox': 'group:14_sandbox',
    'output-logs': 'case:06_tools/output_logs',
}


def scenario_runner(root: Path = ROOT):
    spec = importlib.util.spec_from_file_location('ci_runner', root / 'talos-e2e/scripts/runner.py')
    runner = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(runner)
    return runner


def client_group_targets(group: str, root: Path = ROOT) -> dict[str, set[str]]:
    """Use the existing catalog and prerequisites, not case names, for client groups."""
    runner = scenario_runner(root)
    scenario_root = root / 'talos-e2e/scenarios'
    targets = {category: set() for category in CATEGORIES}
    for case in runner.select(scenario_root, group=group):
        checks = set(runner.requirements(scenario_root, case).get('checks', []))
        category = ('server' if 'server_image' in checks else
                    'desktop' if checks & {'display', 'worker_image'} else 'webui')
        targets[category].add('case:' + case.removesuffix('.sh'))
    return targets


WORKSPACE_CASES = client_group_targets('22_workspace_resources')
PREVIEW_CASES = client_group_targets('21_resource_preview')
NATIVE_BROWSER_CASES = client_group_targets('20_browser_workspace')['desktop']
CONTAINER_CASES = client_group_targets('23_browser_container')
OWNER_CONTROLS_TARGET = 'case:23_browser_container/04_authenticated_worker_owner'
SERVER_CONTAINER_CASES = CONTAINER_CASES['server'] - {OWNER_CONTROLS_TARGET}
OWNER_CONTROLS_CASE = 'talos-e2e/scenarios/23_browser_container/04_authenticated_worker_owner.sh'
OWNER_CONTROLS_FIXTURE = 'talos-e2e/scripts/browser-worker/owner_controls'
OWNER_CONTROLS_INPUTS = (
    'talos-rs/bin/talos-server/', 'talos-rs/bin/app-server/',
    'talos-rs/crates/app/talos-base/src/application_',
    'talos-rs/crates/app/talos-base/src/desktop_', 'talos-rs/crates/app/talos-base/src/agent_',
    'talos-rs/crates/app/talos-base/src/lib.rs', 'talos-rs/crates/app/talos-base/Cargo.toml',
    'talos-rs/crates/app/talos-base/src/dream_memory_maintenance.rs',
    'talos-rs/crates/app/talos-worker/', 'talos-rs/crates/infra/auth/',
    'talos-rs/crates/infra/automation/', 'talos-rs/crates/infra/config/src/domains/cloud',
    'talos-rs/crates/infra/config/src/domains/managed_worker',
    'talos-rs/crates/gateway/core/', 'talos-rs/crates/gateway/http/',
    'talos-rs/crates/gateway/app-server/', 'talos-rs/crates/gateway/app-protocol/',
    'talos-rs/crates/common/types/src/builtin_job', 'talos-rs/crates/common/types/src/browser',
    'talos-rs/crates/common/types/src/node', 'talos-rs/crates/common/types/src/auth',
    'talos-rs/crates/orchestration/agent-client/', 'talos-rs/crates/orchestration/agent-protocol/',
    'talos-rs/crates/orchestration/agent-pb/', 'talos-rs/crates/orchestration/coordinator/',
    'talos-rs/crates/orchestration/service/src/agent_node/',
    'talos-rs/crates/orchestration/service/src/lib.rs',
    'talos-rs/crates/orchestration/service/src/access/', 'talos-rs/crates/orchestration/service/src/profile/',
    'talos-rs/crates/orchestration/service/src/service/desktop',
    'talos-rs/crates/orchestration/store/src/node/', 'talos-rs/crates/orchestration/store/src/profile/',
    'talos-rs/crates/orchestration/store/src/session/', 'talos-rs/crates/action/browser/',
    'talos-app/web/src/app/', 'talos-app/web/src/shared/api/',
    'talos-app/web/src/shared/i18n/automationResources', 'talos-app/web/src/shared/i18n/desktopResources',
    'talos-app/web/src/pages/automation/', 'talos-app/web/src/pages/auth/', 'talos-app/web/src/pages/computers/',
    'talos-app/web/src/features/automation/', 'talos-app/web/src/features/auth/',
    'talos-app/web/src/features/computers/', 'talos-app/ts-sdk/packages/',
    'talos-app/pnpm-lock.yaml',
    'talos-app/desktop/src/app-server-controller', 'talos-app/desktop/src/desktop-media',
    'talos-app/desktop/src/desktop-ipc', 'talos-app/desktop/src/desktop-server-requests',
    'talos-app/desktop/src/ipc-guard', 'talos-app/desktop/src/preload',
    'talos-e2e/scripts/browser-worker/fixture.py', 'talos-e2e/scripts/browser-worker/media.py',
    'talos-e2e/scripts/computer_workspace/desktop-host.ts',
    'talos-e2e/scripts/computer_workspace/vite.config.ts',
    'talos-e2e/scenarios/23_browser_container/requirements.json',
    'build/server/', 'build/container/', 'build/worker/browser/',
    'deploy/docker/talos-worker/chromium-seccomp.json',
)
BROWSER_CASES = (WORKSPACE_CASES['webui'] | WORKSPACE_CASES['desktop']
                 | NATIVE_BROWSER_CASES | CONTAINER_CASES['desktop'])
RUNNING_TURN_TARGET = 'case:09_app_server/running_turn'
TUI_TARGET = 'case:08_tui/controlled_chat'
EXEC_TARGET = 'case:05_cli/exec_unattended'
IMAGE_EVIDENCE_TARGET = 'case:05_cli/exec_image_evidence'
PLUGIN_CLI_TARGET = 'case:05_cli/plugin_lifecycle'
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
        roots[name] = f'talos-rs/{member}'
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
                 *sorted((root / 'talos-app/ts-sdk/packages').glob('*/package.json'))]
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
        self.targets['tui'].update({TUI_TARGET, AUTOMATION_TUI_TARGET, EXEC_TARGET, IMAGE_EVIDENCE_TARGET, PLUGIN_CLI_TARGET})
        self.targets['webui'].add(AUTOMATION_WEB_TARGET)
        self.installer = self.mcp = self.harness = True


def impact(paths: list[str], root: Path = ROOT) -> Impact:
    rust, frontend = rust_graph(root), frontend_graph(root)
    result = Impact()
    direct_rust, direct_frontend = set(), set()
    for path in paths:
        if is_document(path):
            continue
        if path == OWNER_CONTROLS_CASE or path.startswith(OWNER_CONTROLS_FIXTURE):
            result.targets['server'].add(OWNER_CONTROLS_TARGET)
            result.harness = True
            continue
        if path == 'talos-e2e/scripts/managed-talo/native_desktop.py':
            result.targets['server'].add('case:23_browser_container/03_managed_talo')
            result.harness = True
            continue
        if (any(path.startswith('talos-app/desktop/src/' + name) for name in (*MEDIA_OWNERS, 'main.ts', 'renderer-entry', 'control-plane.ts', 'file-preview-protocol.ts'))
                or path.startswith(('talos-app/web/src/shared/api/desktop-client', 'talos-app/web/src/shared/api/desktop-product-owner.ts',
                                    'talos-app/web/src/shared/api/computer-target.ts', 'talos-app/web/src/shared/api/product-queries.ts',
                                    'talos-app/web/src/shared/types/account.ts', 'talos-app/web/src/features/auth/hooks/useCanUseTalo.ts',
                                    'talos-app/ts-sdk/packages/core/src/app-server',
                                    'talos-app/web/src/features/computers/', 'talos-app/web/src/pages/home/TaloPage',
                                    'talos-app/ts-sdk/packages/app-server/', 'talos-rs/crates/app/talos-base/src/desktop_',
                                    'talos-rs/crates/gateway/http/src/server/desktop', 'talos-rs/crates/gateway/http/src/server/events',
                                    'talos-rs/crates/gateway/app-server/src/runtime/subscriptions', 'talos-rs/crates/gateway/app-server/src/application.rs',
                                    'talos-rs/crates/gateway/app-server/src/runtime.rs', 'talos-app/web/src/pages/chat/ChatSessionPage',
                                    'talos-app/web/src/features/chat/api.ts', 'talos-app/web/src/features/automation/useSessionAutomation.ts',
                                    'talos-app/web/src/features/chat/hooks/useChatSession', 'talos-app/web/src/features/chat/hooks/useSessionMessageQueue.ts',
                                    'talos-app/web/src/features/chat/hooks/useChatQueries.ts', 'talos-app/web/src/features/chat/components/useChatComposerAttachmentDraft.ts',
                                    'talos-app/web/src/features/chat/hooks/useSessionStreaming.ts',
                                    'talos-app/web/src/features/chat/components/useComposerAttachments.ts',
                                    'talos-app/web/src/shared/api/attachment-session.ts',
                                    'talos-app/web/src/features/files/api.ts', 'talos-app/web/src/shared/api/client.ts',
                                    'talos-app/web/src/features/files/hooks/useFilesPage.ts', 'talos-app/web/src/pages/files/FilesPage.tsx',
                                    'talos-app/web/src/app/layouts/AppLayout.tsx', 'talos-app/web/src/app/layouts/RightWorkspace.tsx',
                                    'talos-app/web/src/features/files/components/FilePreview.tsx',
                                    'talos-app/web/src/features/files/hooks/useFileMetadata.ts',
                                    'talos-app/web/src/features/files/hooks/useFilePreview.ts', 'talos-app/web/src/shared/lib/open-resource.ts',
                                    'talos-app/web/src/pages/chat/useChatSessionComposer.ts',
                                    'talos-app/web/src/pages/chat/ChatHomePage.tsx',
                                    'talos-app/web/src/features/automation/composer-entry.ts',
                                    'talos-app/web/src/features/chat/components/ChatComposer.tsx',
                                    'talos-app/ts-sdk/packages/browser/src/index.ts', 'talos-app/ts-sdk/packages/core/src/file-preview.ts',
                                    'talos-app/ts-sdk/packages/core/src/client.ts',
                                    'talos-app/web/src/widgets/message-list/FileImage.tsx',
                                    'talos-app/web/src/widgets/message-list/MessageAttachments.tsx'))):
            result.targets['server'].add('case:23_browser_container/03_managed_talo')
        if path.startswith(OWNER_CONTROLS_INPUTS):
            result.targets['server'].add(OWNER_CONTROLS_TARGET)
        if path.startswith('talos-rs/'):
            owner = rust.owner(path)
            if owner:
                direct_rust.add(owner)
                if owner == 'talos-llm-provider' or path.startswith((
                        'talos-rs/apps/tui/src/cli/',
                        'talos-rs/crates/action/tools/src/tools/read',
                        'talos-rs/crates/action/tools/src/runtimes/fs_read')):
                    result.targets['tui'].add(IMAGE_EVIDENCE_TARGET)
                if path.startswith('talos-rs/apps/tui/src/cli/'):
                    result.targets['tui'].add(PLUGIN_CLI_TARGET)
                if owner == 'talos-plugin':
                    result.targets['tui'].add(PLUGIN_CLI_TARGET)
                    result.targets['server'].add(PLUGIN_API_TARGET)
                if path in ('talos-rs/crates/gateway/app-server/src/application/dispatch.rs',
                            'talos-rs/apps/app-server-test-client/src/plugin_lifecycle.rs',
                            'talos-rs/apps/app-server-test-client/src/main.rs',
                            'talos-rs/apps/app-server-test-client/src/scenario.rs'):
                    result.targets['server'].add(PLUGIN_API_TARGET)
                if path in ('talos-rs/apps/tui/src/cli/mod.rs', 'talos-rs/apps/tui/src/cli/types.rs',
                            'talos-rs/apps/tui/src/cli/trajectory.rs', 'talos-rs/apps/tui/src/main.rs', 'talos-rs/apps/tui/src/model_selection.rs'):
                    result.targets['tui'].add(EXEC_TARGET)
                if path == 'talos-rs/apps/tui/src/input.rs':
                    result.targets['server'].update(SERVER_CONTAINER_CASES)

            else:
                result.full(rust, frontend, frontend_checks=False)
        elif path.startswith('talos-app/'):
            owner = frontend.owner(path)
            if owner:
                direct_frontend.add(owner)
                if owner == 'talos-desktop':
                    result.targets['desktop'].update(NATIVE_BROWSER_CASES | WORKSPACE_CASES['desktop'])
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
        elif path.startswith('build/worker/'):
            result.targets['desktop'].update(CONTAINER_CASES['desktop'])
            if path.startswith('build/worker/browser/'):
                result.targets['server'].update(SERVER_CONTAINER_CASES)
        elif path.startswith('build/server/'):
            result.targets['server'].update(SERVER_TARGETS.values())
            result.targets['server'].update(SERVER_CONTAINER_CASES)
        elif path.startswith('build/container/'):
            result.targets['desktop'].update(CONTAINER_CASES['desktop'])
            result.targets['server'].update(SERVER_CONTAINER_CASES)
        elif path.startswith('build/'):
            result.full(rust, frontend)
        elif path.startswith('talos-e2e/'):
            result.harness = True
            if path.startswith(('talos-e2e/scenarios/21_resource_preview/', 'talos-e2e/scripts/resource_preview/', 'talos-e2e/fixtures/resource-preview/')):
                for category, cases in client_group_targets('21_resource_preview', root).items():
                    result.targets[category].update(cases)
            elif path.startswith('talos-e2e/scenarios/22_workspace_resources/'):
                for category, cases in client_group_targets('22_workspace_resources', root).items():
                    result.targets[category].update(cases)
            elif path.startswith('talos-e2e/scripts/workspace_resources/'):
                # The format-preview group reuses this Web/Desktop workspace harness.
                for group in ('22_workspace_resources', '21_resource_preview'):
                    for category, cases in client_group_targets(group, root).items():
                        result.targets[category].update(cases)
            elif path.startswith('talos-e2e/scenarios/20_browser_workspace/'):
                result.targets['desktop'].update(NATIVE_BROWSER_CASES)
            elif path.startswith('talos-e2e/scenarios/23_browser_container/'):
                for category, cases in CONTAINER_CASES.items():
                    result.targets[category].update(cases - {OWNER_CONTROLS_TARGET})
            elif path in ('talos-e2e/scripts/exec_image_evidence.py',
                          'talos-e2e/scenarios/05_cli/exec_image_evidence.sh'):
                result.targets['tui'].add(IMAGE_EVIDENCE_TARGET)
            elif path in ('talos-e2e/scripts/exec_unattended.py',
                          'talos-e2e/scenarios/05_cli/exec_unattended.sh'):
                result.targets['tui'].add(EXEC_TARGET)
            elif path in ('talos-e2e/scripts/plugin_cli.py',
                        'talos-e2e/scenarios/05_cli/plugin_lifecycle.sh',
                        'talos-e2e/scenarios/05_cli/requirements.json'):
                result.targets['tui'].add(PLUGIN_CLI_TARGET)
                if path == 'talos-e2e/scenarios/05_cli/requirements.json':
                    result.targets['tui'].update({EXEC_TARGET, IMAGE_EVIDENCE_TARGET})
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
            elif path in ('talos-e2e/scripts/running_turn.py', 'talos-e2e/scenarios/09_app_server/running_turn.sh'):
                result.targets['webui'].add(RUNNING_TURN_TARGET)
            elif path in ('talos-e2e/scripts/automation_model_fixture.py',
                          'talos-e2e/scenarios/24_automation/requirements.json'):
                if path.endswith('automation_model_fixture.py'):
                    result.targets['server'].add('case:23_browser_container/03_managed_talo')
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
            elif path.startswith('talos-e2e/scripts/browser-worker/'):
                result.targets['desktop'].update(NATIVE_BROWSER_CASES | CONTAINER_CASES['desktop'])
                result.targets['server'].update(SERVER_CONTAINER_CASES)
            elif path.startswith('talos-e2e/scenarios/') and any(
                    path.startswith('talos-e2e/scenarios/' + prefix) for prefix in
                    ('01_models/', '09_app_server/', '12_files/', '14_sandbox/', '06_tools/')):
                group = path.split('/')[2]
                key = {'01_models': 'models', '09_app_server': 'app-server',
                       '12_files': 'files', '14_sandbox': 'sandbox', '06_tools': 'output-logs'}[group]
                result.targets['server'].add(SERVER_TARGETS[key])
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
        elif path == '.github/scripts/preview-office.lock':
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
    if any(path.startswith(('talos-app/web/src/features/chat/',
                            'talos-app/web/src/pages/chat/useChatSessionAutoScroll',
                            'talos-app/web/src/widgets/message-list/',
                            'talos-app/ts-sdk/packages/core/src/client.ts',
                            'talos-app/ts-sdk/packages/core/src/app-server.ts',
                            'talos-rs/crates/orchestration/service/src/timeline/',
                            'talos-rs/crates/orchestration/agent-provider-acp/',
                            'talos-rs/crates/orchestration/agent/src/session_activity.rs',
                            'talos-rs/crates/orchestration/store/src/execution/activity.rs',
                            'talos-rs/crates/orchestration/agent-api/src/session_activity.rs',
                            'talos-rs/crates/common/types/src/user_action.rs',
                            'talos-rs/crates/common/types/src/elicitation.rs',
                            'talos-rs/crates/common/types/src/talos.rs',
                            'talos-rs/crates/orchestration/agent-api/src/message.rs',
                            'talos-rs/crates/orchestration/agent-api/src/session_presentation.rs',
                            'talos-rs/crates/orchestration/agent-api/src/event.rs')) for path in paths):
        result.targets['webui'].update({RUNNING_TURN_TARGET, AUTOMATION_WEB_TARGET})
    if any(path.startswith(('talos-app/web/src/features/automation/',
                            'talos-app/web/src/pages/automation/')) for path in paths):
        result.targets['webui'].add(AUTOMATION_WEB_TARGET)
    affected = rust.closure(direct_rust, reverse=True)
    result.rust.update(affected)
    if affected & {'talos-service', 'talos-tools', 'talos-skills', 'talos-sdk'}:
        result.targets['server'].add(AUTOMATION_TARGET)
        result.targets['webui'].add(AUTOMATION_WEB_TARGET)
        result.targets['tui'].add(AUTOMATION_TUI_TARGET)
    if direct_rust & {'talos-types', 'talos-app-protocol', 'agent-protocol'}:
        # Generated wire contracts have both Rust and TypeScript consumers.
        direct_frontend.update(frontend.roots)
    result.frontend.update(frontend.closure(direct_frontend, reverse=True))
    if 'talos-web' in result.frontend:
        result.targets['webui'].update(PREVIEW_CASES['webui'] | {AUTOMATION_WEB_TARGET})
        result.targets['desktop'].update(PREVIEW_CASES['desktop'])
    elif 'talos-desktop' in result.frontend:
        result.targets['desktop'].update(PREVIEW_CASES['desktop'])
    if any(path.startswith(('talos-rs/crates/orchestration/service/src/file/',
                            'talos-rs/crates/orchestration/service/src/fs/preview',
                            'talos-rs/crates/orchestration/service/src/service/file_preview',
                            'talos-rs/crates/common/fs/src/rooted',
                            'talos-rs/crates/gateway/http/src/server/file_preview',
                            'talos-rs/crates/orchestration/agent-client/src/environment',
                            'talos-rs/crates/orchestration/agent-protocol/src/environment',
                            'talos-rs/crates/orchestration/agent-pb/proto/environment',
                            'talos-rs/crates/infra/config/src/domains/storage')) for path in paths):
        for category, cases in PREVIEW_CASES.items():
            result.targets[category].update(cases)
    if any(path.startswith(('talos-rs/apps/tui/src/automation',
                            'talos-rs/apps/tui/src/cli/automation')) for path in paths):
        result.targets['server'].add(AUTOMATION_TARGET)
    # Expand each owner's acceptance independently, then union the results. A
    # TUI+MCP edit must not accidentally take a broader route than those edits alone.
    for owner in direct_rust:
        consumers = rust.closure({owner}, reverse=True)
        if 'talos-tui' in consumers:
            result.targets['tui'].update({TUI_TARGET, AUTOMATION_TUI_TARGET})
        focused = rust.roots[owner].startswith((
            'talos-rs/crates/action/', 'talos-rs/apps/sdk',
            'talos-rs/crates/orchestration/agent-client'))
        if focused:
            result.targets['server'].update({SERVER_TARGETS['app-server'], AUTOMATION_TARGET})
            if owner in {'talos-tools', 'talos-tools-policy', 'talos-tools-sandbox',
                         'talos-linux-sandbox', 'talos-macos-sandbox', 'talos-browser'}:
                result.targets['server'].update(SERVER_TARGETS[k] for k in ('models', 'output-logs', 'sandbox', 'files'))
            if owner in {'talos-skills', 'talos-plugin'}:
                result.targets['server'].add(SERVER_TARGETS['models'])
            if owner in {'talos-plugin', 'talos-mcp', 'talos-browser'}:
                result.targets['server'].update(SERVER_CONTAINER_CASES)
            if owner == 'talos-mcp':
                result.targets['desktop'].update(NATIVE_BROWSER_CASES)
            if owner == 'talos-browser':
                result.targets['desktop'].update(BROWSER_CASES - WORKSPACE_CASES['webui'])
        elif consumers & {'talos-server', 'talos-worker-bin'}:
            result.targets['server'].update(SERVER_TARGETS.values())
            result.targets['server'].update(SERVER_CONTAINER_CASES)
            result.targets['webui'].update(WORKSPACE_CASES['webui'])
            result.targets['desktop'].update(BROWSER_CASES - WORKSPACE_CASES['webui'])
        elif consumers & {'app-server', 'talos-app-server-test-client'}:
            result.targets['server'].add(SERVER_TARGETS['app-server'])
            result.targets['desktop'].update(BROWSER_CASES - WORKSPACE_CASES['webui'])
    result.mcp |= 'talos-mcp' in affected
    return result
