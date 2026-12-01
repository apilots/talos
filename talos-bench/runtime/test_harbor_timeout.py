"""Exercise Harbor-style cancellation against real Linux task processes."""

import asyncio
import json
import os
from pathlib import Path
import shutil
import signal
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import uuid

from harbor_talos import TalosAgent
from payload import cancel_command, command


CLI = r'''import json, os
from pathlib import Path
import subprocess, sys, time
logs = Path(sys.argv[sys.argv.index('--events') + 1]).parent
logs.joinpath('talos-events.jsonl').write_text(json.dumps({
    'identity': {'sessionId': 'session', 'turnId': 'turn'}, 'sequence': 1,
    'payload': {'type': 'metricsUpdated', 'data': {'usage': {
        'input_tokens': 100, 'output_tokens': 10, 'total_tokens': 110,
        'cache_read_input_tokens': 0}}}}) + '\n')
if sys.argv[-1] == 'normal':
    print('completed')
    raise SystemExit(0)
worker = subprocess.Popen([sys.executable, '-c',
    "import os,signal,sys,time;from pathlib import Path;"
    "signal.signal(signal.SIGTERM,signal.SIG_IGN);os.setsid();"
    "Path(sys.argv[1]).write_text(str(os.getpid()));time.sleep(120)", str(logs / 'worker.pid')])
launcher = os.fork()
if launcher == 0:
    os.setsid()
    if os.fork():
        os._exit(0)
    orphan = logs / 'orphan.pid'
    orphan.with_suffix('.tmp').write_text(str(os.getpid()))
    orphan.with_suffix('.tmp').replace(orphan)
    time.sleep(120)
    os._exit(0)
os.waitpid(launcher, 0)
while not (logs / 'orphan.pid').exists() or not (logs / 'worker.pid').exists():
    time.sleep(.01)
ready = logs / 'ready.json'
ready.with_suffix('.tmp').write_text(json.dumps({
    'runner': os.getppid(), 'cli': os.getpid(), 'worker': worker.pid,
    'orphan': int((logs / 'orphan.pid').read_text())}))
ready.with_suffix('.tmp').replace(ready)
while True:
    if (logs / 'complete').exists():
        raise SystemExit(0)
    logs.joinpath('activity').write_text(str(time.time_ns()))
    time.sleep(.01)
'''


class ShellEnvironment:
    """Match Docker exec cancellation: cancel the wait, not the remote workload."""

    def __init__(self, workspace):
        self.workspace = workspace
        self.processes = []

    async def exec(self, command, **kwargs):
        process = await asyncio.create_subprocess_exec(
            'bash', '-c', command, cwd=self.workspace,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
        self.processes.append(process)
        stdout, stderr = await process.communicate()
        return SimpleNamespace(return_code=process.returncode, stdout=stdout.decode(), stderr=stderr.decode())


@unittest.skipUnless(sys.platform == 'linux', 'Linux /proc task-process acceptance')
class HarborCancellationTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.temporary = TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.product = self.root / 'product'
        (self.product / 'bin').mkdir(parents=True)
        (self.product / 'bin/talos').symlink_to(sys.executable)
        shutil.copyfile(Path(__file__).with_name('run_talos.py'), self.product / 'run_talos.py')
        self.fixture = self.root / 'bench_fixture.py'
        self.fixture.write_text("from contextlib import nullcontext\n"
                               "def model_config():\n"
                               " return nullcontext({'provider':'fixture','model':'fixture',"
                               "'fixture':{'models':[{'id':'fixture'}]}})\n")
        shutil.copyfile(self.fixture, self.product / 'bench_fixture.py')
        (self.root / 'exec').write_text(CLI)
        self.environment = ShellEnvironment(self.root)
        self.remote = patch('payload.REMOTE', str(self.product))
        self.remote.start()
        self.tasks = []

    async def asyncTearDown(self):
        # Keep even a deliberately failing pre-fix regression from leaking work.
        for ready in self.root.glob('*/ready.json'):
            for pid in json.loads(ready.read_text()).values():
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        for task in self.tasks:
            if not task.done():
                task.cancel()
        await asyncio.gather(*self.tasks, return_exceptions=True)
        for process in self.environment.processes:
            if process.returncode is None:
                process.kill()
            await process.communicate()
        self.remote.stop()
        self.temporary.cleanup()

    def agent(self, logs):
        agent = TalosAgent(product=self.product, fixture_file=self.fixture, logs_dir=logs, include_content=True)
        agent.environment_logs_dir = logs
        return agent

    async def ready(self, logs):
        async with asyncio.timeout(5):
            while not (logs / 'ready.json').exists():
                await asyncio.sleep(.01)
        return json.loads((logs / 'ready.json').read_text())

    def live(self, pid):
        path = Path(f'/proc/{pid}/stat')
        return path.exists() and path.read_text().rsplit(')', 1)[1].split()[0] != 'Z'

    async def test_timeout_stops_tools_before_verification_and_preserves_other_run(self):
        logs, other = self.root / 'timed-out', self.root / 'other'
        other_task = asyncio.create_task(self.agent(other).run('work', self.environment, SimpleNamespace()))
        self.tasks.append(other_task)
        other_pids = await self.ready(other)
        task = asyncio.create_task(asyncio.wait_for(
            self.agent(logs).run('work', self.environment, SimpleNamespace()), timeout=2))
        self.tasks.append(task)
        pids = await self.ready(logs)
        with self.assertRaises(TimeoutError):
            await task
        self.assertFalse(any(self.live(pid) for pid in pids.values()), 'Timed-out task still computes during verification')
        self.assertTrue(all(self.live(pid) for pid in other_pids.values()))
        activity = (logs / 'activity').read_bytes()
        await asyncio.sleep(.05)
        self.assertEqual((logs / 'activity').read_bytes(), activity)
        context = SimpleNamespace()
        self.agent(logs).populate_context_post_run(context)
        self.assertEqual(context.n_input_tokens, 100)

    async def test_cancellation_before_remote_start_prevents_late_model_execution(self):
        run_id, logs = uuid.uuid4().hex, self.root / 'late'
        result = await self.environment.exec(cancel_command(logs, run_id))
        self.assertEqual(result.return_code, 0)
        result = await self.environment.exec(command(logs, 'fixture', 'work', include_content=True, run_id=run_id))
        self.assertEqual(result.return_code, 130)
        self.assertFalse((logs / 'ready.json').exists())

    async def test_runner_exit_before_stop_cannot_leave_detached_children(self):
        logs = self.root / 'exit-during-timeout'

        class DelayedStop(ShellEnvironment):
            async def exec(self, command, **kwargs):
                if '--stop' in command:
                    (logs / 'complete').touch()
                    async with asyncio.timeout(5):
                        self.runner_exit = await self.processes[0].wait()
                return await super().exec(command, **kwargs)

        self.environment = DelayedStop(self.root)
        task = asyncio.create_task(self.agent(logs).run('work', self.environment, SimpleNamespace()))
        self.tasks.append(task)
        pids = await self.ready(logs)
        with self.assertRaises(TimeoutError):
            await asyncio.wait_for(task, timeout=0)
        self.assertEqual(self.environment.runner_exit, 0)
        self.assertFalse(any(self.live(pid) for pid in pids.values()))

    async def test_normal_completion_preserves_exit_and_has_no_cancellation(self):
        logs = self.root / 'normal'
        await self.agent(logs).run('normal', self.environment, SimpleNamespace())
        self.assertEqual(json.loads((logs / 'talos-run.json').read_text())['exit_code'], 0)
        self.assertFalse((logs / 'cancellation.json').exists())

    async def test_owner_cleanup_failure_is_not_a_gradable_agent_exit(self):
        runner = self.product / 'run_talos.py'
        source = runner.read_text()
        runner.write_text(source.replace(
            'if __name__ == "__main__":',
            '''original_stop = stop_processes
def stop_processes(roots, *, owner=None):
    if owner is not None:
        raise PermissionError("fixture cleanup denied")
    return original_stop(roots)
if __name__ == "__main__":''',
        ))
        logs = self.root / 'owner-cleanup-failed'
        with self.assertRaisesRegex(RuntimeError, 'clean up.*before verification') as error:
            await self.agent(logs).run('normal', self.environment, SimpleNamespace())
        self.assertIs(type(error.exception), RuntimeError)
        markers = list(logs.glob('.cleanup-failed-*'))
        self.assertEqual(len(markers), 1)
        run_id = markers[0].name.removeprefix('.cleanup-failed-')
        result = await self.environment.exec(cancel_command(logs, run_id))
        self.assertNotEqual(result.return_code, 0)
        self.assertFalse((logs / 'cancellation.json').exists())

    async def test_cleanup_failure_aborts_instead_of_entering_verification(self):
        entered = asyncio.Event()

        class FailedCleanup:
            async def exec(self, command, **kwargs):
                if '--stop' in command:
                    raise OSError('task environment unavailable')
                entered.set()
                await asyncio.Event().wait()

        task = asyncio.create_task(self.agent(self.root / 'failed').run('work', FailedCleanup(), SimpleNamespace()))
        self.tasks.append(task)
        await entered.wait()
        task.cancel()
        with self.assertRaisesRegex(RuntimeError, 'stop.*before verification'):
            await task


if __name__ == '__main__':
    unittest.main()
