"""MP-08 / MP-10 / MP-11: artifact and process admission, without provider execution."""
import asyncio
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

from turn import preflight, signal_owned_descendant


def _load_harbor_agent_module():
    stub_modules = {}
    if 'harbor' not in sys.modules:
        harbor = types.ModuleType('harbor')
        agents = types.ModuleType('harbor.agents')
        base = types.ModuleType('harbor.agents.base')
        options = types.ModuleType('harbor.agents.options')

        class BaseAgent:
            def __init__(self, logs_dir, model_name=None, **kwargs):
                self.logs_dir = Path(logs_dir)
                self.environment_logs_dir = Path('/tmp/env-logs')
                self.model_name = model_name
                self.options = types.SimpleNamespace(
                    model_dump=lambda: dict(kwargs),
                    **kwargs,
                )

        class AgentOptions:
            pass

        base.BaseAgent = BaseAgent
        options.AgentOptions = AgentOptions
        stub_modules.update({
            'harbor': harbor,
            'harbor.agents': agents,
            'harbor.agents.base': base,
            'harbor.agents.options': options,
        })
    if 'pydantic' not in sys.modules:
        pydantic = types.ModuleType('pydantic')
        pydantic.Field = lambda default=None, **kwargs: default
        pydantic.field_validator = lambda *args, **kwargs: (lambda fn: fn)
        stub_modules['pydantic'] = pydantic
    with patch.dict(sys.modules, stub_modules):
        spec = importlib.util.spec_from_file_location(
            'harbor_agent_under_test',
            Path(__file__).with_name('harbor_agent.py'),
        )
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        return mod


class PreflightTests(unittest.TestCase):
    def test_digest_mismatch_stops_before_executing_artifact(self):
        with tempfile.TemporaryDirectory(prefix='chariox-evals-test-') as tmp:
            root = Path(tmp); (root / 'bin').mkdir()
            (root / 'bin/chariox-kernel').write_bytes(b'not an executable')
            with patch('turn.subprocess.check_output') as execute:
                with self.assertRaises(ValueError):
                    preflight(root, 'a' * 40, 'b' * 64, 435)
                execute.assert_not_called()

    def test_client_entry_must_be_in_hashed_bundle(self):
        with tempfile.TemporaryDirectory(prefix='chariox-evals-test-') as tmp:
            root = Path(tmp); (root / 'bin').mkdir()
            data = b'fixture kernel'; (root / 'bin/chariox-kernel').write_bytes(data)
            digest = hashlib.sha256(data).hexdigest()
            (root / 'eval-runtime.json').write_text(json.dumps({'source_commit': 'a' * 40,
                                                             'kernel_sha256': digest, 'files': {'bin/chariox-kernel': digest}}))
            with patch('turn.subprocess.check_output', return_value='435\n'):
                with self.assertRaisesRegex(ValueError, 'incomplete real-client runtime manifest'):
                    preflight(root, 'a' * 40, digest, 435)

    def test_pid_guard_precedes_any_signal_or_pidfd(self):
        for pid in [0, 1, -1, None, float('nan')]:
            with patch('turn.os.pidfd_open') as open_pidfd:
                with self.assertRaises(ValueError):
                    signal_owned_descendant(pid, 'birth', 15)
                open_pidfd.assert_not_called()

    def test_reused_process_identity_receives_no_signal(self):
        with patch('turn.os.pidfd_open', return_value=99), patch('turn.os.close') as close:
            with patch('turn.process_identity', return_value='new'), patch('turn.signal.pidfd_send_signal') as send:
                signal_owned_descendant(22, 'old', 15)
                send.assert_not_called(); close.assert_called_once_with(99)

    def test_turn_loads_uploaded_sibling_provider_registry_outside_repo(self):
        here = Path(__file__).resolve()
        fixture = here.parents[5] / 'fixtures/provider-registry.json'
        with tempfile.TemporaryDirectory(prefix='chariox-runner-') as tmp:
            runner_dir = Path(tmp)
            copied_turn = runner_dir / 'turn.py'
            shutil.copy2(here.with_name('turn.py'), copied_turn)
            shutil.copy2(here.with_name('contract.py'), runner_dir / 'contract.py')
            shutil.copy2(fixture, runner_dir / 'provider-registry.json')
            spec = importlib.util.spec_from_file_location('copied_turn_mod', copied_turn)
            mod = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(mod)
            provider_ids = mod.load_provider_ids()
            self.assertIn('codex', provider_ids)
            self.assertIn('antigravity', provider_ids)

    def test_harbor_setup_uploads_provider_registry_fixture(self):
        uploads = []

        class FakeResult:
            def __init__(self, return_code=0, stdout='', stderr=''):
                self.return_code = return_code
                self.stdout = stdout
                self.stderr = stderr

        class FakeEnv:
            async def exec(self, command):
                if command == 'pwd':
                    return FakeResult(0, '/workspace\n')
                return FakeResult(0, '')

            async def upload_file(self, source_path, target_path):
                uploads.append((Path(source_path), target_path))

        harbor_agent = _load_harbor_agent_module()
        with tempfile.TemporaryDirectory(prefix='chariox-harbor-test-') as tmp:
            agent = harbor_agent.CharioxAgent(
                logs_dir=Path(tmp),
                model_name='gpt-5.4',
                runtime_root='/opt/runtime',
                profile_path=None,
                source_commit='a' * 40,
                kernel_sha256='b' * 64,
                local_protocol=435,
                provider='codex',
                runtime_bundle=None,
                placement='leased',
                home_kernel_url='ws://127.0.0.1:44120/kernel',
                home_session_ref='sess-1',
                home_agent_id='agent-1',
                worker_kernel_id='worker-1',
                home_auth_file='/tmp/auth',
                relay_binary=None,
                timeout_seconds=1800,
                profile_probe_only=False,
            )
            asyncio.run(agent.setup(FakeEnv()))
        uploaded_names = [Path(target).name for _, target in uploads]
        self.assertIn('provider-registry.json', uploaded_names)
        reg_sources = [src for src, target in uploads if Path(target).name == 'provider-registry.json']
        self.assertTrue(reg_sources[0].is_file())


if __name__ == '__main__':
    unittest.main()
