"""Exercise the real runner in a disposable checkout, without product E2E calls."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

E2E = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("e2e_runner", E2E / "scripts/runner.py")
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)


class RunnerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name) / "checkout/e2e"
        self.scenarios = self.root / "scenarios"
        self.scenarios.mkdir(parents=True)
        shutil.copy2(E2E / "run_e2e.sh", self.root / "run_e2e.sh")
        shutil.copytree(
            E2E / "scripts",
            self.root / "scripts",
            ignore=shutil.ignore_patterns("__pycache__", "*.pyc"),
        )
        (self.root / "scripts/common.sh").write_text('''
export TALOS_E2E_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_ROOT="${TALOS_E2E_DIR}/.."
REPORT_ROOT="${TALOS_E2E_DIR}/reports"
TALOS_RS_DIR="${TALOS_E2E_DIR}"
TALOS_E2E_TMP_ROOT="${TALOS_E2E_DIR}/tmp"
E2E_TMP_ROOT="${TALOS_E2E_TMP_ROOT}"
load_env() { touch "${TALOS_E2E_DIR}/env-loaded"; }
build_server_binary() { echo server >> "${TALOS_E2E_DIR}/built"; }
build_cli_binary() { echo cli >> "${TALOS_E2E_DIR}/built"; }
build_sandbox_binary() { echo sandbox >> "${TALOS_E2E_DIR}/built"; }
prepare_binary() { echo "$2:$3" >> "${TALOS_E2E_DIR}/built"; }
default_talos_home() { printf '%s/homes/%s' "${E2E_TMP_ROOT}" "${TALOS_SCENARIO_NAME}"; }
has_real_llm_key() { [[ -n "${TALOS_LLM_DEEPSEEK_API_KEY:-}" ]]; }
''')
        self.bin = self.root / "bin"
        self.bin.mkdir()
        (self.bin / "cargo").write_text('#!/bin/sh\ntouch "$(dirname "$0")/../built"\n')
        (self.bin / "cargo").chmod(0o755)
        self.env = {
            k: v for k, v in os.environ.items()
            if not k.startswith(("TALOS_LLM_", "TALOS_E2E_MODEL_MODE", "TALOS_E2E_MOCK_LLM_URL", "TALOS_E2E_CASE_MODEL_MODE"))
        }
        self.env["PATH"] = str(self.bin) + os.pathsep + os.environ["PATH"]
        self.add_case("01_root.sh")
        self.add_case("18_existing/one.sh")
        self.add_case("18_existing/two.sh")

    def add_case(self, name, exit_code=0):
        path = self.scenarios / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text('#!/bin/bash\nprintf "%s:%s\\n" "${TALOS_SCENARIO_NAME}" '
                        '"${TALOS_E2E_GROUP_NAME}" >> "${TALOS_E2E_DIR}/executed"\n'
                        f'echo "CASE {path.stem} PASS"\nexit {exit_code}\n')
        self.declare(path.parent, {})
        return path

    def declare(self, folder, default, cases=None):
        (folder / "requirements.json").write_text(json.dumps({"default": default, "cases": cases or {}}))

    def call(self, *args):
        return subprocess.run(["bash", str(self.root / "run_e2e.sh"), *args],
                              env=self.env, text=True, capture_output=True, timeout=15)

    def assert_no_execution(self):
        self.assertFalse((self.root / "built").exists())
        self.assertFalse((self.root / "executed").exists())

    def test_new_numbered_group_and_root_case_are_discovered_without_runner_edit(self):
        self.add_case("25_new/new.sh")
        self.add_case("26_new_root.sh")
        helper = self.scenarios / "helpers/ignored.sh"
        helper.parent.mkdir()
        helper.write_text("exit 99")
        result = self.call("--list")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), ["01_root.sh", "18_existing/one.sh",
            "18_existing/two.sh", "25_new/new.sh", "26_new_root.sh"])
        self.assert_no_execution()
        self.assertFalse((self.root / "env-loaded").exists())
        self.assertFalse((self.root / "reports").exists())
        self.assertFalse((self.root / "tmp").exists())

    def test_case_and_group_are_filters_of_the_same_catalog(self):
        all_cases = self.call("--list").stdout.splitlines()
        group = self.call("--group", "18_existing", "--list")
        self.assertEqual(group.stdout.splitlines(), [p for p in all_cases if p.startswith("18_existing/")])
        for case in ("one", "18_existing/one", "18_existing/one.sh"):
            result = self.call("--case", case, "--list")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, "18_existing/one.sh\n")

    def test_invalid_selectors_never_build_or_run(self):
        for args in [("--case",), ("--group", "--list"), ("--case", "one", "--group", "18_existing"),
                     ("--case", "one", "--case", "two"), ("--list", "--check"), ("--unknown",),
                     ("--group", "missing", "--list"), ("--case", "../run_e2e", "--list")]:
            with self.subTest(args=args):
                self.assertNotEqual(self.call(*args).returncode, 0)
        self.assert_no_execution()
        self.assertFalse((self.root / "reports").exists())

    def test_ambiguous_basename_requires_relative_path(self):
        self.add_case("25_new/one.sh")
        result = self.call("--case", "one", "--list")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Ambiguous", result.stderr)
        self.assertIn("25_new/one.sh", result.stderr)
        self.assertEqual(self.call("--case", "18_existing/one", "--list").returncode, 0)

    def test_exact_root_path_wins_over_a_duplicate_basename(self):
        self.add_case("25_new/01_root.sh")
        result = self.call("--case", "01_root.sh", "--list")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "01_root.sh\n")

    def test_symlink_scenario_cannot_escape_catalog(self):
        target = self.root / "outside.sh"
        target.write_text("exit 99")
        (self.scenarios / "27_escape.sh").symlink_to(target)
        self.assertNotEqual(self.call("--list").returncode, 0)
        self.assert_no_execution()

    def test_missing_dependencies_are_aggregated_before_build_or_execution(self):
        self.declare(self.scenarios / "18_existing", {"commands": ["missing-command-A", "missing-command-B"],
                     "env": ["E2E_RUNNER_MISSING_KEY"]})
        self.env.pop("E2E_RUNNER_MISSING_KEY", None)
        result = self.call("--group", "18_existing")
        self.assertNotEqual(result.returncode, 0)
        for text in ["missing-command-A", "missing-command-B", "E2E_RUNNER_MISSING_KEY", "one.sh", "two.sh", "blocked before build"]:
            self.assertIn(text, result.stderr)
        self.assert_no_execution()
        self.assertEqual(len(list((self.root / "reports").glob("preflight_*.log"))), 1)
        result_doc, = (self.root / "reports").glob("e2e_results_*.md")
        self.assertIn("| one | 预检阻塞 | 预检阻塞 | 0 | 0 |", result_doc.read_text())

    def test_check_only_and_scoped_exception_do_not_require_unselected_dependencies(self):
        self.declare(self.scenarios / "18_existing", {"commands": ["missing-command"]},
                     {"one.sh": {"commands": []}})
        result = self.call("--case", "one", "--check")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Preflight PASS: 1", result.stdout)
        self.assert_no_execution()
        self.assertNotEqual(self.call("--group", "18_existing", "--check").returncode, 0)

    def test_unavailable_docker_never_hides_selected_cases(self):
        docker = self.bin / "docker"
        docker.write_text("#!/bin/sh\nexit 1\n")
        docker.chmod(0o755)
        self.declare(self.scenarios / "18_existing", {"checks": ["docker"]})
        self.assertEqual(len(self.call("--group", "18_existing", "--list").stdout.splitlines()), 2)
        result = self.call("--group", "18_existing", "--check")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Docker daemon", result.stderr)
        self.assert_no_execution()

    def test_unsupported_platform_blocks_scope_instead_of_skipping(self):
        self.declare(self.scenarios, {"platforms": ["unsupported-test-platform"]})
        result = self.call("--check")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("requires platform unsupported-test-platform", result.stderr)
        self.assert_no_execution()

    def test_prebuild_is_driven_by_selected_case_declaration(self):
        self.declare(self.scenarios / "18_existing", {"binaries": ["cli"]},
                     {"one.sh": {"binaries": ["server", "mockllm"]}})
        self.assertEqual(self.call("--case", "one", "--check").returncode, 0)
        self.assert_no_execution()
        result = self.call("--case", "one")
        self.assertEqual(result.returncode, 0, result.stderr)
        built = (self.root / "built").read_text()
        self.assertIn("server", built)
        self.assertIn("mockllm:talos-llm-mock", built)
        self.assertNotIn("cli", built)

    def test_container_only_case_does_not_build_native_sandbox(self):
        uname = self.bin / 'uname'
        uname.write_text('#!/bin/sh\necho Linux\n')
        uname.chmod(0o755)
        docker = self.bin / 'docker'
        docker.write_text('#!/bin/sh\nexit 0\n')
        docker.chmod(0o755)
        for declaration in ({'checks': ['docker']}, {'checks': ['docker'], 'binaries': ['mockllm']}):
            with self.subTest(declaration=declaration):
                (self.root / 'built').unlink(missing_ok=True)
                self.declare(self.scenarios, declaration)
                result = self.call('--case', '01_root')
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertFalse((self.root / 'built').exists())

    def test_missing_or_stale_dependency_declarations_are_explicit_errors(self):
        folder = self.add_case("25_new/new.sh").parent
        (folder / "requirements.json").unlink()
        self.assertIn("Missing dependency declaration", self.call("--group", "25_new", "--check").stderr)
        self.declare(folder, {}, {"gone.sh": {}})
        self.assertIn("Unknown case override", self.call("--group", "25_new", "--check").stderr)
        self.declare(folder, {"checks": ["unknown-check"]})
        self.assertIn("Unknown dependency", self.call("--group", "25_new", "--check").stderr)

    def test_run_uses_selected_scope_and_keeps_failure_exit_and_report(self):
        self.add_case("25_new/fail.sh", 7)
        self.add_case("25_new/last.sh")
        result = self.call()
        self.assertEqual(result.returncode, 1)
        executed = (self.root / "executed").read_text().splitlines()
        self.assertIn("18_existing/one:18_existing", executed)
        self.assertIn("25_new/last:25_new", executed)
        report = (self.root / "reports/latest_report.md").read_text()
        self.assertIn("25_new/fail.sh", report)
        self.assertIn("FAIL", report)
        self.assertIn("- 失败: 1", report)
        self.assertEqual(len(executed), 5)

    def test_single_case_runs_exactly_once(self):
        result = self.call("--case", "one")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "executed").read_text(), "18_existing/one:\n")

    def write_usage_case(self, case, *, homes=("control", "replica"), extra_body=""):
        shutil.copy2(E2E / "scripts/common.sh", self.root / "scripts/scenario-common.sh")
        homes_literal = ", ".join(repr(h) for h in homes)
        case.write_text(f"""source "${{TALOS_E2E_DIR}}/scripts/scenario-common.sh"
export FIXTURE_HOME="$(make_e2e_temp_dir profile-fixture)"
trap 'cleanup_e2e_temp_dir "$FIXTURE_HOME"' EXIT
{extra_body}
python3 - <<'PYTHON'
import os
from pathlib import Path
import sqlite3
home = Path(os.environ["FIXTURE_HOME"])
for name in ({homes_literal},):
    data = home / name / "data"
    data.mkdir(parents=True)
    with sqlite3.connect(data / "talos.db") as db:
        db.executescript('''
          CREATE TABLE turn_usage (
            user_id, session_id, turn_id, last_request_id, usage_kind,
            model_provider, model_id, usage_available, finalized, input_tokens,
            output_tokens, total_tokens, cache_read_input_tokens, cache_creation_input_tokens
          );
          INSERT INTO turn_usage VALUES
            ('user', 'session', 'turn', 'request', 'turn', 'fixture', 'model',
             1, 1, 1000, 200, 1200, 400, NULL);
        ''')
PYTHON
exit "${{FIXTURE_STATUS:-0}}"
""")

    def test_targeted_reruns_preserve_attempts_and_accumulate_observed_cost(self):
        self.declare(self.scenarios / "18_existing", {"checks": ["model"]})
        self.env["TALOS_LLM_DEEPSEEK_API_KEY"] = "test-only-live-key"
        self.write_usage_case(self.scenarios / "18_existing/one.sh")
        root = self.root / "reports"
        prices = self.root / "prices.json"
        prices.write_text(json.dumps({"fixture/model": {
            "currency": "CNY", "source": "test fixture", "as_of": "2026-01-01",
            "input": 2, "output": 5, "cache_read": 0.5, "cache_write": 2,
        }}))
        self.env["FIXTURE_STATUS"] = "7"
        baseline = self.call("--model-mode", "live", "--group", "18_existing", "--prices", str(prices))
        self.assertEqual(baseline.returncode, 1, baseline.stderr)
        report, = root.glob("e2e_results_*.md")
        initial_id = report.stem.removeprefix("e2e_results_")
        first_log = root / "runs" / initial_id / "cases/18_existing/one/scenario.log"
        first_result = first_log.with_name("result.json")
        original = first_result.read_bytes()
        self.assertFalse((self.root / "tmp/runs" / initial_id).exists())

        # Only the selected case runs again. The initial rates carry over.
        args = ("--model-mode", "live", "--case", "18_existing/one", "--rerun-of", initial_id)
        failed = self.call(*args, "--note", "服务重启后仍失败，待定位")
        self.assertEqual(failed.returncode, 1, failed.stderr)
        self.env["FIXTURE_STATUS"] = "0"
        note = "连接未释放 → 退出时释放连接（fix abc123）→ 第 3 次执行通过"
        recovered = self.call(*args, "--note", note)
        self.assertEqual(recovered.returncode, 0, recovered.stderr)
        self.assertEqual(list(root.glob("e2e_results_*.md")), [report])
        self.assertEqual(first_result.read_bytes(), original)
        self.assertTrue(first_log.is_file())
        self.assertNotEqual((root / "18_existing/one").resolve(), first_log.parent)
        self.assertEqual((self.root / "executed").read_text().splitlines(), ["18_existing/two:18_existing"])
        document = report.read_text()
        self.assertIn("| 18_existing | 2 | 1 / 1 / 0 | 50.0% / 50.0% | 1 | 2 | 1 | 2 / 0 / 0 |", document)
        self.assertIn("| one | FAIL | PASS | 3 | 2 | 第 3 次 |", document)
        self.assertRegex(document, r"\| one \| 第 3 次（补跑 2） \| PASS \| \d+\.\d{2} \| 0\.002400 CNY \|")
        self.assertIn("0.007200 CNY", document)
        self.assertIn("缓存命中 40.0%（覆盖 3000/3000", document)
        self.assertIn(note, document)
        self.assertIn("| two | PASS | PASS | 1 | 0 | 第 1 次 |", document)
        self.assertIn("N/A（无可读快照）", document)

    def test_missing_cache_component_with_different_rates_stays_unpriced(self):
        sys.path.insert(0, str(E2E / "scripts"))
        try:
            from result_usage import estimate
        finally:
            sys.path.pop(0)
        self.assertIsNone(estimate({"input": 100, "output": 10, "cache_read": None, "cache_write": None},
                                   {"input": "1", "output": "2", "cache_read": "0.1", "cache_write": "1"}))

    def test_distinct_runs_in_the_same_second_keep_separate_reports(self):
        date = self.bin/'date'
        date.write_text('#!/bin/sh\necho 20260101_000000\n')
        date.chmod(0o755)
        children = [subprocess.Popen(['bash', str(self.root/'run_e2e.sh'), '--case', name],
                                    env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                    for name in ['one', 'two']]
        for child in children:
            stdout, stderr = child.communicate(timeout=15)
            self.assertEqual(child.returncode, 0, stdout+stderr)
        reports = list((self.root/'reports').glob('e2e_report_*.md'))
        self.assertEqual(len(reports), 2)
        self.assertEqual(sorted('one.sh' if 'one.sh' in report.read_text() else 'two.sh' for report in reports),
                         ['one.sh', 'two.sh'])

    def test_runner_interrupt_cleans_active_case_before_returning(self):
        case = self.scenarios / '01_root.sh'
        case.write_text('printf "%s" "$TALOS_E2E_RESOURCE_ROOT" > "$TALOS_E2E_DIR/ready"\nsleep 60\n')
        for sig in [signal.SIGINT, signal.SIGTERM]:
            with self.subTest(signal=sig):
                ready = self.root / 'ready'
                ready.unlink(missing_ok=True)
                child = subprocess.Popen(['bash', str(self.root / 'run_e2e.sh'), '--case', '01_root'],
                                         env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                try:
                    deadline = time.monotonic() + 5
                    while not ready.exists():
                        if child.poll() is not None or time.monotonic() > deadline:
                            self.fail('runner did not start case')
                        time.sleep(.02)
                    child.send_signal(sig)
                    stdout, stderr = child.communicate(timeout=12)
                    self.assertEqual(child.returncode, 128 + sig, stdout + stderr)
                    self.assertFalse(Path(ready.read_text()).exists())
                    run_id = Path(ready.read_text()).name
                    report = self.root / "reports" / f"e2e_results_{run_id}.md"
                    self.assertIn("| 01_root | CANCELLED | CANCELLED | 1 | 0 |", report.read_text())
                finally:
                    if child.poll() is None:
                        child.kill()
                        child.communicate()

    def test_run_cleanup_failure_is_not_reported_as_pass(self):
        docker = self.bin / 'docker'
        docker.write_text('#!/bin/sh\nexit 1\n')
        docker.chmod(0o755)
        case = self.scenarios / '01_root.sh'
        case.write_text('python3 "$TALOS_E2E_DIR/scripts/lifecycle.py" register image owned:run run\n')
        result = self.call('--case', '01_root')
        self.assertEqual(result.returncode, 1)
        self.assertNotIn('E2E passed', result.stdout)
        self.assertIn('Run cleanup failed', result.stderr)
        self.assertIn('FAIL: owned resources remain', (self.root / 'reports/latest_report.md').read_text())
        self.assertTrue(list((self.root / 'tmp/runs').glob('*/resources.jsonl')))

    def test_preflight_deduplicates_probes_and_preserves_secrets(self):
        self.declare(self.scenarios / "18_existing", {"checks": ["docker"], "env": ["E2E_TEST_SECRET"]})
        output = io.StringIO()
        with patch.dict(os.environ, {"E2E_TEST_SECRET": "never-print-this-value"}), patch.object(runner, "probe", return_value=False) as probe, contextlib.redirect_stderr(output):
            self.assertEqual(runner.preflight(self.scenarios, ["18_existing/one.sh", "18_existing/two.sh"]), 1)
        self.assertEqual(probe.call_count, 1)
        self.assertIn("Docker daemon", output.getvalue())
        self.assertNotIn("never-print-this-value", output.getvalue())

    def test_packaged_server_requires_only_host_docker_python_and_current_image(self):
        root = E2E / 'scenarios'
        case = '23_browser_container/02_docker_server.sh'
        with patch.dict(os.environ, {'TALOS_E2E_SERVER_IMAGE': 'owned-server:current'}), \
             patch.object(runner, 'executable', side_effect=lambda name: name in {'docker', 'python3', 'ps', 'lsof'}), \
             patch.object(runner, 'probe', side_effect=lambda argv: argv in (
                 ['docker', 'info'], ['docker', 'image', 'inspect', 'owned-server:current'],
                 [sys.executable, '-c', 'import yaml'], [sys.executable, '-c', 'import websockets'])), contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(runner.preflight(root, [case]), 0)
        with patch.object(runner, 'probe', return_value=False):
            self.assertIn('current Server image', runner.check_dependency('checks', 'server_image', root))

    def test_container_cases_do_not_require_native_host_packaging_dependencies(self):
        # A clean Linux runner has Docker/Cargo but no native packaging protoc/PyYAML.
        with patch.object(runner.platform, "system", return_value="Linux"), \
             patch.object(runner, "executable", side_effect=lambda name: name in {"docker", "ps"}), \
             patch.object(runner, "probe", side_effect=lambda argv: argv == ["docker", "info"]), \
             patch.dict(os.environ, {"TUI_INSTALL_PRODUCT_DIR": "dist/products/release"}), \
             contextlib.redirect_stdout(io.StringIO()):
            for case in ["14_sandbox/99_linux_docker.sh", "15_tui_install/02_linux_docker.sh"]:
                with self.subTest(case=case):
                    self.assertEqual(runner.preflight(E2E / "scenarios", [case]), 0)

    def test_native_installer_checks_build_tools_without_unneeded_yaml_or_bubblewrap(self):
        with patch.object(runner.platform, "system", return_value="Linux"), \
             patch.object(runner, "executable", side_effect=lambda name: name in {"cargo", "curl", "tar", "python3", "ps"}), \
             patch.object(runner, "probe", return_value=False), \
             contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(runner.preflight(E2E / "scenarios", ["15_tui_install/01_native_install.sh"]), 0)

    def test_model_group_keeps_secretless_cases_and_server_build_ownership(self):
        root = E2E / "scenarios"
        cases = runner.select(root, group="01_models")
        self.assertEqual(cases, ["01_models/custom_providers.sh", "01_models/health_and_models.sh",
                                "01_models/protocol_compatibility.sh", "01_models/session_fork.sh"])
        for case in cases:
            with self.subTest(case=case):
                self.assertEqual(runner.select(root, case=case.removesuffix(".sh")), [case])
                requirements = runner.requirements(root, case)
                expected_binaries = ["server", "mockllm"] if case in {"01_models/protocol_compatibility.sh", "01_models/session_fork.sh"} else ["server"]
                self.assertEqual(requirements["binaries"], expected_binaries)
                self.assertEqual(requirements["python_modules"], ["yaml"])
                commands = {"cargo", "curl"}
                if case == "01_models/custom_providers.sh":
                    commands.update({"git", "node"})
                self.assertEqual(set(requirements["commands"]), commands)
                self.assertFalse(requirements.get("checks"))
                self.assertFalse(requirements.get("env"))
        self.assertIn("model", runner.requirements(root, "03_messages_http_sse.sh")["checks"])

    def test_multi_computer_auth_boundary_in_mock_live_and_mixed_groups(self):
        self.add_case("17_multi/reg.sh")
        self.add_case("17_multi/other_cloud.sh")
        self.add_case("17_multi/plain.sh")
        for name in ("reg.sh", "other_cloud.sh", "plain.sh"):
            (self.scenarios / "17_multi" / name).write_text(
                '#!/bin/bash\nprintf "%s=%s\\n" "${TALOS_SCENARIO_NAME}" "${TALOS_E2E_CONTRACT_AUTH:-UNSET}" >> "${TALOS_E2E_DIR}/auth_seen"\n'
            )
        self.declare(
            self.scenarios / "17_multi",
            {"checks": ["cloud"]},
            {
                "reg.sh": {"checks": ["multi_computer_auth"]},
                "plain.sh": {"checks": []},
            },
        )
        # Default mock: multi_computer_auth passes preflight without Cloud binary, while checks:cloud still blocks.
        with patch.object(runner, "executable", side_effect=lambda name: name in {"ps", "lsof"}):
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(runner.preflight(self.scenarios, ["17_multi/reg.sh"], model_mode="mock"), 0)
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                self.assertEqual(
                    runner.preflight(self.scenarios, ["17_multi/reg.sh", "17_multi/other_cloud.sh"], model_mode="mock"),
                    1,
                )
            self.assertIn("BLOCKED checks:cloud", stderr.getvalue())
            self.assertNotIn("BLOCKED checks:multi_computer_auth", stderr.getvalue())

            # Explicit live: multi_computer_auth always demands real Cloud even with stale TALOS_E2E_CONTRACT_AUTH=1.
            with patch.dict(os.environ, {"TALOS_E2E_CONTRACT_AUTH": "1"}):
                stderr = io.StringIO()
                with contextlib.redirect_stderr(stderr):
                    self.assertEqual(runner.preflight(self.scenarios, ["17_multi/reg.sh"], model_mode="live"), 1)
                self.assertIn("BLOCKED checks:multi_computer_auth", stderr.getvalue())

        # Runtime boundary with a fake executable Cloud binary:
        cloud_bin = self.bin / "fake-cloud-server"
        cloud_bin.write_text("#!/bin/sh\nexit 0\n")
        cloud_bin.chmod(0o755)
        self.env["TALOS_CLOUD_SERVER_BIN"] = str(cloud_bin)
        self.env["TALOS_E2E_CONTRACT_AUTH"] = "1"
        # Mock mixed group: only declared multi_computer_auth gets TALOS_E2E_CONTRACT_AUTH=1.
        mock_res = self.call("--group", "17_multi")
        self.assertEqual(mock_res.returncode, 0, mock_res.stdout + mock_res.stderr)
        self.assertEqual(
            (self.root / "auth_seen").read_text().splitlines(),
            [
                "17_multi/other_cloud=UNSET",
                "17_multi/plain=UNSET",
                "17_multi/reg=1",
            ],
        )
        # Explicit --model-mode live clears stale TALOS_E2E_CONTRACT_AUTH=1 for all cases including multi_computer_auth.
        (self.root / "auth_seen").unlink()
        live_res = self.call("--model-mode", "live", "--group", "17_multi")
        self.assertEqual(live_res.returncode, 0, live_res.stdout + live_res.stderr)
        self.assertEqual(
            (self.root / "auth_seen").read_text().splitlines(),
            [
                "17_multi/other_cloud=UNSET",
                "17_multi/plain=UNSET",
                "17_multi/reg=UNSET",
            ],
        )

    def test_live_env_enforced_only_in_live_mode_and_explicit_mode_wins(self):
        self.add_case("05_cli/full_flow.sh")
        self.declare(
            self.scenarios / "05_cli",
            {"checks": ["model"], "env": ["ALWAYS_REQUIRED_ENV"]},
            {"full_flow.sh": {"model_mode": "mock", "live_env": ["LIVE_ONLY_SECRET_ENV"]}},
        )
        # Explicit model_mode overrides inherited TALOS_E2E_MODEL_MODE.
        with patch.dict(os.environ, {"TALOS_E2E_MODEL_MODE": "live"}):
            mock_req = runner.requirements(self.scenarios, "05_cli/full_flow.sh", model_mode="mock")
            self.assertEqual(mock_req["env"], ["ALWAYS_REQUIRED_ENV"])
            live_req = runner.requirements(self.scenarios, "05_cli/full_flow.sh", model_mode="live")
            self.assertEqual(live_req["env"], ["ALWAYS_REQUIRED_ENV", "LIVE_ONLY_SECRET_ENV"])

        stub_dir = self.root / "stub_mockllm_check"
        stub_dir.mkdir()
        (stub_dir / "mockllm.py").write_text("class MockLlmServer: pass\n")
        self.env["PYTHONPATH"] = str(stub_dir)

        # Default mock --check enforces env (missing env blocks) without requiring live_env.
        self.env.pop("ALWAYS_REQUIRED_ENV", None)
        self.env.pop("LIVE_ONLY_SECRET_ENV", None)
        missing_env = self.call("--case", "05_cli/full_flow", "--check")
        self.assertNotEqual(missing_env.returncode, 0)
        self.assertIn("BLOCKED env:ALWAYS_REQUIRED_ENV", missing_env.stderr)

        self.env["ALWAYS_REQUIRED_ENV"] = "present-always"
        mock_ok = self.call("--case", "05_cli/full_flow", "--check")
        self.assertEqual(mock_ok.returncode, 0, mock_ok.stdout + mock_ok.stderr)
        self.assertIn("Preflight PASS", mock_ok.stdout)

        # Explicit --model-mode live requires live_env and never prints its value.
        self.env["TALOS_LLM_DEEPSEEK_API_KEY"] = "live-key"
        live_check = self.call("--model-mode", "live", "--case", "05_cli/full_flow", "--check")
        self.assertNotEqual(live_check.returncode, 0)
        self.assertIn("BLOCKED env:LIVE_ONLY_SECRET_ENV", live_check.stderr)
        self.env["LIVE_ONLY_SECRET_ENV"] = "SUPER_SECRET_LIVE_ENV_TOKEN"
        live_ok = self.call("--model-mode", "live", "--case", "05_cli/full_flow", "--check")
        self.assertEqual(live_ok.returncode, 0, live_ok.stdout + live_ok.stderr)
        self.assertNotIn("SUPER_SECRET_LIVE_ENV_TOKEN", live_ok.stdout + live_ok.stderr)

    def test_live_fixture_only_and_mock_executions_never_bill_provider_prices(self):
        self.declare(self.scenarios / "18_existing", {"checks": [], "binaries": ["mockllm"]})
        self.write_usage_case(
            self.scenarios / "18_existing/one.sh",
            homes=("single",),
            extra_body=(
                'printf "ENV=%s|%s\\n" "${TALOS_LLM_DEEPSEEK_API_KEY:-UNSET}" '
                '"${TALOS_WEB_SEARCH_TAVILY_API_KEY:-UNSET}" > "${TALOS_E2E_DIR}/fixture_env"'
            ),
        )
        prices = self.root / "prices.json"
        prices.write_text(json.dumps({"fixture/model": {
            "currency": "CNY", "source": "test fixture", "as_of": "2026-01-01",
            "input": 2, "output": 5, "cache_read": 0.5, "cache_write": 2,
        }}))
        self.env["TALOS_LLM_DEEPSEEK_API_KEY"] = "SENTINEL_SHOULD_NOT_REACH_FIXTURE_ONLY"
        self.env["TALOS_WEB_SEARCH_TAVILY_API_KEY"] = "SENTINEL_SEARCH_KEY"
        res = self.call("--model-mode", "live", "--case", "18_existing/one", "--prices", str(prices))
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertEqual((self.root / "fixture_env").read_text().strip(), "ENV=UNSET|UNSET")
        report, = (self.root / "reports").glob("e2e_results_*.md")
        document = report.read_text()
        self.assertIn("| fixture-only |", document)
        self.assertNotIn("0.002400 CNY", document)
        self.assertIn("已观测估算费用 N/A", document)
        self.assertIn("输入 1000，输出 200 tokens", document)

        # Mock execution and legacy mock receipt without model_execution also never bill provider prices.
        sys.path.insert(0, str(E2E / "scripts"))
        try:
            import result_report
            run_id = report.stem.removeprefix("e2e_results_")
            run_json = self.root / "reports/runs" / run_id / "run.json"
            result_json = self.root / "reports/runs" / run_id / "cases/18_existing/one/result.json"
            run_data = json.loads(run_json.read_text())
            run_data["model_mode"] = "mock"
            run_json.write_text(json.dumps(run_data))
            rec = json.loads(result_json.read_text())
            for mode_value, expected_label in (("mock", "| mock |"), (None, "| unknown |")):
                if mode_value is None:
                    rec.pop("model_execution", None)
                else:
                    rec["model_execution"] = mode_value
                result_json.write_text(json.dumps(rec))
                result_report.finish(self.root / "reports", run_id, 0, "finished")
                rerendered = report.read_text()
                self.assertIn(expected_label, rerendered)
                self.assertNotIn("0.002400 CNY", rerendered)
        finally:
            sys.path.pop(0)

    def test_model_mode_selection_preflight_and_batch_incomplete_reporting(self):
        self.add_case("06_tools/free_case.sh")
        self.add_case("06_tools/live_only.sh")
        self.add_case("06_tools/pending.sh")
        self.add_case("06_tools/unregistered.sh")
        self.declare(
            self.scenarios / "06_tools",
            {"checks": ["model"]},
            {
                "free_case.sh": {"checks": []},
                "live_only.sh": {"model_mode": "live_only", "env": ["TALOS_LLM_DEEPSEEK_API_KEY"]},
                "unregistered.sh": {"model_mode": "mock"},
            },
        )
        # Invalid mode fails fast without execution.
        self.assertEqual(self.call("--model-mode", "invalid", "--check").returncode, 2)

        # Provider key or model_mode=live in .env never implicitly enables live mode.
        (self.root / "scripts/common.sh").write_text(
            (self.root / "scripts/common.sh").read_text()
            + '\nload_env() { touch "${TALOS_E2E_DIR}/env-loaded"; if [[ -f "${REPO_ROOT}/.env" ]]; then set -a; source "${REPO_ROOT}/.env"; set +a; fi; }\n'
        )
        (self.root.parent / ".env").write_text(
            "model_mode=live\nTALOS_E2E_MODEL_MODE=live\nTALOS_LLM_DEEPSEEK_API_KEY=dummy-key\n"
        )
        self.env["TALOS_LLM_DEEPSEEK_API_KEY"] = "dummy-key"
        for args in [("--case", "06_tools/pending", "--check"), ("--model-mode", "mock", "--case", "06_tools/pending", "--check")]:
            pending_check = self.call(*args)
            self.assertNotEqual(pending_check.returncode, 0)
            self.assertIn("model_mode=mock", pending_check.stderr)
            self.assertIn("BLOCKED model_mode:incomplete", pending_check.stderr)
        (self.root.parent / ".env").unlink()

        # Explicit live_only under mock fails with live guidance; missing handler rejected early.
        live_check = self.call("--case", "06_tools/live_only", "--check")
        self.assertNotEqual(live_check.returncode, 0)
        self.assertIn("BLOCKED model_mode:live_only", live_check.stderr)
        self.assertIn("--model-mode live", live_check.stderr)
        missing_handler = self.call("--case", "06_tools/unregistered", "--check")
        self.assertNotEqual(missing_handler.returncode, 0)
        self.assertIn("BLOCKED mock_handler:06_tools/unregistered.sh", missing_handler.stderr)

        # Explicit --model-mode live preserves real credential preflight.
        self.assertEqual(self.call("--model-mode", "live", "--case", "06_tools/pending", "--check").returncode, 0)
        self.env.pop("TALOS_LLM_DEEPSEEK_API_KEY", None)
        live_blocked = self.call("--model-mode", "live", "--case", "06_tools/pending", "--check")
        self.assertNotEqual(live_blocked.returncode, 0)
        self.assertIn("has_real_llm_key", live_blocked.stderr)

        # Batch --check reports INCOMPLETE and exits nonzero without a false green claim.
        (self.scenarios / "06_tools/unregistered.sh").unlink()
        self.declare(
            self.scenarios / "06_tools",
            {"checks": ["model"]},
            {
                "free_case.sh": {"checks": []},
                "live_only.sh": {"model_mode": "live_only", "env": ["TALOS_LLM_DEEPSEEK_API_KEY"]},
            },
        )
        batch_check = self.call("--group", "06_tools", "--check")
        self.assertNotEqual(batch_check.returncode, 0)
        self.assertIn("Preflight INCOMPLETE", batch_check.stdout)
        self.assertNotIn("Preflight PASS", batch_check.stdout)

        # Batch run executes eligible free_case, surfaces LIVE_ONLY & INCOMPLETE without running them,
        # and returns nonzero because of incomplete coverage.
        batch = self.call("--group", "06_tools")
        self.assertEqual(batch.returncode, 1, batch.stdout + batch.stderr)
        self.assertEqual((self.root / "executed").read_text().splitlines(), ["06_tools/free_case:06_tools"])
        report = (self.root / "reports/latest_report.md").read_text()
        self.assertIn("- 状态: LIVE_ONLY", report)
        self.assertIn("- 状态: INCOMPLETE", report)
        self.assertIn("- 通过: 1", report)

        # Once no incomplete cases remain, batch with free + live_only succeeds without running live_only.
        (self.scenarios / "06_tools/pending.sh").unlink()
        (self.root / "executed").unlink()
        clean_batch = self.call("--group", "06_tools")
        self.assertEqual(clean_batch.returncode, 0, clean_batch.stdout + clean_batch.stderr)
        self.assertEqual((self.root / "executed").read_text().splitlines(), ["06_tools/free_case:06_tools"])

    def test_mockllm_binary_derivation_for_default_live_and_mixed_groups(self):
        self.add_case("05_cli/full_flow.sh")
        self.add_case("05_cli/exec_unattended.sh")
        self.declare(
            self.scenarios / "05_cli",
            {"checks": ["model"], "binaries": ["cli"]},
            {
                "full_flow.sh": {"model_mode": "mock", "binaries": ["cli"]},
                "exec_unattended.sh": {"checks": [], "binaries": ["cli", "mockllm"]},
            },
        )
        # Default mock mode: migrated case derives mockllm.
        with patch.dict(os.environ, {}, clear=False):
            os.environ.pop("TALOS_E2E_MODEL_MODE", None)
            self.assertEqual(
                set(runner.requirements(self.scenarios, "05_cli/full_flow.sh")["binaries"]),
                {"cli", "mockllm"},
            )
        # Live mode: migrated case drops mockllm, while free case retains mockllm in mixed group.
        with patch.dict(os.environ, {"TALOS_E2E_MODEL_MODE": "live"}):
            self.assertEqual(
                runner.requirements(self.scenarios, "05_cli/full_flow.sh")["binaries"],
                ["cli"],
            )
            self.assertEqual(
                set(runner.requirements(self.scenarios, "05_cli/exec_unattended.sh")["binaries"]),
                {"cli", "mockllm"},
            )
        cmd = [sys.executable, str(self.root / "scripts/runner.py"), "binaries", str(self.scenarios)]
        live_env = dict(self.env, TALOS_E2E_MODEL_MODE="live")
        migrated_live = subprocess.run(cmd + ["05_cli/full_flow.sh"], env=live_env, capture_output=True, text=True, check=True)
        self.assertEqual(migrated_live.stdout.splitlines(), ["cli"])
        mixed_live = subprocess.run(
            cmd + ["05_cli/full_flow.sh", "05_cli/exec_unattended.sh"],
            env=live_env,
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertEqual(mixed_live.stdout.splitlines(), ["cli", "mockllm"])

        # Explicit invalid TALOS_E2E_MOCKLLM_BIN is rejected at --check without building.
        self.env["TALOS_E2E_MOCKLLM_BIN"] = str(self.root / "missing-mockllm")
        bad_bin = self.call("--case", "05_cli/full_flow", "--check")
        self.assertNotEqual(bad_bin.returncode, 0)
        self.assertIn("TALOS_E2E_MOCKLLM_BIN", bad_bin.stderr)
        self.assert_no_execution()

    def test_default_mock_isolates_free_case_env_while_live_preserves_caller_env(self):
        shutil.copy2(E2E / "scripts/common.sh", self.root / "scripts/scenario-common.sh")
        ext_cfg = self.root / "external.yaml"
        ext_cfg.write_text("gateway:\n  auth: true\n")
        ext_env = self.root / "external.env"
        ext_env.write_text(
            "TALOS_LLM_BASE_URL=http://198.51.100.99:9999/v1\n"
            "TALOS_LLM_OPENAI_API_KEY=SUPER_SECRET_SENTINEL_KEY\n"
            "TALOS_WEB_SEARCH_FIRECRAWL_API_KEY=SUPER_SECRET_SEARCH_KEY\n"
            "TALOS_CONFIG=/external/config.yaml\n"
        )
        own_cfg = self.root / "own-fixture.yaml"
        own_cfg.write_text(
            "gateway:\n  port: 8080\n  auth: true\nagent:\n  kernel:\n    plugins:\n      roots: []\n"
            "llm:\n  openai:\n    base_url: http://127.0.0.1:18982/v1\n"
        )
        case = self.scenarios / "18_existing/one.sh"
        case.write_text(
            f'''#!/bin/bash
set -euo pipefail
printf "INHERITED:%s|%s|%s|%s|%s|%s|%s\\n" "${{TALOS_HOME:-UNSET}}" "${{TALOS_CONFIG:-UNSET}}" "${{TALOS_LLM_BASE_URL:-UNSET}}" "${{TALOS_WEB_SEARCH_FIRECRAWL_API_KEY:-UNSET}}" "${{TALOS_TEST_CONFIG_TEMPLATE:-UNSET}}" "${{TALOS_TEST_ENV_TEMPLATE:-UNSET}}" "${{TALOS_E2E_PREFERRED_MODELS:-UNSET}}" > "${{TALOS_E2E_DIR}}/seen_env"
source "${{TALOS_E2E_DIR}}/scripts/scenario-common.sh"
export TALOS_TEST_CONFIG_TEMPLATE="{own_cfg}"
export TALOS_TEST_ENV_TEMPLATE="{ext_env}"
export TALOS_LLM_OPENAI_API_KEY="fixture-own-key"
prepare_talos_home
printf "OWN_KEY=%s\\n" "${{TALOS_LLM_OPENAI_API_KEY}}" >> "${{TALOS_E2E_DIR}}/seen_env"
grep -q "http://127.0.0.1:18982/v1" "${{TALOS_HOME}}/conf/talos.yaml"
if grep -Eq 'TALOS_LLM_|TALOS_WEB_SEARCH_|TALOS_CONFIG|SUPER_SECRET_SENTINEL_KEY|SUPER_SECRET_SEARCH_KEY' "${{TALOS_HOME}}/.env"; then exit 1; fi
'''
        )
        self.env.update(
            TALOS_HOME="/tmp/user-talos-home",
            TALOS_CONFIG=str(ext_cfg),
            TALOS_LLM_BASE_URL="http://198.51.100.99:9999/v1",
            TALOS_LLM_OPENAI_API_KEY="SUPER_SECRET_SENTINEL_KEY",
            TALOS_WEB_SEARCH_FIRECRAWL_API_KEY="SUPER_SECRET_SEARCH_KEY",
            TALOS_TEST_CONFIG_TEMPLATE=str(ext_cfg),
            TALOS_TEST_ENV_TEMPLATE=str(ext_env),
            TALOS_E2E_PREFERRED_MODELS="gpt-6.2-astra",
        )
        mock_run = self.call("--case", "18_existing/one")
        self.assertEqual(mock_run.returncode, 0, mock_run.stdout + mock_run.stderr)
        self.assertNotIn("SUPER_SECRET_SENTINEL_KEY", mock_run.stdout + mock_run.stderr)
        self.assertNotIn("SUPER_SECRET_SEARCH_KEY", mock_run.stdout + mock_run.stderr)
        seen = (self.root / "seen_env").read_text().splitlines()
        self.assertEqual(seen[0], "INHERITED:UNSET|UNSET|UNSET|UNSET|UNSET|UNSET|UNSET")
        self.assertEqual(seen[1], "OWN_KEY=fixture-own-key")

        # Explicit --model-mode live preserves caller's TALOS_HOME, search keys, and preferred models.
        live_case = self.scenarios / "18_existing/two.sh"
        live_case.write_text('#!/bin/bash\nprintf "%s|%s|%s" "${TALOS_HOME:-UNSET}" "${TALOS_E2E_PREFERRED_MODELS:-UNSET}" "${TALOS_WEB_SEARCH_FIRECRAWL_API_KEY:-UNSET}" > "${TALOS_E2E_DIR}/live_home"\n')
        live_run = self.call("--model-mode", "live", "--case", "18_existing/two")
        self.assertEqual(live_run.returncode, 0, live_run.stdout + live_run.stderr)
        self.assertEqual((self.root / "live_home").read_text(), "/tmp/user-talos-home|gpt-6.2-astra|SUPER_SECRET_SEARCH_KEY")

    def test_mock_fixture_exit_oserror_records_fail_without_leaking_payload(self):
        for exc_name in ("OSError", "InterruptedError"):
            with self.subTest(exc=exc_name):
                stub_dir = self.root / f"stub_mockllm_{exc_name}"
                stub_dir.mkdir()
                (stub_dir / "mockllm.py").write_text(
                    'class MockLlmServer:\n'
                    '    def __init__(self, handler): self.url = "http://127.0.0.1:1"\n'
                    '    def __enter__(self): return self\n'
                    f'    def __exit__(self, *args): raise {exc_name}("SENSITIVE_INTERNAL_PAYLOAD")\n'
                )
                res_root = self.root / f"res_root_{exc_name}"
                res_root.mkdir()
                result_file = self.root / f"fixture_exit_result_{exc_name}.json"
                env = dict(
                    self.env,
                    PYTHONPATH=str(stub_dir) + os.pathsep + str(self.root / "scripts"),
                    TALOS_E2E_RESOURCE_ROOT=str(res_root),
                    TALOS_E2E_CASE_ID="05_cli/full_flow",
                    TALOS_E2E_CASE_MODEL_MODE="mock",
                    TALOS_E2E_RUN_ID=f"fixture-exit-{exc_name}",
                )
                proc = subprocess.run(
                    [sys.executable, str(self.root / "scripts/case_run.py"), "/dev/null", str(result_file)],
                    env=env,
                    text=True,
                    capture_output=True,
                    timeout=15,
                )
                self.assertEqual(proc.returncode, 1)
                self.assertIn(f"Mock LLM fixture error: {exc_name}", proc.stderr)
                self.assertNotIn("SENSITIVE_INTERNAL_PAYLOAD", proc.stdout + proc.stderr)
                receipt = json.loads(result_file.read_text())
                self.assertEqual(receipt["status"], "FAIL")
                self.assertEqual(receipt["exit_code"], 1)

    def test_signal_during_mock_case_retains_cancelled_across_fixture_exit_error(self):
        stub_dir = self.root / "stub_sig_mockllm"
        stub_dir.mkdir()
        (stub_dir / "mockllm.py").write_text(
            'import os, signal\n'
            'class MockLlmServer:\n'
            '    def __init__(self, handler): self.url = "http://127.0.0.1:1"\n'
            '    def __enter__(self): return self\n'
            '    def __exit__(self, *args):\n'
            '        os.kill(os.getpid(), signal.SIGTERM)\n'
            '        raise OSError("teardown error after cancel")\n'
        )
        case = self.root / "sig_case.sh"
        case.write_text('#!/bin/bash\nkill -TERM "$PPID"\nsleep 5\n')
        res_root = self.root / "sig_res_root"
        res_root.mkdir()
        result_file = self.root / "sig_result.json"
        env = dict(
            self.env,
            PYTHONPATH=str(stub_dir) + os.pathsep + str(self.root / "scripts"),
            TALOS_E2E_RESOURCE_ROOT=str(res_root),
            TALOS_E2E_CASE_ID="05_cli/full_flow",
            TALOS_E2E_CASE_MODEL_MODE="mock",
            TALOS_E2E_RUN_ID="sig-teardown-test",
        )
        proc = subprocess.run(
            [sys.executable, str(self.root / "scripts/case_run.py"), str(case), str(result_file)],
            env=env,
            text=True,
            capture_output=True,
            timeout=15,
        )
        self.assertEqual(proc.returncode, 143)
        receipt = json.loads(result_file.read_text())
        self.assertEqual(receipt["status"], "CANCELLED")
        self.assertEqual(receipt["exit_code"], 143)

    def test_rerun_of_rejects_mismatched_and_legacy_model_modes_before_execution(self):
        failing = self.scenarios / "18_existing/one.sh"
        failing.write_text('#!/bin/bash\necho ran >> "${TALOS_E2E_DIR}/executed"\nexit 1\n')
        live_initial = self.call("--model-mode", "live", "--case", "18_existing/one")
        self.assertEqual(live_initial.returncode, 1)
        report, = (self.root / "reports").glob("e2e_results_*.md")
        initial_id = report.stem.removeprefix("e2e_results_")
        (self.root / "executed").unlink()

        # Default mock rerun against a live initial run is rejected before execution.
        mismatch = self.call("--case", "18_existing/one", "--rerun-of", initial_id)
        self.assertNotEqual(mismatch.returncode, 0)
        self.assertIn("model_mode mismatch", mismatch.stderr)
        self.assertIn("--model-mode live", mismatch.stderr)
        self.assertFalse((self.root / "executed").exists())

        # Legacy run.json without model_mode is treated as live and also rejected under mock.
        run_json_path = self.root / "reports/runs" / initial_id / "run.json"
        run_data = json.loads(run_json_path.read_text())
        run_data.pop("model_mode", None)
        run_json_path.write_text(json.dumps(run_data))
        legacy_mismatch = self.call("--case", "18_existing/one", "--rerun-of", initial_id)
        self.assertNotEqual(legacy_mismatch.returncode, 0)
        self.assertIn("model_mode mismatch", legacy_mismatch.stderr)
        self.assertFalse((self.root / "executed").exists())

        # Matching --model-mode live rerun is allowed.
        failing.write_text('#!/bin/bash\necho recovered >> "${TALOS_E2E_DIR}/executed"\nexit 0\n')
        compatible = self.call("--model-mode", "live", "--case", "18_existing/one", "--rerun-of", initial_id)
        self.assertEqual(compatible.returncode, 0, compatible.stdout + compatible.stderr)
        self.assertEqual((self.root / "executed").read_text().strip(), "recovered")

    def test_real_catalog_has_valid_dependencies_and_build_ownership(self):
        catalog = runner.discover(E2E / "scenarios")
        self.assertTrue(catalog)
        mock_cases = set()
        for case in catalog:
            with self.subTest(case=case):
                req = runner.requirements(E2E / "scenarios", case)
                if runner.case_model_classification(req) == "mock":
                    mock_cases.add(case.removesuffix(".sh"))
        sys.path.insert(0, str(E2E / "scripts"))
        try:
            import mock_handlers
            self.assertEqual(mock_cases, set(mock_handlers.HANDLERS))
        finally:
            sys.path.pop(0)
        command = [sys.executable, str(E2E / "scripts/runner.py"), "binaries", str(E2E / "scenarios")]
        smoke = subprocess.run(command + ["09_app_server/smoke_e2e.sh"], capture_output=True, text=True, check=True)
        self.assertEqual(smoke.stdout.splitlines(), ["app_server", "test_client"])
        cli = subprocess.run(command + ["06_tools/cli_bash.sh"], capture_output=True, text=True, check=True)
        self.assertEqual(cli.stdout.splitlines(), ["app_server", "cli", "mockllm"])
        cli_live = subprocess.run(
            command + ["06_tools/cli_bash.sh"],
            env={**os.environ, "TALOS_E2E_MODEL_MODE": "live"},
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertEqual(cli_live.stdout.splitlines(), ["app_server", "cli"])


if __name__ == "__main__":
    unittest.main()
