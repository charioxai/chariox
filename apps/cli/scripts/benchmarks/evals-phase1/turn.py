#!/usr/bin/env python3
"""MP-08 / MP-10 / MP-11: one real TUI -> disposable kernel -> official provider turn.

The runtime bundle and product-linked account are explicit inputs. This runner
never copies credentials, enrolls accounts or uses a provider SDK. Accounting
uses the shared kernel session accounting report at allocated local448 / peer91.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import pty
import re
import shutil
import shlex
import signal
import socket
import secrets
import struct
import subprocess
import tempfile
import termios
import time
import fcntl

from contract import safe_pid, completed_answer, quota_exhausted, admit_placement, leased_target, task_usage, session_usage_visible, provider_failure_class


def file_hash(path):
    with path.open("rb") as source:
        digest = hashlib.sha256()
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
        return digest.hexdigest()


def preflight(runtime_root, source_commit, kernel_sha256, local_protocol):
    root = Path(runtime_root)
    if not root.is_absolute() or not re.fullmatch(r'[0-9a-f]{40}', source_commit):
        raise ValueError('MP-11: absolute runtime and exact source commit required')
    if not re.fullmatch(r'[0-9a-f]{64}', kernel_sha256):
        raise ValueError('MP-11: exact kernel SHA256 required')
    kernel = root / 'bin/chariox-kernel'
    if not kernel.resolve().is_relative_to(root.resolve()):
        raise ValueError('MP-11: kernel artifact escapes bundle')
    if file_hash(kernel) != kernel_sha256:
        raise ValueError('MP-11: kernel artifact digest mismatch')
    actual = subprocess.check_output([str(kernel), '--print-local-daemon-protocol-version'], text=True).strip()
    if actual != str(local_protocol):
        raise ValueError('MP-11: kernel protocol mismatch')
    manifest = json.loads((root / 'eval-runtime.json').read_text())
    if manifest.get('source_commit') != source_commit or manifest.get('kernel_sha256') != kernel_sha256:
        raise ValueError('MP-11: runtime source provenance mismatch')
    # No unmanifested files (including credentials) may hitchhike in a bundle.
    actual_files = {str(p.relative_to(root)) for p in root.rglob('*') if p.is_file()}
    if actual_files != set(manifest['files']) | {'eval-runtime.json'}:
        raise ValueError('MP-11: unmanifested runtime bundle file')
    for p in root.rglob('*'):
        if p.is_symlink() and not p.resolve().is_relative_to(root.resolve()):
            raise ValueError('MP-11: runtime symlink escapes bundle')
    # Manifest hashes bind the real app entry and all shipped runtime files.
    for relative, digest in manifest['files'].items():
        p = root / relative
        if not p.resolve().is_relative_to(root.resolve()) or not p.is_file():
            raise ValueError('MP-11: runtime file escapes bundle')
        if file_hash(p) != digest:
            raise ValueError('MP-11: runtime file digest mismatch')
    required = ['bin/chariox-kernel', 'bin/bun', 'apps/cli/dist/index.js', 'packages/kernel-client/dist/ipc.js']
    if any(p not in manifest['files'] for p in required):
        raise ValueError('MP-11: incomplete real-client runtime manifest')
    return root


class Automation:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(30)
        self.socket.connect(str(path))
        self.file = self.socket.makefile('rb')
        self.sequence = 0

    def send(self, action, **fields):
        self.sequence += 1
        self.socket.sendall((json.dumps({'id': self.sequence, 'action': action, **fields}) + '\n').encode())
        response = json.loads(self.file.readline())
        if response.get('id') != self.sequence or not response.get('ok'):
            # Do not emit provider response bodies/errors into the harness output.
            raise RuntimeError('MP-08 / MP-10: TUI action rejected')
        return response.get('data')

    def close(self):
        self.file.close()
        self.socket.close()


def stop_owned(process):
    if process.poll() is None:
        safe_pid(process.pid)
        process.send_signal(signal.SIGTERM)
        try:
            process.wait(timeout=15)
        except subprocess.TimeoutExpired:
            # Positive child PID only. No process group or name-based signal.
            os.kill(safe_pid(process.pid), signal.SIGKILL)
            process.wait(timeout=5)


class DeadlineExceeded(TimeoutError):
    """MP-08 / MP-10: distinguish our turn deadline from transport timeouts."""


def wait_until(predicate, deadline, tick=None):
    while time.monotonic() < deadline:
        if tick:
            tick()
        value = predicate()
        if value:
            return value
        time.sleep(0.2)
    raise DeadlineExceeded('MP-08 / MP-10: runtime operation timed out')


def process_identity(pid):
    safe_pid(pid)
    try:
        fields = Path(f'/proc/{pid}/stat').read_text().rsplit(') ', 1)[1].split()
        return fields[19] if fields[0] != 'Z' else None
    except (OSError, IndexError):
        return None


def descendant_identities(pid):
    found = {}
    try:
        children = Path(f'/proc/{safe_pid(pid)}/task/{pid}/children').read_text().split()
    except OSError:
        return found
    for child in children:
        child = safe_pid(int(child))
        identity = process_identity(child)
        if identity is not None:
            found[child] = identity
            found.update(descendant_identities(child))
    return found


def signal_owned_descendant(pid, born, sig):
    safe_pid(pid)
    try:
        handle = os.pidfd_open(pid)
    except ProcessLookupError:
        return
    try:
        if process_identity(pid) == born:
            try:
                signal.pidfd_send_signal(handle, sig)
            except ProcessLookupError:
                pass
    finally:
        os.close(handle)


def resource_sample():
    fields = dict(line.split(':', 1) for line in Path('/proc/meminfo').read_text().splitlines())
    available = int(fields['MemAvailable'].split()[0]) * 1024
    disk = shutil.disk_usage('/').free
    if available < 9 * 1024**3 or disk < 10 * 1024**3:
        raise RuntimeError('MP-11: resource floor reached; settling only this run')
    return {'mem_available_bytes': available, 'root_free_bytes': disk}


def load_provider_ids(script_path=None):
    base = Path(script_path or __file__).resolve()
    candidates = [base.with_name('provider-registry.json')]
    if len(base.parents) > 5:
        candidates.append(base.parents[5] / 'fixtures/provider-registry.json')
    for candidate in candidates:
        if candidate.is_file():
            return {entry['id'] for entry in json.loads(candidate.read_text())['providers']}
    raise FileNotFoundError('provider-registry.json not found beside turn.py or in fixtures/')


def run(request, evidence):
    root = preflight(request['runtime_root'], request['source_commit'], request['kernel_sha256'], request['local_protocol'])
    placement = admit_placement(request)
    profile = request.get('profile_path')
    provider = request.get('provider', 'codex')
    provider_ids = load_provider_ids()
    if provider not in provider_ids:
        raise ValueError('MP-08 / MP-10: official provider harness required')
    resources_before = resource_sample()
    evidence.mkdir(mode=0o700, parents=True, exist_ok=False)
    state = Path(tempfile.mkdtemp(prefix='chariox-evals-'))
    (state / 'home').mkdir(mode=0o700)
    env = {k: os.environ[k] for k in ['PATH', 'LANG', 'LC_ALL'] if k in os.environ}
    env['PATH'] = str(root / 'bin') + ':' + env.get('PATH', '/usr/bin:/bin')
    env.update(HOME=str(state / 'home'), CHARIOX_HOME=str(state / 'kernel'),
               CHARIOX_LOG_DIR=str(state / 'logs'), CHARIOX_LOG_LEVEL='debug', TERM='xterm-256color',
               CHARIOX_PROVIDER_PROCESS_ORPHAN_TTL_MS=str(2**64 - 1))
    env['CHARIOX_EVALS_SAFE_STATUS_ERRORS'] = str(evidence / 'profile-status-error-classes.jsonl')
    reservations = []
    for key in (['CHARIOX_KERNEL_PORT', 'CHARIOX_MCP_PORT', 'CHARIOX_CODEX_PORT', 'CHARIOX_OPENCODE_PORT'] if placement == 'local' else []):
        s = socket.socket(); s.bind(('127.0.0.1', 0)); reservations.append(s)
        env[key] = str(s.getsockname()[1])
    endpoint = 'ws://127.0.0.1:' + env['CHARIOX_KERNEL_PORT'] if placement == 'local' else request['home_kernel_url']
    if placement == 'leased' and request.get('home_auth_file'):
        # Locator only; the real product client consumes its runtime access grant.
        env['CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE'] = request['home_auth_file']
    processes, connections, descriptors, captures = [], [], [], []
    descendants = {}
    start = time.monotonic()
    measurement = {'mp_items': ['MP-08', 'MP-10', 'MP-11'], 'source_commit': request['source_commit'],
                   'placement': placement, 'kernel_sha256': request['kernel_sha256'], 'status': 'failed', 'usage': None,
                   'runner_sha256': file_hash(Path(__file__)),
                   'resources_before': resources_before,
                   'usage_unavailable_reason': 'kernel has not reported complete counters'}

    kernel = None
    stage = 'launch'

    def screenshot(name):
        from terminal_screen import capture
        time.sleep(0.5)
        return capture(evidence / 'task.terminal.log', evidence / (name + '.png'))

    def tick():
        resource_sample()
        if kernel is not None and kernel.poll() is not None:
            raise RuntimeError('MP-08 / MP-10: owned kernel exited before task settlement')
        for process in processes:
            if process.poll() is None:
                descendants.update(descendant_identities(process.pid))

    def wait_owned(predicate, deadline):
        return wait_until(predicate, deadline, tick=tick)

    def launch_cli(extra, suffix):
        automation = state / (suffix + '.sock')
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 160, 0, 0))
        descriptors.append(master)
        capture = (evidence / (suffix + '.terminal.log')).open('wb'); captures.append(capture)
        transport = [] if '--relay-url' in extra else ['--kernel-url', endpoint]
        cli = subprocess.Popen([str(root / 'bin/bun'), str(root / 'apps/cli/dist/index.js'),
                                *transport, '--automation-socket', str(automation), *extra],
                               env=env, cwd=request['workspace'], stdin=slave, stdout=slave, stderr=slave)
        os.close(slave); processes.append(cli)
        # Drain the PTY continuously so real rendering cannot block the client.
        import threading
        def drain():
            try:
                while data := os.read(master, 65536):
                    capture.write(data); capture.flush()
            except OSError:
                pass
        thread = threading.Thread(target=drain, daemon=True); thread.start()
        wait_owned(lambda: automation.exists(), time.monotonic() + 30)
        connection = Automation(automation); connections.append(connection)
        connection.pty_master = master
        return connection

    try:
        for s in reservations: s.close()
        if placement == 'local':
            stage = 'kernel_start'
            if request.get('relay_binary'):
                relay_log = (evidence / 'relay.log').open('wb'); captures.append(relay_log)
                reservation = socket.socket(); reservation.bind(('127.0.0.1', 0))
                relay_port = reservation.getsockname()[1]; reservation.close()
                env['CHARIOX_RELAY_URL'] = f'ws://127.0.0.1:{relay_port}'
                env['CHARIOX_RELAY_TOKEN'] = secrets.token_urlsafe(32)
                relay_env = {**env, 'CHARIOX_RELAY_HOST':'127.0.0.1', 'CHARIOX_RELAY_PORT':str(relay_port)}
                relay = subprocess.Popen([request['relay_binary']], env=relay_env, stdout=relay_log, stderr=relay_log)
                processes.append(relay)
            kernel_log = (evidence / 'kernel.log').open('wb'); captures.append(kernel_log)
            kernel = subprocess.Popen([str(root / 'bin/chariox-kernel')], env=env,
                                      stdout=kernel_log, stderr=kernel_log)
            processes.append(kernel)
            stage = 'kernel_ready'
            ready_command = [str(root / 'bin/bun'), str(Path(__file__).with_name('product_status.mjs')), str(root), endpoint, 'Evals', provider, '--ready']
            def kernel_ready():
                result = subprocess.run(ready_command, env=env, capture_output=True, text=True, timeout=15)
                return result.returncode == 0
            wait_owned(kernel_ready, time.monotonic() + 90)
            stage = 'tui_ready'
            setup = launch_cli(['--detached'], 'setup')
            setup.send('wait_for', daemonDisconnected=False, timeoutMs=30000)
            stage = 'profile_link'
            setup.send('submit_prompt', prompt=f'/provider accounts link {provider} Evals {shlex.quote(profile)}')
            status_command = [str(root / 'bin/bun'), str(Path(__file__).with_name('product_status.mjs')), str(root), endpoint, 'Evals', provider]
            def status():
                result = subprocess.run(status_command, env=env, capture_output=True, text=True, timeout=30)
                return json.loads(result.stdout) if result.returncode == 0 else None
            from terminal_screen import capture
            time.sleep(1)
            capture(evidence / 'setup.terminal.log', evidence / '00-profile-link-requested.png')
            footer = json.dumps(setup.send('snapshot').get('footer'))
            classifications = ['already registered', 'must be owned', 'group or other', 'must be a directory', 'repositories and workspaces', 'managed kernels', 'No such file', 'Permission denied', 'invalid', 'credential', 'link account profile']
            (evidence / 'profile-link-error-classes.json').write_text(json.dumps([word for word in classifications if word.lower() in footer.lower()]))
            metadata = Path(profile).stat()
            (evidence / 'profile-directory-status.json').write_text(json.dumps({'exists':Path(profile).is_dir(),'uid':metadata.st_uid,'mode':oct(metadata.st_mode & 0o777)}))

            diagnostic = subprocess.run([*status_command, '--diagnostic'], env=env, capture_output=True, text=True, timeout=15)
            if diagnostic.returncode == 0:
                (evidence / 'profile-link-status.json').write_text(diagnostic.stdout)
            wait_owned(status, time.monotonic() + 45)
            subprocess.run([*status_command, '--refresh'], env=env, capture_output=True, text=True, timeout=60, check=True)
            account = wait_owned(status, time.monotonic() + 45)
            (evidence / 'account-status.json').write_text(json.dumps(account, indent=2))
            if account['auth_state'] != 'authenticated':
                raise RuntimeError('MP-08 / MP-10: linked account needs owner login')
            if quota_exhausted(account['meters'], int(time.time() * 1000)):
                measurement['status'] = 'quota_exhausted'
                raise RuntimeError('MP-08 / MP-10: proven rolling plan quota exhaustion')
            if request.get('profile_probe_only'):
                measurement.update(status='profile_admission_ready', profile_admission_ready=True)
                capture(evidence / 'setup.terminal.log', evidence / '00-profile-admission-ready.png')
                return measurement
            setup.send('exit')
            client = launch_cli(['--create-session', '--workspace', request['workspace'], '--worktree', request['workspace'], '--provider', provider,
                                 '--model', request['model'], '--effort', request.get('effort', 'low'), '--account-profile', account['profile_id']], 'local' if request.get('relay_binary') else 'task')
            snap = wait_owned(lambda: client.send('snapshot'), time.monotonic() + 30)
            snap = wait_owned(lambda: (s if (s := client.send('snapshot')).get('session', {}).get('agents') else None), time.monotonic() + 60)
            session_id = snap['session']['id']; agent_id = snap['session']['focusedAgentId']
            if request.get('relay_binary'):
                stage = 'relay_tui_attach'
                def relay_target():
                    response = subprocess.run([str(root / 'bin/bun'), str(Path(__file__).with_name('relay_target.mjs')),
                                               str(root), endpoint], env=env, capture_output=True, text=True, timeout=30)
                    return json.loads(response.stdout) if response.returncode == 0 else None
                target = wait_owned(relay_target, time.monotonic() + 30)
                client.send('exit')
                # Normal local/self-host shared-token transport. Runtime keys are
                # generated by the real CLI; no Cloud key-bound grant is forged.
                client = launch_cli(['--relay-url', env['CHARIOX_RELAY_URL'], '--relay-token-env', 'CHARIOX_RELAY_TOKEN',
                                     '--target-daemon-id', target['daemon_id'], '--session', session_id], 'task')
                snap = wait_owned(lambda: (s if (s := client.send('snapshot')).get('session', {}).get('id') == session_id else None), time.monotonic() + 60)
                measurement['transport'] = 'encrypted self-host relay TUI to home kernel'
        else:
            client = launch_cli(['--session', request['home_session_ref']], 'task')
            snap = wait_owned(lambda: (s if (s := client.send('snapshot')).get('session', {}).get('agents') else None), time.monotonic() + 60)
            target = leased_target(snap, request)
            client.send('submit_prompt', prompt='/agent focus ' + target['id'])
            snap = wait_owned(lambda: (s if (s := client.send('snapshot')).get('session', {}).get('focusedAgentId') == target['id'] else None), time.monotonic() + 30)
            session_id = snap['session']['id']; agent_id = target['id']
            measurement['worker_kernel_id'] = request['worker_kernel_id']
            measurement['worker_lifecycle_owner'] = 'coordinator'
        stage = 'prompt_submit'
        screenshot('01-ready')
        # Normal kernel-owned permission policy, scoped to this benchmark agent.
        client.send('submit_prompt', prompt='/agent permissions ' + agent_id + ' yolo')
        snap = client.send('snapshot')
        prior_prompt_ids = {e.get('promptId') for e in snap.get('transcript', {}).get('entries', []) if e.get('promptId')}
        prior_entry_ids = {e.get('id') for e in snap.get('transcript', {}).get('entries', [])}
        client.send('submit_prompt', prompt=request['instruction'])
        deadline = time.monotonic() + request.get('timeout_seconds', 1800)
        def submitted():
            s = client.send('snapshot')
            prompts = [e for e in s.get('transcript', {}).get('entries', []) if e.get('role') == 'user' and e.get('promptId') and e['promptId'] not in prior_prompt_ids]
            return prompts[-1]['promptId'] if prompts else None
        prompt_id = wait_owned(submitted, min(deadline, time.monotonic() + 60))
        measurement.update(session_id=session_id, agent_id=agent_id, prompt_id=prompt_id)
        def settled():
            s = client.send('snapshot')
            agent = next((a for a in s.get('session', {}).get('agents', []) if a.get('id') == agent_id), {})
            if agent.get('state') in {'Error', 'Failed'}:
                measurement['status'] = 'provider_failed'
                measurement['provider_failure_class'] = provider_failure_class(s.get('transcript',{}).get('entries',[]),prompt_id,prior_entry_ids)
                return {'answer': None, 'provider_failed': True}
            answer = completed_answer(s, session_id, agent_id, prompt_id)
            if answer is not None:
                safe_snapshot = {'session_id': session_id, 'agent_id': agent_id, 'prompt_id': prompt_id,
                                 'transcript': [e for e in s.get('transcript', {}).get('entries', []) if e.get('promptId') == prompt_id]}
                (evidence / 'final-snapshot.json').write_text(json.dumps(safe_snapshot, indent=2))
                return {'answer': answer}
            return None
        stage = 'provider_turn'
        try:
            final = wait_owned(settled, deadline)
        except DeadlineExceeded:
            # MP-08 / MP-10: ordinary user Ctrl+C stops this focused agent.
            # Keep the incomplete task for the official verifier; no retry.
            screenshot('02-deadline-before-stop')
            os.write(client.pty_master,b'\x03')
            def stopped():
                s=client.send('snapshot')
                a=next((a for a in s.get('session',{}).get('agents',[]) if a.get('id')==agent_id),{})
                return a.get('state') in {'Idle','Done','Error','Failed'}
            wait_owned(stopped,time.monotonic()+30)
            final={'answer':None,'provider_timed_out':True}
        screenshot('02-turn-completed')
        measurement.update(status='provider_timed_out' if final.get('provider_timed_out') else 'provider_failed' if final.get('provider_failed') else 'completed', answer=final['answer'], provider_turn_settled=True)
        failure_class = measurement.get('provider_failure_class')
        if failure_class == 'auth_unauthorized':
            measurement.update(status='provider_auth_failed',first_failing_seam='official provider unauthorized; coordinator action required')
        elif failure_class == 'quota_or_rate_limit':
            measurement.update(status='provider_quota_unconfirmed',first_failing_seam='official provider quota/rate limit')
            if placement == 'local':
                refreshed = subprocess.run([*status_command,'--refresh'],env=env,capture_output=True,text=True,timeout=60)
                account = status() if refreshed.returncode == 0 else None
                if account and quota_exhausted(account['meters'],int(time.time()*1000)):
                    (evidence/'account-status.json').write_text(json.dumps(account,indent=2))
                    measurement['status']='quota_exhausted'
        stage = 'usage_report'
        usage_command = [str(root / 'bin/bun'), str(Path(__file__).with_name('usage_status.mjs')), str(root), endpoint, session_id]
        usage_read = subprocess.run(usage_command, env=env, capture_output=True, text=True, timeout=30)
        report = None
        if usage_read.returncode == 0:
            report = json.loads(usage_read.stdout)
            (evidence / 'kernel-usage.json').write_text(json.dumps(report, indent=2))
            measurement['usage'] = task_usage(report, session_id, agent_id, prompt_id, request.get('task_descendant_bindings', ()))
            measurement['usage_unavailable_reason'] = (
                'selected task run accounting unavailable' if measurement['usage'] is None else None)
        client.send('submit_prompt', prompt='/session usage')
        screenshot('03-usage-report-collapsed')
        # Use the real TUI's user click handler to open its ordinary multiline
        # notice; do not treat hidden snapshot text as visible-screen evidence.
        snap = client.send('snapshot')
        view_actions = []
        for entry in snap.get('transcript', {}).get('entries', []):
            selected = any('Usage (provider-reported counters)' in str(entry.get(key, '')) for key in ['text', 'blobTitle', 'blobSummary'])
            view_actions.append({**{key: entry.get(key) for key in ['id', 'role', 'blobCollapsible', 'blobCollapsed']}, 'usageSelected': selected})
            if selected:
                client.send('toggle_blob', entryId=entry['id'], collapsed=False)
                client.send('toggle_blob', entryId=entry['id'], collapsed=False, agentId=agent_id)
        (evidence / 'usage-view-actions.json').write_text(json.dumps(view_actions, indent=2) + '\n')
        visible = screenshot('04-usage-report-expanded')
        usage = measurement['usage']
        measurement['tui_usage_visible'] = usage is not None and report is not None and session_usage_visible(report, visible)
        if measurement['status'] == 'completed' and request.get('numeric_accounting_required') and not measurement['tui_usage_visible']:
            measurement['status'] = 'accounting_projection_failed'
            measurement['first_failing_seam'] = 'real TUI usage projection'

        if measurement['status'] == 'completed' and request.get('accounting_required') and measurement['usage'] is None:
            measurement['status'] = 'accounting_unavailable'
        client.send('exit')
    except Exception as error:
        measurement['failure_kind'] = type(error).__name__
        measurement['first_failing_seam'] = stage
    finally:
        if kernel is not None:
            measurement['kernel_exit_code_before_cleanup'] = kernel.poll()
        if measurement.get('status') != 'completed' and (evidence / 'setup.terminal.log').exists():
            from terminal_screen import capture
            capture(evidence / 'setup.terminal.log', evidence / '00-setup-failed.png')
        for process in processes:
            if process.poll() is None:
                descendants.update(descendant_identities(process.pid))
        for connection in connections:
            connection.close()
        for process in reversed(processes):
            stop_owned(process)
        # Identity-bound signals to descendants observed under our own children.
        # Never signal a group, unrelated PID, PID 0/1/-1 or a reused PID.
        remaining = {pid: born for pid, born in descendants.items() if process_identity(pid) == born}
        for pid, born in remaining.items():
            if process_identity(pid) == born:
                signal_owned_descendant(pid, born, signal.SIGTERM)
        until = time.monotonic() + 5
        while remaining and time.monotonic() < until:
            remaining = {pid: born for pid, born in remaining.items() if process_identity(pid) == born}
            time.sleep(0.1)
        for pid, born in remaining.items():
            if process_identity(pid) == born:
                signal_owned_descendant(pid, born, signal.SIGKILL)
        for fd in descriptors:
            os.close(fd)
        for capture in captures:
            capture.close()
        # Preserve only this numeric allowlist from structured kernel logs;
        # arbitrary provider payloads, runtime grants and configuration stay out.
        official = []
        allowed = {'inputTokens', 'cachedInputTokens', 'outputTokens', 'reasoningOutputTokens', 'totalTokens'}
        for log in (state / 'logs').glob('*.ndjson'):
            for line in log.read_text(errors='replace').splitlines():
                try:
                    record = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if record.get('message') == 'official cumulative usage counters':
                    official.append({k: v for k, v in record.get('counters', {}).items()
                                     if k in allowed and type(v) is int and v >= 0})
        (evidence / 'official-counters.json').write_text(json.dumps(official, indent=2) + '\n')
        measurement['wall_time_seconds'] = time.monotonic() - start
        # Never delete a runtime directory containing a provider credential.
        protected = any(p.name in {'auth.json', '.credentials.json'} for p in state.rglob('*'))
        if protected:
            measurement['retained_state'] = str(state)
            measurement['cleanup_complete'] = False
        else:
            shutil.rmtree(state)
            measurement['cleanup_complete'] = not any(process_identity(pid) == born for pid, born in descendants.items())
    return measurement


def main():
    parser = argparse.ArgumentParser(description='MP-08 / MP-10 / MP-11: real Chariox task turn')
    parser.add_argument('--input', type=Path)
    parser.add_argument('--result', type=Path)
    parser.add_argument('--preflight', action='store_true')
    parser.add_argument('--runtime-root')
    parser.add_argument('--source-commit')
    parser.add_argument('--kernel-sha256')
    parser.add_argument('--local-protocol', type=int)
    args = parser.parse_args()
    if args.preflight:
        preflight(args.runtime_root, args.source_commit, args.kernel_sha256, args.local_protocol)
        return 0
    if not args.input or not args.result:
        parser.error('--input and --result required')
    request = json.loads(args.input.read_text())
    result = run(request, args.result.with_suffix('.evidence'))
    with args.result.open('x') as out:
        json.dump(result, out, indent=2); out.write('\n')
    return 0 if result['status'] == 'completed' and result['cleanup_complete'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
