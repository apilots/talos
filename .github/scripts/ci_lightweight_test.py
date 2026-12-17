"""Regression tests for lightweight non-main PR CI planning and execution."""

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import ci_plan
import ci_run
import pr_change_scope

PATHS = [
    'talos-rs/crates/app/talos-base/src/desktop_cloud.rs',
    'talos-rs/apps/tui/src/cli/automation.rs',
    'talos-app/web/src/features/files/components/FilePreview.tsx',
    'talos-app/desktop/src/ipc-guard.ts',
    'talos-bench/runtime/arena_smoke.py',
    'deploy/install/install.sh',
    'talos-rs/crates/action/mcp/src/lib.rs',
]


class LightweightCiTests(unittest.TestCase):
    def test_only_base_edits_replan_and_replace_checks(self):
        for workflow, gates in [('pr-e2e', 4), ('change-policy', 1)]:
            source = (Path(__file__).resolve().parents[1] / 'workflows' / (workflow + '.yml')).read_text()
            self.assertIn('synchronize, edited]', source)
            self.assertIn("github.event.action != 'edited' || github.event.changes.base", source)
            metadata = "github.event.action == 'edited' && !github.event.changes.base"
            self.assertIn(metadata + " && format('metadata-{0}', github.run_id)", source)
            self.assertEqual(source.count(metadata + " && '-metadata'"), gates)
            if workflow == 'pr-e2e':
                self.assertEqual(source.count("!(needs.scope.result == 'skipped')"), gates)

    def test_lightweight_pr_base_selection(self):
        for event, base_ref, expected in (
            ('pull_request', 'release/v0.1', True),
            ('pull_request', 'feat/branch', True),
            ('pull_request', 'main', False),
            ('pull_request', '', False),
            ('pull_request', None, False),
            ('push', 'release/v0.1', False),
            ('workflow_dispatch', 'release/v0.1', False),
            (None, 'release/v0.1', False),
        ):
            with self.subTest(event=event, base_ref=base_ref):
                self.assertIs(pr_change_scope.lightweight_pr(event, base_ref), expected)

    def test_plan_lightweight_retains_quality_and_excludes_heavy_targets(self):
        full = ci_plan.plan(PATHS)
        self.assertEqual(full, ci_plan.plan(PATHS, lightweight=False))
        light = ci_plan.plan(PATHS, lightweight=True)

        self.assertTrue(full['harness'] and full['installer'] and full['mcp'])
        self.assertTrue(any(c['scenarios']['include'] for c in full['categories'].values()))
        self.assertFalse(light['installer'] or light['mcp'] or light['harness'])
        self.assertEqual(light['build']['binaries'], ['sandbox'])
        self.assertEqual(set(light['test_build']['tests']), {'tui', 'server'})
        for category in ('webui', 'desktop', 'tui', 'server'):
            self.assertEqual(light['categories'][category]['scenarios']['include'], [])
        for category in ('webui', 'desktop'):
            self.assertEqual(light['categories'][category]['quality'], full['categories'][category]['quality'])
        for category in ('tui', 'server'):
            full_q = full['categories'][category]['quality'][0]
            light_q = light['categories'][category]['quality'][0]
            self.assertFalse(full_q.get('lightweight', False))
            self.assertTrue(light_q['lightweight'])
            self.assertEqual({k: v for k, v in light_q.items() if k != 'lightweight'},
                             {k: v for k, v in full_q.items() if k != 'lightweight'})
            self.assertEqual(light['test_build']['tests'][category], full_q['rust'])

    def test_execute_rust_quality_retains_basic_commands_and_drops_feature_matrix(self):
        full_task = ci_plan.plan(['talos-rs/crates/app/talos-base/src/desktop_cloud.rs'])['categories']['server']['quality'][0]
        light_task = {**full_task, 'lightweight': True}
        env = {k: v for k, v in os.environ.items() if k != 'TALOS_TEST_ARCHIVE'}
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, env, clear=True):
            with patch.object(ci_run, 'run') as full_run:
                ci_run.execute(full_task, Path(tmp))
            with patch.object(ci_run, 'run') as light_run:
                ci_run.execute(light_task, Path(tmp))

        full_calls = [c.args for c in full_run.call_args_list]
        light_calls = [c.args for c in light_run.call_args_list]
        p_args = [arg for pkg in full_task['rust'] for arg in ('-p', pkg)]
        self.assertEqual(light_calls, [
            ('just', 'fmt-check'), ('just', 'deps-check'),
            ('just', 'clippy', '--locked', '--all-targets', *p_args),
            ('just', 'test', '--locked', *p_args),
        ])
        self.assertTrue(any('--no-default-features' in c for c in full_calls))
        for command in light_calls:
            self.assertIn(command, full_calls)

    def test_cli_routes_plan_via_github_event_and_base_ref(self):
        for event, base_ref, expect_light in (
            ('pull_request', 'release/v0.1', True),
            ('pull_request', 'main', False),
            ('pull_request', None, False),
            ('push', 'release/v0.1', False),
        ):
            with self.subTest(event=event, base_ref=base_ref), tempfile.TemporaryDirectory() as tmp:
                output = Path(tmp) / 'github_output.txt'
                env = {k: v for k, v in os.environ.items() if k != 'GITHUB_BASE_REF'}
                env.update(GITHUB_EVENT_NAME=event, GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY='')
                if base_ref is not None:
                    env['GITHUB_BASE_REF'] = base_ref
                with patch.dict(os.environ, env, clear=True), \
                     patch.object(sys, 'argv', ['pr_change_scope.py', 'ci', '--base', 'a', '--head', 'b']), \
                     patch.object(pr_change_scope, 'changed_paths', return_value=PATHS):
                    self.assertEqual(pr_change_scope.main(), 0)
                values = dict(line.split('=', 1) for line in output.read_text().splitlines())
                self.assertEqual(json.loads(values['plan']), ci_plan.plan(PATHS, lightweight=expect_light))


if __name__ == '__main__':
    unittest.main()
