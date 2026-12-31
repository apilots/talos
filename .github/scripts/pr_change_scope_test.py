import json
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib
import unittest
from unittest.mock import patch

from pr_change_scope import ROOT, SCOPES, VERSION_PATTERNS, is_document, should_run, version_change_only, version_files
from ci_impact import impact, rust_graph, frontend_graph, client_group_targets, migrated_tasks, select_migrated, scenario_runner, CI_PROVIDED_ENV, SERVER_TARGETS, CONTAINER_CASES, SERVER_CONTAINER_CASES, PREVIEW_CASES, WORKSPACE_CASES, EXEC_TARGET, IMAGE_EVIDENCE_TARGET, TUI_TARGET, AUTOMATION_TARGET, AUTOMATION_WEB_TARGET, AUTOMATION_TUI_TARGET, HTTP_CHAT_TARGET, CLI_MOCK_TARGET, MULTI_COMPUTER_TARGET, PLUGIN_API_TARGET, RUNNING_TURN_TARGET
from ci_plan import plan, scenario_task, task_roots


class ChangeScopeTests(unittest.TestCase):
    def test_sdk_scope_tracks_contracts_and_build_inputs(self):
        for path in ('sdk/contracts/behavior.json', 'sdk/swift/Package.swift', 'sdk/kotlin/build.gradle.kts',
                     'sdk/rust/src/lib.rs', 'sdk/typescript/packages/core/src/client.ts',
                     'talos-rs/crates/gateway/app-protocol/src/manifest.rs', 'talos-rs/crates/common/types/src/lib.rs',
                     'talos-app/pnpm-lock.yaml', '.github/workflows/sdk-parity.yml'):
            self.assertTrue(should_run('sdk', [path]), path)
        self.assertFalse(should_run('sdk', ['sdk/README.md', 'mobile/ios/View.swift', 'mobile/android/View.kt',
                                            'talos-app/web/src/App.tsx', 'talos-rs/apps/tui/src/main.rs']))

    def test_mockllm_helper_and_rust_changes_select_harness_and_consumers(self):
        for path in ('talos-rs/crates/common/llm/mock/python/mockllm.py',
                     'talos-rs/crates/common/llm/mock/src/lib.rs'):
            selected = impact([path])
            self.assertTrue(selected.harness, path)
            self.assertTrue({EXEC_TARGET, IMAGE_EVIDENCE_TARGET} <= selected.targets['tui'], path)
            for category, cases in PREVIEW_CASES.items():
                self.assertTrue(cases <= selected.targets[category], (path, category))

    def test_arena_runtime_selects_harness_and_candidate_product(self):
        for path in ('arena_agent.py', 'arena_smoke.py', 'test_arena_agent.py', 'fixture.py',
                     'payload.py', 'run_talos.py', 'atif.py', 'delegation_watch.py'):
            selected = plan(['talos-bench/runtime/' + path])
            self.assertTrue(selected['harness'], path)
            self.assertEqual(selected['build']['binaries'], ['cli', 'mockllm', 'sandbox'], path)
            self.assertEqual(selected['test_build']['tests'], {}, path)
        roots = task_roots({'kind': 'harness', 'rust': [], 'frontend': [], 'binaries': []})
        self.assertIn('talos-bench/runtime', roots)

    def test_gateway_contract_case_and_shared_owners(self):
        case = '25_gateway_contracts/03_embedded.sh'
        script = 'talos-e2e/scenarios/' + case
        isolated = plan([script])
        self.assertEqual(isolated['categories']['server']['scenarios']['include'][0]['cases'], [case])
        self.assertEqual(set(isolated['categories']['server']['scenarios']['include'][0]['binaries']), {'test_client', 'mockllm', 'sandbox'})
        for path in ('talos-e2e/scripts/gateway_contract.py',
                     'talos-rs/apps/app-server-test-client/src/gateway_contract.rs',
                     'sdk/rust/src/contract.rs'):
            tasks = plan([path, script])['categories']['server']['scenarios']['include']
            cases = [c for task in tasks for c in task['cases'] if c.startswith('25_gateway_contracts/')]
            self.assertEqual(len(cases), 4, path)
            self.assertEqual(len(set(cases)), 4, path)

    def test_automation_runtime_owners_select_hosted_business_acceptance(self):
        for path in [
            'talos-rs/crates/common/types/src/automation.rs',
            'talos-rs/crates/orchestration/service/src/automation/goal_loop.rs',
            'talos-rs/crates/action/tools/src/tools/automation.rs',
        ]:
            targets = impact([path]).targets['server']
            self.assertIn(AUTOMATION_TARGET, '\n'.join(targets).splitlines(), path)
            tasks = plan([path])['categories']['server']['scenarios']['include']
            self.assertEqual(sum(task['cases'].count('24_automation/01_session_automation.sh') for task in tasks), 1)

    def test_automation_case_and_model_fixture_select_only_their_acceptance(self):
        for path in [
            'talos-e2e/scripts/automation_cli_acceptance.py',
            'talos-e2e/scenarios/24_automation/01_session_automation.sh',
        ]:
            selected = impact([path])
            self.assertEqual(selected.targets['server'], {AUTOMATION_TARGET})
            self.assertFalse(selected.rust or selected.frontend or selected.installer)

    def test_automation_entries_and_shared_fixture_select_their_original_carriers(self):
        for path, category, target in [
            ('talos-e2e/scripts/automation_web.py', 'webui', AUTOMATION_WEB_TARGET),
            ('talos-e2e/scripts/session_pinning.py', 'webui', AUTOMATION_WEB_TARGET),
            ('talos-e2e/scenarios/24_automation/02_web_entry.sh', 'webui', AUTOMATION_WEB_TARGET),
            ('talos-e2e/scripts/automation_tui.py', 'tui', AUTOMATION_TUI_TARGET),
            ('talos-e2e/scenarios/24_automation/03_tui_entry.sh', 'tui', AUTOMATION_TUI_TARGET),
        ]:
            selected = impact([path])
            self.assertEqual(selected.targets[category], {target})
            self.assertEqual(sum(map(len, selected.targets.values())), 1)
        selected = plan(['talos-e2e/scripts/automation_model_fixture.py'])
        expected = {'server': {'24_automation/01_session_automation.sh',
                               *(f'26_agent_team/{p.name}' for p in
                                 (ROOT / 'talos-e2e/scenarios/26_agent_team').glob('*.sh'))},
                    'webui': {'24_automation/02_web_entry.sh'}, 'tui': {'24_automation/03_tui_entry.sh'}}
        for category, cases in expected.items():
            tasks = selected['categories'][category]['scenarios']['include']
            self.assertCountEqual([case for task in tasks for case in task['cases']], cases)
        self.assertTrue(selected['categories']['webui']['scenarios']['include'][0]['chrome'])
        session_task = next(task for task in selected['categories']['server']['scenarios']['include']
                            if '24_automation/01_session_automation.sh' in task['cases'])
        self.assertFalse(session_task['chrome'])
        self.assertIn(AUTOMATION_WEB_TARGET, impact(['sdk/typescript/packages/core/src/adapters.ts']).targets['webui'])

    def test_automation_cli_selects_real_process_acceptance_and_binaries(self):
        for path in ['talos-rs/apps/cli/src/automation.rs',
                     'talos-rs/apps/tui/src/automation_management.rs']:
            selected = plan([path])
            tasks = selected['categories']['server']['scenarios']['include']
            task = next(task for task in tasks if '24_automation/01_session_automation.sh' in task['cases'])
            self.assertTrue({'app_server', 'test_client', 'cli'} <= set(task['binaries']))

    def test_resource_preview_group_is_gated_for_shared_renderer_and_owning_scenarios(self):
        selected = plan(['talos-app/web/src/features/files/components/FilePreview.tsx'])
        for category, case in [('webui', '21_resource_preview/01_web_preview.sh'),
                               ('desktop', '21_resource_preview/02_desktop_preview.sh')]:
            cases = [item for task in selected['categories'][category]['scenarios']['include'] for item in task['cases']]
            self.assertIn(case, cases)
        for path in ['talos-e2e/scripts/resource_preview/preview_fixture.py',
                     'talos-e2e/fixtures/resource-preview/manifest.json']:
            selected = impact([path])
            self.assertIn('case:21_resource_preview/01_web_preview', selected.targets['webui'])
            self.assertIn('case:21_resource_preview/02_desktop_preview', selected.targets['desktop'])
            self.assertFalse(selected.rust or selected.installer)

    def test_file_admission_selects_real_web_and_desktop_preview_acceptance(self):
        for path in ['talos-rs/crates/orchestration/service/src/file/validation.rs',
                     'talos-rs/crates/infra/config/src/domains/storage.rs',
                     'talos-rs/crates/common/fs/src/rooted.rs',
                     'talos-rs/crates/orchestration/service/src/fs/preview.rs',
                     'talos-rs/crates/orchestration/service/src/service/file_preview.rs',
                     'talos-rs/crates/gateway/http/src/server/file_preview.rs']:
            selected = impact([path])
            self.assertIn('case:21_resource_preview/01_web_preview', selected.targets['webui'])
            self.assertIn('case:21_resource_preview/02_desktop_preview', selected.targets['desktop'])
    def test_server_container_case_selects_packaged_products_and_web_inputs(self):
        result = plan(['talos-e2e/scenarios/23_browser_container/02_docker_server.sh'])
        tasks = result['categories']['server']['scenarios']['include']
        self.assertEqual(len(tasks), 1)
        task = tasks[0]
        self.assertEqual(task['cases'], ['23_browser_container/02_docker_server.sh'])
        self.assertEqual(task['images'], ['server'])
        self.assertEqual(set(task['binaries']), {'server', 'cli', 'connections', 'sandbox', 'mockllm'})
        self.assertTrue(task['docker'] and task['node'])
        self.assertIn('talos-app/web', task_roots(task))
        self.assertEqual(result['categories']['desktop']['scenarios']['include'], [])
        helper = impact(['talos-e2e/scripts/browser-runtime/server.py'])
        self.assertEqual(helper.targets['server'], SERVER_CONTAINER_CASES)
        self.assertEqual(helper.targets['desktop'],
                         client_group_targets('20_browser_workspace')['desktop'] |
                         client_group_targets('23_browser_container')['desktop'])
        self.assertFalse(helper.rust or helper.frontend)

    def test_running_turn_snapshot_and_render_owners_select_the_json_browser_case(self):
        for path in ['talos-app/web/src/features/chat/hooks/useSessionTimelineEvents.ts',
                     'talos-app/web/src/pages/chat/useChatSessionAutoScroll.ts',
                     'talos-app/web/src/widgets/message-list/MessageTimelineBlock.tsx',
                     'talos-rs/crates/orchestration/service/src/timeline/active_turn_snapshot.rs',
                     'talos-rs/crates/common/agent-api/src/event.rs',
                     'talos-e2e/scripts/running_turn.py',
                     'talos-e2e/scenarios/09_app_server/running_turn.sh']:
            selected = impact([path])
            self.assertIn('case:09_app_server/running_turn', selected.targets['webui'], path)

    def test_workspace_helper_directory_and_frontend_changes_keep_their_consumers(self):
        paths = ['talos-app/web/src/features/web-preview/BrowserToolbar.tsx',
                 'talos-e2e/scripts/workspace_resources/new_helper.py']
        selected = plan(paths)
        cases = {case for category in selected['categories'].values()
                 for task in category['scenarios']['include'] for case in task['cases']}
        extra_web = {
            case for group, category, task_cases, _ in migrated_tasks(ROOT)
            if group == '18_computer_workspace' and category == 'webui'
            for case in task_cases
        }
        self.assertEqual(cases, {'22_workspace_resources/01_resource_tabs.sh',
                                '22_workspace_resources/02_desktop_resources.sh',
                                '21_resource_preview/01_web_preview.sh',
                                '21_resource_preview/02_desktop_preview.sh',
                                '09_app_server/computer_deletion.sh',
                                '24_automation/02_web_entry.sh'} | extra_web)
        self.assertEqual(selected['test_build']['tests'], {})
        self.assertFalse(selected['installer'] or selected['mcp'])

    def test_production_desktop_runtime_selects_browser_chat(self):
        selected = impact(['talos-e2e/scripts/workspace_resources/desktop_runtime.py'])
        self.assertIn('case:20_browser_workspace/04_desktop_mcp', selected.targets['desktop'])

    def test_workspace_case_directory_selects_only_its_group(self):
        selected = impact(['talos-e2e/scenarios/22_workspace_resources/new_case.sh'])
        self.assertEqual(selected.targets, client_group_targets('22_workspace_resources'))
        self.assertFalse(selected.rust or selected.frontend or selected.installer)

    def test_office_installation_follows_group_requirements(self):
        for group, expected in [('21_resource_preview', True), ('22_workspace_resources', False),
                                ('23_browser_container', False)]:
            selected = plan([f'talos-e2e/scenarios/{group}/requirements.json'])
            tasks = [task for category in selected['categories'].values()
                     for task in category['scenarios']['include']]
            self.assertTrue(tasks)
            self.assertEqual({task['office'] for task in tasks}, {expected})

    def test_client_group_discovers_new_cases_using_existing_requirements(self):
        import shutil
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            runner = root / 'talos-e2e/scripts/runner.py'
            runner.parent.mkdir(parents=True)
            shutil.copyfile(ROOT / 'talos-e2e/scripts/runner.py', runner)
            group = root / 'talos-e2e/scenarios/22_workspace_resources'
            shutil.copytree(ROOT / 'talos-e2e/scenarios/22_workspace_resources', group)
            (group / '07_new_workspace.sh').write_text('#!/bin/sh\n')
            selected = client_group_targets('22_workspace_resources', root)
            self.assertEqual(selected['webui'], {'case:22_workspace_resources/01_resource_tabs',
                                                'case:22_workspace_resources/07_new_workspace'})
            self.assertEqual(selected['desktop'], {'case:22_workspace_resources/02_desktop_resources'})

    def test_shared_container_inputs_select_only_both_packaged_consumers(self):
        for path in ['build/container/install-runtime.sh', 'build/container/prepare-browser.sh']:
            selected = impact([path])
            self.assertEqual(selected.targets['server'], CONTAINER_CASES['server'])
            self.assertEqual(selected.targets['desktop'], CONTAINER_CASES['desktop'])
            self.assertFalse(selected.rust or selected.frontend or selected.installer)
        for path in ['build/server/Dockerfile', 'build/runtime/browser/desktop/start.sh',
                     'talos-rs/crates/action/plugin/src/manager/mcp.rs',
                     'talos-rs/crates/orchestration/service/src/runtime/browser_host.rs',
                     'talos-rs/apps/tui/src/input.rs']:
            self.assertTrue(SERVER_CONTAINER_CASES <= impact([path]).targets['server'], path)

    def test_plugin_cli_selects_its_secretless_lifecycle_and_current_binaries(self):
        result = plan(['talos-rs/apps/cli/src/plugin.rs'])
        tasks = result['categories']['tui']['scenarios']['include']
        task = next(task for task in tasks if '05_cli/plugin_lifecycle.sh' in task['cases'])
        self.assertIn('cli', task['binaries'])
        self.assertNotIn('server', task['binaries'])

    def test_private_attachment_selects_the_real_hosts(self):
        for path in ('talos-rs/apps/cli/src/lib.rs',
                     'sdk/rust/src/connection.rs',
                     'talos-rs/crates/app/talos-base/src/local_gateway.rs',
                     'talos-rs/crates/app/talos-base/src/desktop_cloud.rs',
                     'talos-rs/crates/app/talos-base/src/server_routing.rs',
                     'talos-e2e/scripts/cli_gateway.py',
                     'talos-e2e/scenarios/05_cli/gateway_attachment.sh'):
            tasks = plan([path])['categories']['tui']['scenarios']['include']
            task = next(t for t in tasks if '05_cli/gateway_attachment.sh' in t['cases'])
            self.assertTrue({'cli', 'app_server', 'server'} <= set(task['binaries']), path)

    def test_plugin_backend_and_catalog_fixture_select_both_lifecycles(self):
        for path in ('talos-rs/crates/action/plugin/src/manager.rs',
                     'talos-e2e/scripts/plugin_fixture.py'):
            result = plan([path])
            cli = result['categories']['tui']['scenarios']['include']
            self.assertTrue(any('05_cli/plugin_lifecycle.sh' in task['cases'] for task in cli))
            api = result['categories']['server']['scenarios']['include']
            task = next(task for task in api if '09_app_server/plugin_api_lifecycle.sh' in task['cases'])
            self.assertTrue({'app_server', 'test_client'} <= set(task['binaries']))

    def test_exec_changes_select_the_secretless_cli_case(self):
        for path in ('talos-rs/apps/tui/src/cli/mod.rs',
                     'talos-rs/apps/tui/src/cli/trajectory.rs',
                     'talos-rs/apps/tui/src/main.rs',
                     'talos-rs/apps/tui/src/model_selection.rs',
                     'talos-e2e/scripts/exec_unattended.py',
                     'talos-e2e/scenarios/05_cli/requirements.json'):
            tasks = plan([path])['categories']['tui']['scenarios']['include']
            task = next(task for task in tasks if '05_cli/exec_unattended.sh' in task['cases'])
            self.assertIn('cli', task['binaries'])

    def test_image_evidence_changes_select_the_real_cli_journey(self):
        for path in ('talos-rs/crates/action/tools/src/tools/read.rs',
                     'talos-rs/crates/common/llm/provider/src/protocol_provider.rs',
                     'talos-rs/apps/tui/src/cli/trajectory.rs',
                     'talos-e2e/scripts/exec_image_evidence.py'):
            tasks = plan([path])['categories']['tui']['scenarios']['include']
            case = next(task for task in tasks if '05_cli/exec_image_evidence.sh' in task['cases'])
            self.assertIn('cli', case['binaries'])

    def test_shared_plugin_cli_fixture_selects_cli_consumer(self):
        result = plan(['talos-e2e/scripts/plugin_cli.py'])
        tasks = result['categories']['tui']['scenarios']['include']
        task = next(task for task in tasks if '05_cli/plugin_lifecycle.sh' in task['cases'])
        self.assertTrue({'cli'} <= set(task['binaries']))
        self.assertFalse(task['docker'])
        self.assertEqual(result['categories']['desktop']['scenarios']['include'], [])

    def test_tui_leaf_selects_only_tui(self):
        result = impact(['talos-rs/apps/tui/src/render/chat_lines.rs'])
        self.assertEqual(result.rust, {'talos-tui'})
        extra_tui = (select_migrated(migrated_tasks(ROOT), groups={'08_tui'})['tui']
                     | select_migrated(migrated_tasks(ROOT), groups={'13_interaction'}, categories={'tui'})['tui'])
        self.assertEqual(result.targets['tui'], {TUI_TARGET, AUTOMATION_TUI_TARGET} | extra_tui)
        self.assertFalse(result.installer or result.mcp or result.frontend)
        self.assertFalse(result.targets['desktop'] or result.targets['server'] or result.targets['webui'])

    def test_web_config_helper_and_desktop_union_stay_bounded(self):
        paths = ['talos-app/web/tailwind.config.ts', 'talos-e2e/scripts/workspace_resources/resources.py',
                 'talos-app/desktop/src/browser-host.ts']
        selected = impact(paths)
        self.assertFalse(selected.rust or selected.installer or selected.targets['server'])
        self.assertEqual(selected.frontend, {'talos-web', 'talos-desktop'})
        extra_desktop = select_migrated(
            migrated_tasks(ROOT), groups={'13_interaction', '18_computer_workspace'}, categories={'desktop'}
        )['desktop']
        self.assertEqual(selected.targets['desktop'], {
            'case:20_browser_workspace/03_desktop_browser',
            'case:20_browser_workspace/04_desktop_mcp',
            'case:21_resource_preview/02_desktop_preview',
            'case:22_workspace_resources/02_desktop_resources'} | extra_desktop)

    def test_mixed_inputs_equal_individual_unions(self):
        paths = ['talos-rs/apps/tui/src/render/chat_lines.rs',
                 'talos-rs/crates/action/skills/src/lib.rs',
                 'talos-app/web/tailwind.config.ts', 'talos-app/desktop/src/preload.ts',
                 'talos-e2e/scripts/workspace_resources/resources.py']
        combined = impact(paths)
        separate = [impact([p]) for p in paths]
        for field in ('rust', 'frontend'):
            self.assertEqual(getattr(combined, field), set().union(*(getattr(r, field) for r in separate)))
        for category in combined.targets:
            self.assertEqual(combined.targets[category], set().union(*(r.targets[category] for r in separate)))
        self.assertEqual(combined.installer, any(r.installer for r in separate))

    def test_service_and_shared_type_changes_expand_consumers(self):
        graph = rust_graph()
        self.assertIn('talos-server', graph.closure({'talos-service'}, reverse=True))
        self.assertIn('talos-tui', graph.closure({'talos-types'}, reverse=True))
        result = impact(['talos-rs/crates/orchestration/service/src/lib.rs'])
        extra_server = select_migrated(migrated_tasks(ROOT), categories={'server'})['server']
        self.assertEqual(result.targets['server'], set(SERVER_TARGETS.values()) | CONTAINER_CASES['server'] | extra_server)
        self.assertIn(TUI_TARGET, result.targets['tui'])

    def test_server_submodules_have_focused_scenarios(self):
        for owner in ['skills', 'mcp', 'tools']:
            result = impact([f'talos-rs/crates/action/{owner}/src/lib.rs'])
            self.assertIn(f'talos-{owner}', result.rust)
            self.assertTrue(result.targets['server'])
            self.assertNotEqual(result.targets['server'], set(SERVER_TARGETS.values()))
        mcp = impact(['talos-rs/crates/action/mcp/src/lib.rs'])
        self.assertTrue(mcp.mcp)
        self.assertIn('case:20_browser_workspace/04_desktop_mcp', mcp.targets['desktop'])

    def test_platform_inputs_and_installation_are_explicit(self):
        for path in ['deploy/install/install.sh', 'talos-rs/Cargo.lock',
                     '.github/release-toolchain.env', '.github/workflows/release-install.yml']:
            self.assertTrue(impact([path]).installer, path)
        for path in ['talos-rs/apps/tui/src/render/chat_lines.rs', 'talos-rs/apps/tui/Cargo.toml',
                     'talos-rs/crates/action/mcp/src/lib.rs', 'talos-app/web/tailwind.config.ts']:
            self.assertFalse(impact([path]).installer, path)

    def test_frontend_dependencies_expand_consumers_without_rust_tests(self):
        graph = frontend_graph()
        self.assertIn('talos-web', graph.closure({'@talos/sdk-core'}, reverse=True))
        result = impact(['sdk/typescript/packages/core/src/client.ts'])
        self.assertIn('talos-desktop', result.frontend)
        self.assertFalse(result.rust or result.installer)
        self.assertIn('case:20_browser_workspace/03_desktop_browser', result.targets['desktop'])

        for path in ('sdk/typescript/packages/core/src/client.ts',
                     'sdk/typescript/packages/app-server/src/stdio.ts',
                     'talos-rs/crates/gateway/app-server/src/lib.rs'):
            tasks = plan([path])['categories']['server']['scenarios']['include']
            [task] = [task for task in tasks if '09_app_server/sdk_stdio.sh' in task['cases']]
            self.assertEqual(task['cases'], ['09_app_server/sdk_stdio.sh'], path)
            self.assertTrue(task['node'], path)
            self.assertTrue({'app_server', 'mockllm'} <= set(task['binaries']), path)

    def test_docs_templates_skip_heavy_but_unknown_product_does_not(self):
        for path in ['docs/guide.md', 'talos-rs/README.md', '.github/ISSUE_TEMPLATE/agent-task.yml']:
            self.assertFalse(should_run('ci', [path]), path)
        for path in ['talos-rs/new-build-input', 'new-runtime.py']:
            self.assertTrue(should_run('ci', [path]), path)

    def test_mixed_server_web_acceptance_executes_each_case_once(self):
        selected = plan(['talos-rs/crates/orchestration/service/src/lib.rs',
                         'talos-app/web/tailwind.config.ts'])
        cases = [case for category in selected['categories'].values()
                 for task in category['scenarios']['include'] for case in task['cases']]
        self.assertEqual(len(cases), len(set(cases)))
        self.assertIn('09_app_server/computer_deletion.sh', cases)

    def test_runtime_markdown_and_wire_contracts_are_product_inputs(self):
        result = impact(['talos-rs/crates/common/prompt/templates/system.md'])
        self.assertTrue(result.rust and result.targets['server'])
        self.assertFalse(is_document('talos-rs/crates/common/prompt/templates/system.md'))
        result = impact(['talos-rs/crates/gateway/app-protocol/src/lib.rs'])
        self.assertIn('talos-web', result.frontend)
        self.assertIn('talos-desktop', result.frontend)

    def test_full_plan_preserves_public_suites_and_declared_binaries(self):
        selected = plan(['.github/release-toolchain.env'])
        all_tasks = [t for c in selected['categories'].values() for t in c['scenarios']['include']]
        targets = {t['targets'] for t in all_tasks}
        all_cases = [case for t in all_tasks for case in t['cases']]
        self.assertEqual(len(all_cases), len(set(all_cases)))
        self.assertTrue(set(SERVER_TARGETS.values()) <= targets)
        self.assertTrue({TUI_TARGET, CLI_MOCK_TARGET} <= targets)
        expected_cases = {
            '02_session_lifecycle.sh', '03_messages_http_sse.sh',
            '05_cli/bilingual_chat.sh', '05_cli/full_flow.sh',
            '06_tools/cli_bash.sh', '06_tools/http_bash.sh',
            '07_memory/workspace_docs_api.sh', '09_app_server/session_ownership.sh',
            '17_multi_computer/01_registration.sh', '17_multi_computer/07_lease_expiry.sh',
            '17_multi_computer/08_rpc_boundaries.sh',
            '18_computer_workspace/12_output_logs.sh',
        }
        self.assertTrue(expected_cases <= set(all_cases))
        runner = scenario_runner(ROOT)
        scenario_root = ROOT / 'talos-e2e/scenarios'
        private_or_release = {
            '11_auth/cloud_gateway.sh', '18_computer_workspace/01_registration.sh',
            '15_tui_install/01_native_install.sh', '15_tui_install/02_linux_docker.sh',
        }
        eligible_cases = {
            case for case in runner.discover(scenario_root)
            if case not in private_or_release
            and runner.case_model_classification(runner.requirements(scenario_root, case, model_mode='mock')) in ('free', 'mock')
            and 'cloud' not in runner.requirements(scenario_root, case, model_mode='mock').get('checks', [])
            and not (set(runner.requirements(scenario_root, case, model_mode='mock').get('env', [])) - CI_PROVIDED_ENV)
        }
        excluded_cases = set(runner.discover(scenario_root)) - eligible_cases
        self.assertEqual(set(all_cases), eligible_cases)
        self.assertTrue(excluded_cases.isdisjoint(all_cases))
        self.assertEqual(set(selected['build']['binaries']), {'server','cli','app_server','test_client','connections','mockllm','sandbox'})
        self.assertTrue(selected['installer'] and selected['mcp'])

    def test_public_ci_guards_and_binary_staging(self):
        for forbidden in (
            'case:11_auth/cloud_gateway',
            'case:18_computer_workspace/01_registration',
        ):
            with self.subTest(forbidden=forbidden):
                with self.assertRaises(ValueError):
                    scenario_task('server', forbidden)

        import shutil
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'talos-e2e/scripts').mkdir(parents=True)
            shutil.copyfile(ROOT / 'talos-e2e/scripts/runner.py', root / 'talos-e2e/scripts/runner.py')
            group = root / 'talos-e2e/scenarios/06_tools'
            group.mkdir(parents=True)
            for name in ('live_only.sh', 'incomplete.sh', 'secret_env.sh'):
                (group / name).write_text('#!/bin/sh\n')
            (group / 'requirements.json').write_text(json.dumps({
                'default': {'checks': ['model'], 'binaries': ['server']},
                'cases': {
                    'live_only.sh': {'model_mode': 'live_only'},
                    'secret_env.sh': {'model_mode': 'mock', 'env': ['TALOS_WEB_SEARCH_TAVILY_API_KEY']},
                },
            }))
            for forbidden in ('case:06_tools/live_only', 'case:06_tools/incomplete', 'case:06_tools/secret_env'):
                with self.subTest(synthetic_forbidden=forbidden):
                    with self.assertRaises(ValueError):
                        scenario_task('server', forbidden, root)

        with patch.dict(os.environ, {'TALOS_E2E_MODEL_MODE': 'live'}):
            cli_task = scenario_task('tui', CLI_MOCK_TARGET)
            http_task = scenario_task('server', HTTP_CHAT_TARGET)
            mc_task = scenario_task('server', MULTI_COMPUTER_TARGET)
        self.assertEqual(set(cli_task['binaries']), {'cli', 'app_server', 'mockllm', 'sandbox'})
        self.assertEqual(set(http_task['binaries']), {'server', 'mockllm', 'sandbox'})
        self.assertEqual(set(mc_task['binaries']), {'server', 'connections', 'sandbox'})
        self.assertTrue(mc_task['contract_auth'])
        self.assertFalse(cli_task['contract_auth'])
        self.assertFalse(http_task['contract_auth'])

    def test_public_ci_direct_scenario_and_helper_impacts(self):
        for path in ('talos-e2e/scenarios/07_memory/workspace_docs_api.sh',
                     'talos-e2e/scenarios/07_memory/requirements.json'):
            mem_tasks = plan([path])['categories']['server']['scenarios']['include']
            self.assertEqual([t['cases'] for t in mem_tasks], [['07_memory/workspace_docs_api.sh']])
            self.assertEqual(set(mem_tasks[0]['binaries']), {'server', 'sandbox'})
        self.assertNotEqual(impact(['talos-e2e/scenarios/07_memory/future_case.sh']).targets['server'],
                            {SERVER_TARGETS['memory']})

        for path in ('talos-e2e/scenarios/18_computer_workspace/12_output_logs.sh',
                     'talos-e2e/scripts/output_logs/docker_acceptance.py'):
            logs_tasks = plan([path])['categories']['server']['scenarios']['include']
            self.assertEqual([t['cases'] for t in logs_tasks], [['18_computer_workspace/12_output_logs.sh']])
            self.assertTrue(logs_tasks[0]['docker'] and logs_tasks[0]['node'])
            self.assertEqual(logs_tasks[0]['images'], ['server'])
            self.assertEqual(set(logs_tasks[0]['binaries']), {'server', 'cli', 'connections', 'mockllm', 'sandbox'})

        for path in ('talos-rs/crates/action/tools/src/runtimes/bash/output_log.rs',
                     'talos-rs/crates/action/tools/src/runtimes/bash/output_log/mod.rs',
                     'talos-e2e/scripts/browser-runtime/fixture.py'):
            selected = impact([path])
            self.assertIn(SERVER_TARGETS['computer-output-logs'], selected.targets['server'], path)
        fixture_impact = impact(['talos-e2e/scripts/browser-runtime/fixture.py'])
        self.assertTrue(SERVER_CONTAINER_CASES <= fixture_impact.targets['server'])
        self.assertTrue(CONTAINER_CASES['desktop'] <= fixture_impact.targets['desktop'])
        self.assertNotIn(
            SERVER_TARGETS['computer-output-logs'],
            impact(['talos-rs/crates/action/tools/src/tools/bash.rs']).targets['server'],
        )

        team = plan(['talos-e2e/scripts/agent_team.py'])
        [task] = team['categories']['server']['scenarios']['include']
        self.assertIn('26_agent_team/02_collaboration.sh', task['cases'])
        self.assertIn(SERVER_TARGETS['agent-team'],
                      impact(['talos-rs/crates/orchestration/agents/src/lib.rs']).targets['server'])

        ownership = plan(['talos-e2e/scripts/session_ownership.py'])
        ownership_tasks = ownership['categories']['server']['scenarios']['include']
        self.assertEqual(len(ownership_tasks), 1)
        self.assertIn('09_app_server/session_ownership.sh', ownership_tasks[0]['cases'])
        self.assertFalse(ownership['categories']['tui']['scenarios']['include'])

        for path in ('talos-e2e/scenarios/17_multi_computer/01_registration.sh',
                     'talos-e2e/scenarios/17_multi_computer/07_lease_expiry.sh',
                     'talos-e2e/scenarios/17_multi_computer/08_rpc_boundaries.sh',
                     'talos-e2e/scenarios/17_multi_computer/requirements.json',
                     'talos-e2e/scripts/multi_computer/run.sh',
                     'talos-e2e/scripts/multi_computer/scenarios.py'):
            mc_tasks = plan([path])['categories']['server']['scenarios']['include']
            free_task = next(t for t in mc_tasks if '17_multi_computer/01_registration.sh' in t['cases'])
            self.assertEqual(free_task['cases'], [
                '17_multi_computer/01_registration.sh',
                '17_multi_computer/07_lease_expiry.sh',
                '17_multi_computer/08_rpc_boundaries.sh',
            ])
            self.assertTrue(free_task['contract_auth'])

        migrated_all = select_migrated(migrated_tasks(ROOT))
        for helper_path in ('talos-e2e/scripts/mock_handlers.py',
                            'talos-e2e/scripts/mock_common.py',
                            'talos-e2e/scripts/mock_config.py',
                            'talos-e2e/scripts/mock_functional.py',
                            'talos-e2e/scripts/mock_computers.py'):
            handlers = impact([helper_path])
            self.assertFalse(handlers.rust or handlers.frontend, helper_path)
            expected = {HTTP_CHAT_TARGET} | migrated_all['server']
            if Path(helper_path).name in ('mock_config.py', 'mock_common.py', 'mock_tool_helpers.py'):
                expected.add(SERVER_TARGETS['gateway-contracts'])
            if Path(helper_path).name == 'mock_common.py':
                expected.add(SERVER_TARGETS['agent-team'])
            self.assertEqual(handlers.targets['server'], expected, helper_path)
            self.assertEqual(handlers.targets['tui'], {CLI_MOCK_TARGET} | migrated_all['tui'], helper_path)
            self.assertEqual(handlers.targets['webui'], migrated_all['webui'], helper_path)
            self.assertEqual(handlers.targets['desktop'], migrated_all['desktop'], helper_path)

        app_server_decl = impact(['talos-e2e/scenarios/09_app_server/requirements.json'])
        self.assertFalse(app_server_decl.rust or app_server_decl.frontend)
        self.assertTrue({SERVER_TARGETS['app-server'], PLUGIN_API_TARGET} <= app_server_decl.targets['server'])
        self.assertTrue({RUNNING_TURN_TARGET, SERVER_TARGETS['registration']} <= app_server_decl.targets['webui'])

        for req_path in ('talos-e2e/scenarios/13_interaction/requirements.json',
                         'talos-e2e/scenarios/18_computer_workspace/requirements.json'):
            decl_impact = impact([req_path])
            self.assertFalse(decl_impact.rust or decl_impact.frontend or decl_impact.is_full, req_path)

        for path in ('talos-rs/crates/common/llm/provider/src/protocol_provider.rs',
                     'talos-rs/crates/action/tools/src/tools/bash.rs'):
            selected = impact([path])
            self.assertIn(CLI_MOCK_TARGET, selected.targets['tui'], path)
            self.assertIn(HTTP_CHAT_TARGET, selected.targets['server'], path)

    def test_incremental_mock_migrations_are_discovered_and_isolated_cleanly(self):
        import shutil
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            shutil.copytree(ROOT / 'talos-e2e/scenarios', root / 'talos-e2e/scenarios')
            (root / 'talos-e2e/scripts').mkdir(parents=True)
            shutil.copyfile(ROOT / 'talos-e2e/scripts/runner.py', root / 'talos-e2e/scripts/runner.py')
            for name in ('talos-rs', 'talos-app', 'sdk'):
                (root / name).symlink_to(ROOT / name)
            for decl in root.glob('talos-e2e/scenarios/*/requirements.json'):
                group = decl.parent.name[:2]
                if group not in ('06', '08', '09', '13', '17', '18'):
                    continue
                cfg = json.loads(decl.read_text())
                for case in decl.parent.glob('*.sh'):
                    row = cfg.setdefault('cases', {}).setdefault(case.name, {})
                    merged = {**cfg.get('default', {}), **row}
                    if 'model' not in merged.get('checks', []):
                        continue
                    row['model_mode'] = 'mock'
                    row['checks'] = ['multi_computer_auth' if c == 'cloud' else c for c in merged['checks']]
                    if 'env' in row:
                        row['live_env'] = row.pop('env')
                    if group == '13' and 'desktop' in case.name:
                        row['binaries'] = ['app_server']
                    if group == '09' and case.name == 'mcp_e2e.sh' and 'chrome' not in row['checks']:
                        row['checks'].append('chrome')
                decl.write_text(json.dumps(cfg))

            full = plan(['justfile'], root=root)
            all_tasks = [t for c in full['categories'].values() for t in c['scenarios']['include']]
            all_cases = [case for t in all_tasks for case in t['cases']]
            self.assertEqual(len(all_cases), len(set(all_cases)))
            self.assertNotIn('11_auth/cloud_gateway.sh', all_cases)
            self.assertNotIn('18_computer_workspace/01_registration.sh', all_cases)
            self.assertIn('06_tools/public_deepseek_recovery.sh', all_cases)
            self.assertIn('06_tools/web_search.sh', all_cases)
            self.assertIn('13_interaction/user_action_desktop.sh', all_cases)
            self.assertIn('17_multi_computer/02_routing.sh', all_cases)
            self.assertIn('18_computer_workspace/10_oauth.sh', all_cases)
            self.assertIn('18_computer_workspace/11_product_ui.sh', all_cases)
            self.assertIn('18_computer_workspace/13_local_without_cloud.sh', all_cases)

            oauth_task = next(t for t in all_tasks if '18_computer_workspace/10_oauth.sh' in t['cases'])
            ui_task = next(t for t in all_tasks if '18_computer_workspace/11_product_ui.sh' in t['cases'])
            local_task = next(t for t in all_tasks if '18_computer_workspace/13_local_without_cloud.sh' in t['cases'])
            self.assertEqual(oauth_task['category'], 'server')
            self.assertTrue(oauth_task['caddy'] and oauth_task['contract_auth'] and not oauth_task['chrome'])
            self.assertEqual(ui_task['category'], 'webui')
            self.assertTrue(ui_task['chrome'] and ui_task['caddy'] and ui_task['contract_auth'])
            self.assertFalse(local_task['contract_auth'])
            self.assertNotEqual(oauth_task['cases'], ui_task['cases'])

            mc_scenarios = plan(['talos-e2e/scripts/multi_computer/scenarios.py'], root=root)
            mc_cases = {c for cat in mc_scenarios['categories'].values() for t in cat['scenarios']['include'] for c in t['cases']}
            self.assertTrue({'17_multi_computer/02_routing.sh', '18_computer_workspace/02_routing.sh'} <= mc_cases)
            self.assertFalse(mc_scenarios['categories']['server']['quality'])

            mock_helper = plan(['talos-e2e/scripts/mock_functional.py'], root=root)
            self.assertFalse(mock_helper['categories']['server']['quality'])
            self.assertFalse(mock_helper['categories']['tui']['quality'])

            auth_fixture = plan(['talos-e2e/scripts/multi_computer/fixture.py'], root=root)
            self.assertFalse(auth_fixture['categories']['server']['quality'])
            auth_cases = {c for cat in auth_fixture['categories'].values() for t in cat['scenarios']['include'] for c in t['cases']}
            self.assertTrue({'17_multi_computer/02_routing.sh', '18_computer_workspace/02_routing.sh', '09_app_server/computer_deletion.sh'} <= auth_cases)

            reg = impact(['talos-e2e/scripts/computer_workspace/registration.py'], root=root)
            self.assertTrue((WORKSPACE_CASES['desktop'] | PREVIEW_CASES['desktop']) <= reg.targets['desktop'])

            cli_entry = plan(['talos-rs/apps/tui/src/cli/mod.rs'], root=root)
            cli_cases = {c for t in cli_entry['categories']['tui']['scenarios']['include'] for c in t['cases']}
            self.assertIn('06_tools/cli_memory_search.sh', cli_cases)
            tui_render = plan(['talos-rs/apps/tui/src/render/chat_lines.rs'], root=root)
            tui_render_cases = {c for t in tui_render['categories']['tui']['scenarios']['include'] for c in t['cases']}
            self.assertNotIn('06_tools/cli_memory_search.sh', tui_render_cases)

            service = plan(['talos-rs/crates/orchestration/service/src/lib.rs'], root=root)
            service_tui = {c for t in service['categories']['tui']['scenarios']['include'] for c in t['cases']}
            service_web = {c for t in service['categories']['webui']['scenarios']['include'] for c in t['cases']}
            self.assertIn('06_tools/cli_memory_search.sh', service_tui)
            self.assertIn('09_app_server/mcp_e2e.sh', service_web)
            app_srv = plan(['talos-rs/crates/gateway/app-server/src/lib.rs'], root=root)
            app_srv_web = {c for t in app_srv['categories']['webui']['scenarios']['include'] for c in t['cases']}
            self.assertIn('09_app_server/mcp_e2e.sh', app_srv_web)

            desktop_scripts = plan(['talos-app/desktop/scripts/desktop-cdp.mjs'], root=root)
            desktop_scripts_web = {c for t in desktop_scripts['categories']['webui']['scenarios']['include'] for c in t['cases']}
            self.assertIn('18_computer_workspace/11_product_ui.sh', desktop_scripts_web)
            desktop_src = plan(['talos-app/desktop/src/browser-host.ts'], root=root)
            desktop_src_web = {c for t in desktop_src['categories']['webui']['scenarios']['include'] for c in t['cases']}
            self.assertNotIn('18_computer_workspace/11_product_ui.sh', desktop_src_web)

    def test_shared_auth_fixtures_preserve_broad_consumers_and_include_multi_computer(self):
        for path in ('talos-e2e/scripts/multi_computer/fixture.py',
                     'talos-e2e/scripts/computer_workspace/deletion_auth_fixture.py'):
            selected = impact([path])
            self.assertFalse(selected.rust or selected.frontend, path)
            self.assertIn(MULTI_COMPUTER_TARGET, selected.targets['server'], path)
            self.assertIn(SERVER_TARGETS['registration'], selected.targets['server'], path)
            self.assertTrue(PREVIEW_CASES['webui'] <= selected.targets['webui'], path)
            self.assertTrue(WORKSPACE_CASES['webui'] <= selected.targets['webui'], path)
            self.assertIn(AUTOMATION_WEB_TARGET, selected.targets['webui'], path)

    def test_only_owned_version_values_are_normalized(self):
        for path in version_files():
            before = (ROOT / path).read_text()
            after = with_version(path, before)
            with self.subTest(path=path):
                self.assertNotEqual(before, after)
                self.assertTrue(version_change_only(path, before, after))
                if path == 'talos-rs/Cargo.lock':
                    registry = next(p for p in tomllib.loads(after)['package'] if 'source' in p)
                    mixed = after.replace(f'checksum = "{registry["checksum"]}"', 'checksum = "changed"', 1)
                else:
                    mixed = json.dumps({**json.loads(after), 'private': not bool(json.loads(after).get('private'))}) if path.endswith('/package.json') else after + '\n# product change\n'
                self.assertFalse(version_change_only(path, before, mixed))
        cargo = '[dependencies]\nexample = "0.1.11"\n[workspace.package]\nversion = "0.1.11"\n'
        self.assertFalse(version_change_only('talos-rs/Cargo.toml', cargo, cargo.replace('example = "0.1.11"', 'example = "0.1.12"')))
        package = '{"version":"0.1.11","dependencies":{"x":"1"}}'
        self.assertFalse(version_change_only('talos-app/package.json', package, package.replace('"x":"1"', '"x":"2"')))

    def test_lock_keeps_registry_identity_checksums_and_edges(self):
        before = '''version = 4
[[package]]
name = "app"
version = "0.1.11"
dependencies = ["helper 0.1.11", "external 0.1.11"]
[[package]]
name = "helper"
version = "0.1.11"
[[package]]
name = "external"
version = "0.1.11"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "original"
'''
        path = 'talos-rs/Cargo.lock'
        after = with_version(path, before)
        self.assertTrue(version_change_only(path, before, after))
        for changed in [after.replace('external 0.1.11', 'external 0.1.12'),
                        after.replace('checksum = "original"', 'checksum = "changed"'),
                        after.replace('name = "helper"', 'name = "replacement"'),
                        after.replace('version = "0.1.11"', 'version = "0.1.12"'),
                        after.replace('registry+', 'git+')]:
            self.assertFalse(version_change_only(path, before, changed))


def next_fixture_version():
    current = tomllib.loads((ROOT / 'talos-rs/Cargo.toml').read_text())['workspace']['package']['version']
    major, minor, patch = map(int, current.split('-', 1)[0].split('.'))
    return f'{major}.{minor}.{patch + 1}-SNAPSHOT'


def with_version(path, content, version=None):
    if version is None:
        version = next_fixture_version()
    if path == 'talos-rs/Cargo.lock':
        import re
        local = [p for p in tomllib.loads(content)['package'] if 'source' not in p]
        blocks = content.split('[[package]]')
        for i in range(1, len(blocks)):
            if 'source' not in tomllib.loads(blocks[i]):
                blocks[i] = re.sub(r'(?m)^version = "[^"]+"', f'version = "{version}"', blocks[i])
        result = '[[package]]'.join(blocks)
        for package in local:
            result = result.replace(f'"{package["name"]} {package["version"]}"',
                                    f'"{package["name"]} {version}"')
        return result
    if path.endswith('/package.json'):
        data = json.loads(content)
        data['version'] = version
        return json.dumps(data) + '\n'
    if path.startswith('deploy/'):
        version = version.removesuffix('-SNAPSHOT')
    import re
    return re.sub(VERSION_PATTERNS[path], lambda m: m[1] + version + m[3], content)


class GitScopeTests(unittest.TestCase):
    def setUp(self):
        (ROOT / 'output').mkdir(exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(dir=ROOT / 'output')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git('init', '-q', '-b', 'main')
        self.git('config', 'user.name', 'CI Contract Test')
        self.git('config', 'user.email', 'ci-contract@example.com')
        self.git('config', 'core.hooksPath', '/dev/null')
        for path in version_files():
            self.write(path, (ROOT / path).read_text())
        self.base = self.commit('chore: initialize fixture')
        self.git('update-ref', 'refs/remotes/origin/main', self.base)

    def git(self, *args):
        return subprocess.check_output(['git', *args], cwd=self.root, text=True).strip()

    def write(self, path, text):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
        return file

    def commit(self, subject='chore(release): update version fixture'):
        self.git('add', '.')
        self.git('commit', '-qm', subject)
        return self.git('rev-parse', 'HEAD')

    def versions(self, version=None):
        for path in version_files():
            file = self.root / path
            file.write_text(with_version(path, file.read_text(), version))

    def classify(self, event, head, scope='tui-install'):
        output = self.root / 'scope.outputs'
        env = dict(os.environ, GITHUB_EVENT_NAME=event, PR_BASE_SHA=self.base,
                   PR_HEAD_SHA=head, PUSH_BASE_SHA=self.base, PUSH_HEAD_SHA=head,
                   GITHUB_OUTPUT=str(output))
        result = subprocess.run(['python3', str(ROOT / '.github/scripts/pr_change_scope.py'), scope],
                                cwd=self.root, env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        return output.read_text().splitlines()[-1]

    def test_pr_and_main_skip_actual_version_only_diff(self):
        self.versions()
        self.write('docs/releases/v0.1.11.md', '# Notes\n')
        head = self.commit()
        for scope in SCOPES:
            for event in ['pull_request', 'push']:
                self.assertEqual(self.classify(event, head, scope), 'run_workflow=false')
        self.assertEqual(self.classify('workflow_dispatch', head), 'run_workflow=true')

    def test_mixed_changes_still_run_with_release_subject(self):
        self.versions()
        file = self.root / 'talos-rs/apps/tui/src/utils.rs'
        file.write_text(file.read_text() + '\npub fn product_change() {}\n')
        head = self.commit()
        for event in ['pull_request', 'push']:
            self.assertEqual(self.classify(event, head, 'rust'), 'run_workflow=true')
            self.assertEqual(self.classify(event, head), 'run_workflow=false')
        self.assertEqual(self.classify('push', head, 'frontend'), 'run_workflow=false')

    def test_first_push_uses_empty_tree_and_checks_product(self):
        self.base = '0' * 40
        head = self.git('rev-parse', 'HEAD')
        self.assertEqual(self.classify('push', head, 'rust'), 'run_workflow=true')

    def test_dependency_lock_changes_run_affected_jobs(self):
        self.versions()
        path = self.root / 'talos-rs/Cargo.lock'
        lock = path.read_text()
        registry = next(p for p in tomllib.loads(lock)['package'] if 'source' in p)
        path.write_text(lock.replace(f'checksum = "{registry["checksum"]}"', 'checksum = "changed"', 1))
        head = self.commit()
        for event in ['pull_request', 'push']:
            for scope in ['rust', 'pr-e2e', 'tui-install']:
                self.assertEqual(self.classify(event, head, scope), 'run_workflow=true')
            self.assertEqual(self.classify(event, head, 'frontend'), 'run_workflow=false')

    def test_installer_changes_run_in_pr_and_main(self):
        self.write('deploy/install/install.sh', '#!/bin/sh\nexit 0\n')
        head = self.commit('fix(install): validate installer input')
        for event in ['pull_request', 'push']:
            self.assertEqual(self.classify(event, head), 'run_workflow=true')

    def test_ci_diff_exports_bounded_union(self):
        self.write('talos-app/web/tailwind.config.ts', 'export default {};\n')
        self.write('talos-e2e/scripts/workspace_resources/resources.py', '# changed\n')
        head = self.commit('fix(web): adjust build and acceptance')
        self.classify('pull_request', head, 'ci')
        values = dict(line.split('=', 1) for line in (self.root / 'scope.outputs').read_text().splitlines())
        selected = json.loads(values['plan'])
        self.assertFalse(selected['installer'])
        self.assertFalse(selected['categories']['server']['quality'])
        self.assertFalse(selected['categories']['server']['scenarios']['include'])
        self.assertTrue(selected['categories']['webui']['quality'])

    def test_office_lock_refresh_runs_both_preview_cases(self):
        path = '.github/scripts/preview-office.lock'
        self.write(path, '20261118T000000Z\n')
        self.base = self.commit('chore(ci): initialize Office lock fixture')
        self.write(path, '20261119T000000Z\n')
        head = self.commit('chore(ci): refresh Office lock')
        self.assertEqual(self.classify('pull_request', head, 'ci'), 'run_workflow=true')
        values = dict(line.split('=', 1) for line in (self.root / 'scope.outputs').read_text().splitlines())
        self.assertEqual(values['preview'], 'true')
        selected = json.loads(values['plan'])
        cases = {category: [case for task in tasks['scenarios']['include'] for case in task['cases']]
                 for category, tasks in selected['categories'].items()}
        self.assertEqual(cases, {
            'webui': ['21_resource_preview/01_web_preview.sh'],
            'desktop': ['21_resource_preview/02_desktop_preview.sh'],
            'tui': [],
            'server': [],
        })

    def test_preview_image_inputs_select_both_preview_cases(self):
        for path in ('.github/preview-apt-base.env', '.github/scripts/preview-system-packages.txt'):
            with self.subTest(path=path):
                selected = plan([path])
                for category in ('webui', 'desktop'):
                    tasks = selected['categories'][category]['scenarios']['include']
                    self.assertEqual(len(tasks), 1)
                    self.assertTrue(tasks[0]['office'])

    def test_rename_and_delete_keep_old_and_new_owners(self):
        self.write('talos-rs/apps/tui/src/fixture.rs', 'pub fn fixture() {}\n')
        self.base = self.commit('test: initialize path')
        self.git('mv', 'talos-rs/apps/tui/src/fixture.rs', 'talos-app/web/fixture.ts')
        head = self.commit('refactor: move owned file')
        self.assertEqual(self.classify('pull_request', head, 'rust'), 'run_workflow=true')
        self.assertEqual(self.classify('pull_request', head, 'frontend'), 'run_workflow=true')
        self.git('rm', 'talos-app/web/fixture.ts')
        deleted = self.commit('refactor: remove owned file')
        self.assertEqual(self.classify('push', deleted, 'rust'), 'run_workflow=true')

    def test_removed_version_file_is_not_version_only(self):
        (self.root / 'talos-app/web/package.json').unlink()
        head = self.commit('fix(web): update packaging')
        self.assertEqual(self.classify('push', head, 'frontend'), 'run_workflow=true')

    def prepare_hook(self):
        for path in ['scripts/run-pre-push-checks.sh', 'scripts/check-release-version.sh',
                     '.github/scripts/pr_change_scope.py', '.github/scripts/ci_impact.py',
                     'talos-e2e/scripts/runner.py']:
            self.write(path, (ROOT / path).read_text())
        for group in ['20_browser_workspace', '21_resource_preview', '22_workspace_resources', '23_browser_container']:
            for path in (ROOT / 'talos-e2e/scenarios' / group).iterdir():
                if path.suffix in {'.sh', '.json'}:
                    self.write(path.relative_to(ROOT).as_posix(), path.read_text())
        for name in ['check_changed_files', 'check_error_contract']:
            self.write(f'scripts/{name}.py', 'print("File/error policy checked")\n')
        self.write(
            'scripts/check_error_contract_tests.py',
            'import unittest\n\n'
            'class ErrorContractFixture(unittest.TestCase):\n'
            '    def test_fixture(self):\n'
            '        self.assertTrue(True)\n',
        )
        self.write('scripts/check-commit-message.sh', '#!/bin/sh\nexit 0\n').chmod(0o755)
        manifests = ['talos-rs/Cargo.toml', 'talos-app/package.json']
        manifests += [path + '/Cargo.toml' for path in rust_graph().roots.values()]
        manifests += [path + '/package.json' for path in frontend_graph().roots.values()]
        for path in manifests:
            self.write(path, (ROOT / path).read_text())
        self.bin = self.root / 'bin'
        self.bin.mkdir()
        for name in ['pnpm', 'just']:
            self.write(f'bin/{name}', f'#!/bin/sh\nprintf "%s\\n" "{name} $*" >> "$HOOK_CALLS"\n').chmod(0o755)
        self.base = self.commit('ci: prepare hook fixture')
        self.git('update-ref', 'refs/remotes/origin/main', self.base)

    def run_hook(self, refs):
        return subprocess.run(
            ['bash', 'scripts/run-pre-push-checks.sh'], cwd=self.root,
            input=refs, capture_output=True, text=True,
            env=dict(os.environ, PATH=f'{self.bin}:{os.environ["PATH"]}',
                     HOOK_CALLS=str(self.root / 'calls.log')),
        )

    def hook(self, refs):
        result = self.run_hook(refs)
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.root / 'calls.log'
        return calls.read_text() if calls.exists() else ''

    def test_spec_pre_push_validates_the_pushed_revision(self):
        self.prepare_hook()
        script = 'scripts/check_spec_registry.py'
        self.write(script, (ROOT / script).read_text())
        empty = '## Active Specs\n\n## Reserved IDs\n'
        reserved = empty + '| feat-001 | Existing owner | Planned |\n'
        self.write('spec/REGISTRY.md', reserved)
        base = self.commit('test: reserve a specification')
        self.write('spec/REGISTRY.md', empty)
        released = self.commit('test: remove a reservation without a design')
        self.write('spec/REGISTRY.md', reserved)
        result = self.run_hook(f'refs/heads/spec {released} refs/heads/spec {base}\n')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Removed spec allocation: feat-001', result.stderr)

        self.write('spec/REGISTRY.md', empty)
        self.write('spec/archive/2026/feat-001-complete/design.md', '# Completed design\n')
        archived = self.commit('test: archive a materialized reservation')
        (self.root / 'spec/archive/2026/feat-001-complete/design.md').unlink()
        self.assertEqual(self.hook(f'refs/heads/spec {archived} refs/heads/spec {base}\n'), '')

    def test_tag_and_metadata_pushes_do_not_repeat_source_checks(self):
        self.prepare_hook()
        version = next_fixture_version().removesuffix('-SNAPSHOT')
        self.versions(version)
        head = self.commit(f'chore(release): prepare v{version}')
        self.git('tag', '-a', f'v{version}', '--cleanup=verbatim', '-m', f'# Talos v{version}\n\n## Fixes\n\n- Product fix')
        tag = self.git('rev-parse', f'v{version}')
        self.assertEqual(self.hook(f'refs/tags/v{version} {tag} refs/tags/v{version} {"0" * 40}\n'), '')
        self.assertEqual(self.hook(f'refs/heads/main {head} refs/heads/main {self.base}\n'), '')

    def test_docker_install_consumes_current_release_product_and_propagates_failure(self):
        binary = self.write('bin/docker', '#!/bin/sh\nprintf "%s\\n" "$*" >> "$DOCKER_CALLS"\n'
                            'if [ "$1" = image ]; then exit 1; fi\n'
                            'if [ "$1" = info ] && [ "$2" = --format ]; then echo x86_64; fi\n'
                            'if [ "$1" = run ]; then exit "${DOCKER_RUN_STATUS:-0}"; fi\n')
        binary.chmod(0o755)
        self.write('products/tui/SHA256SUMS', 'current-product-checksum')
        calls = self.root / 'docker-calls.log'
        env = dict(os.environ, PATH=f'{binary.parent}:{os.environ["PATH"]}', DOCKER_CALLS=str(calls),
                   TUI_INSTALL_PRODUCT_DIR=str(self.root/'products'))
        script = f'''set -euo pipefail
source "{ROOT}/talos-e2e/scripts/common.sh"
export TALOS_E2E_RESOURCE_ROOT="{self.root}/resources"
export TALOS_E2E_RUN_ID=product-test TALOS_E2E_CASE_ID=15_tui_install/02_linux_docker
REPO_ROOT="{self.root}"
TALOS_E2E_DIR="{ROOT}/talos-e2e"
TALOS_E2E_TMP_ROOT="{self.root}/tmp"
SCENARIO_REPORT_DIR="{self.root}/reports"
require_command() {{ command -v "$1" >/dev/null; }}
source "{ROOT}/talos-e2e/scripts/tui_install.sh"
run_linux_docker_tui_install
'''
        def invoke(**overrides):
            return subprocess.run(['bash', '-c', script], env=dict(env, **overrides), capture_output=True, text=True)
        result = invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        recorded = calls.read_text()
        self.assertIn(f'-v {self.root}/products:/opt/talos-product:ro', recorded)
        self.assertIn('-e TUI_INSTALL_PRODUCT_DIR=/opt/talos-product', recorded)
        self.assertIn(f'-v {self.root}:/workspace/talos:ro', recorded)
        self.assertNotIn('volume create', recorded)
        self.assertNotIn('RUST_VERSION', recorded)
        self.assertNotIn('/talos-rs/target', recorded)
        self.assertNotEqual(invoke(DOCKER_RUN_STATUS='42').returncode, 0)
        calls.unlink()
        result = invoke(TUI_INSTALL_PRODUCT_DIR='')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('requires TUI_INSTALL_PRODUCT_DIR', result.stderr)
        self.assertNotIn('build ', calls.read_text())
        (self.root/'products/tui/SHA256SUMS').unlink()
        self.assertNotEqual(invoke().returncode, 0)

    def test_product_change_in_mixed_ref_push_keeps_source_checks(self):
        self.prepare_hook()
        self.git('tag', 'fixture-base')
        self.write('talos-rs/bin/talos-server/src/fixture.rs', 'pub fn changed() {}\n')
        head = self.commit('fix: preserve changed product checks')
        refs = f'refs/tags/fixture-base {self.base} refs/tags/fixture-base {"0" * 40}\n'
        refs += f'refs/heads/main {head} refs/heads/main {self.base}\n'
        calls = self.hook(refs)
        self.assertIn('just clippy --locked --all-targets', calls)
        self.assertNotIn('pnpm', calls)


if __name__ == '__main__':
    unittest.main()
