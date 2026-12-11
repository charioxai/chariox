"""MP-08 / MP-10 / MP-11: Harbor adapter; Chariox remains the agent.

Requires a reviewed, installed Linux runtime bundle and a profile materialized
by the normal Chariox product path in the task environment. This adapter never
reads, uploads or copies a credential. No provider SDK is imported.
"""
import json
import shlex
import tempfile
from pathlib import Path
from uuid import uuid4

from signal_guard import install
install()

from harbor.agents.base import BaseAgent
from harbor.agents.options import AgentOptions
from pydantic import Field, field_validator
from typing import Literal

PROVIDER_REGISTRY_FIXTURE = Path(__file__).resolve().parents[5] / 'fixtures/provider-registry.json'
PROVIDER_IDS = tuple(
    entry['id']
    for entry in json.loads(PROVIDER_REGISTRY_FIXTURE.read_text())['providers']
)


class CharioxOptions(AgentOptions):
    runtime_root: str = '/opt/chariox'
    runtime_bundle: str | None = None
    profile_path: str | None = None
    relay_binary: str | None = None
    timeout_seconds: int = Field(default=1800, gt=0)
    placement: Literal['local', 'leased'] = 'local'
    home_kernel_url: str | None = None
    home_session_ref: str | None = None
    home_agent_id: str | None = None
    worker_kernel_id: str | None = None
    home_auth_file: str | None = None
    source_commit: str = Field(pattern=r'^[0-9a-f]{40}$')
    kernel_sha256: str = Field(pattern=r'^[0-9a-f]{64}$')
    local_protocol: int = Field(gt=0)
    provider: str = 'codex'
    profile_probe_only: bool = False

    @field_validator('provider')
    @classmethod
    def validate_provider(cls, value: str) -> str:
        if value not in PROVIDER_IDS:
            raise ValueError(f'provider must be one of {PROVIDER_IDS}')
        return value


class CharioxAgent(BaseAgent):
    options_model = CharioxOptions

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        if not self.model_name:
            raise ValueError('MP-08 / MP-10: exact official provider model required')
        for field in ['runtime_root', 'profile_path', 'source_commit', 'kernel_sha256', 'local_protocol', 'provider', 'runtime_bundle', 'placement', 'home_kernel_url', 'home_session_ref', 'home_agent_id', 'worker_kernel_id', 'home_auth_file', 'relay_binary', 'timeout_seconds', 'profile_probe_only']:
            setattr(self, field, getattr(self.options, field))
        from contract import admit_placement
        admit_placement(self.options.model_dump())
        self._runner_root = None
        self._workspace = None

    @staticmethod
    def name():
        return 'chariox'

    def version(self):
        return self.source_commit

    async def setup(self, environment):
        self._runner_root = str(self.environment_logs_dir / f'chariox-evals-{uuid4().hex}')
        if self.runtime_bundle:
            from turn import preflight
            bundle = preflight(self.runtime_bundle, self.source_commit, self.kernel_sha256, self.local_protocol)
            await environment.upload_dir(source_dir=bundle, target_dir=self.runtime_root)
        result = await environment.exec(command=f'mkdir -m 700 {shlex.quote(self._runner_root)}')
        if result.return_code != 0:
            raise RuntimeError('MP-11: task runner directory creation failed')
        if self.placement == 'local':
            # MP-11: official Harbor chmods writable mount roots 0777. Restore
            # this supplied Chariox-linked directory's required private mode;
            # do not read/copy credentials or alter files below it.
            permission_command = ['sh', '-c',
                'test -d "$1" && test "$(stat -c %u -- "$1")" = "$(id -u)" && '
                'chmod 700 -- "$1" && test "$(stat -c %a -- "$1")" = 700',
                'chariox-evals-private-profile', self.profile_path]
            private = await environment.exec(command=shlex.join(permission_command))
            (self.logs_dir / 'profile-permission-receipt.json').write_text(json.dumps({'mp_items':['MP-08','MP-10','MP-11'], 'operation':'restore supplied linked directory 0700 after Harbor writable-mount initialization', 'exit_code':private.return_code, 'credential_contents_accessed':False}))
            if private.return_code != 0:
                raise RuntimeError('MP-11: linked profile directory must retain private permissions')

        cwd = await environment.exec(command='pwd')
        if cwd.return_code != 0 or not cwd.stdout.strip().startswith('/'):
            raise RuntimeError('MP-08 / MP-10: task workspace unavailable')
        self._workspace = cwd.stdout.strip()
        for name in ['turn.py', 'contract.py', 'product_status.mjs', 'usage_status.mjs', 'terminal_screen.py', 'relay_target.mjs']:
            await environment.upload_file(source_path=Path(__file__).with_name(name),
                                          target_path=f'{self._runner_root}/{name}')
        await environment.upload_file(source_path=PROVIDER_REGISTRY_FIXTURE,
                                      target_path=f'{self._runner_root}/provider-registry.json')
        # Runner-only dependencies live outside the task workspace. Official
        # task files, test instructions and verifier remain untouched.
        venv_root = '/tmp/chariox-evals-python-' + uuid4().hex
        release = await environment.exec(command=shlex.join(['sh', '-c',
            'if test -r /etc/os-release; then . /etc/os-release; printf "%s" "${VERSION_CODENAME-}"; fi']))
        from task_dependencies import setup_command
        install = await environment.exec(command=shlex.join(['sh', '-c',
            setup_command(venv_root, release.stdout.strip())]))
        (self.logs_dir / 'dependency-setup.log').write_text((install.stdout or '') + (install.stderr or ''))
        if install.return_code != 0:
            raise RuntimeError('MP-08 / MP-10: task runner dependencies unavailable')
        self._python = venv_root + '/bin/python'

        command = [self._python, f'{self._runner_root}/turn.py', '--preflight',
                   '--runtime-root', self.runtime_root, '--source-commit', self.source_commit,
                   '--kernel-sha256', self.kernel_sha256, '--local-protocol', str(self.local_protocol)]
        result = await environment.exec(command=shlex.join(command))
        (self.logs_dir / 'runtime-preflight.log').write_text((result.stdout or '') + (result.stderr or ''))
        if result.return_code != 0:
            raise RuntimeError('MP-08 / MP-10: task runtime provenance preflight failed; no provider launched')

    async def run(self, instruction, environment, context):
        if not self._runner_root:
            raise RuntimeError('MP-08 / MP-10: setup required')
        input_path = f'{self._runner_root}/input.json'
        result_path = f'{self._runner_root}/result.json'
        request = {'instruction': instruction, 'provider': self.provider,
                   'profile_probe_only': self.profile_probe_only,
                   'model': self.model_name, 'profile_path': self.profile_path,
                   'workspace': self._workspace, 'runtime_root': self.runtime_root,
                   'source_commit': self.source_commit, 'kernel_sha256': self.kernel_sha256,
                   'local_protocol': int(self.local_protocol), 'placement': self.placement,
                   'relay_binary': self.relay_binary, 'timeout_seconds': self.timeout_seconds, 'numeric_accounting_required': True,
                   **{key: getattr(self, key) for key in ['home_kernel_url', 'home_session_ref', 'home_agent_id', 'worker_kernel_id', 'home_auth_file']}}
        # Local temporary files contain task instructions only, never profiles.
        with tempfile.TemporaryDirectory(prefix='chariox-evals-input-') as scratch:
            source = Path(scratch) / 'input.json'
            source.write_text(json.dumps(request))
            await environment.upload_file(source_path=source, target_path=input_path)
            result = await environment.exec(command=shlex.join([
                self._python, f'{self._runner_root}/turn.py', '--input', input_path,
                '--result', result_path]))
            local_result = Path(scratch) / 'result.json'
            await environment.download_file(source_path=result_path, target_path=local_result)
            measurement = json.loads(local_result.read_text())
        context.metadata = {'chariox': measurement, 'mp_items': ['MP-08', 'MP-10', 'MP-11']}
        # Preserve unavailable counts as null. Do not invent a zero-cost baseline.
        usage = measurement.get('usage')
        if usage is not None:
            from contract import admit_token_usage
            usage = admit_token_usage(usage, measurement['session_id'])
            context.n_input_tokens = usage['input_tokens']
            context.n_cache_tokens = usage['cached_input_tokens']
            context.n_output_tokens = usage['output_tokens']
        from contract import settled_measurement
        if result.return_code not in {0,1} or not settled_measurement(measurement):
            raise RuntimeError('MP-08 / MP-10: Chariox task did not settle; retain failed task in campaign ledger')
