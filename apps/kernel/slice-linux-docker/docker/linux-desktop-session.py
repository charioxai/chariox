"""MP-08 / MP-11: retain detached GUI children inside an owned process tree."""
import ctypes
import os
from pathlib import Path
import signal
import subprocess
import sys
import time


def valid_pid(pid):
    return type(pid) is int and 1 < pid <= 2147483647


def identity(pid):
    if not valid_pid(pid):
        return None
    try:
        # A process name may hold bytes that are not UTF-8; it is not used here.
        fields = Path('/proc/'+str(pid)+'/stat').read_text(encoding='utf-8', errors='replace').rsplit(') ', 1)[1].split()
        return {'pid': pid, 'parent': int(fields[1]), 'started': fields[19]}
    except (OSError, ValueError, IndexError):
        return None


def signal_child(item, value):
    if not isinstance(item, dict) or not valid_pid(item.get('pid')):
        raise ValueError('invalid owned child PID')
    current = identity(item['pid'])
    if not current or current['parent'] != os.getpid() or current['started'] != item.get('started'):
        return False
    try:
        os.kill(item['pid'], value)
    except ProcessLookupError:
        return False
    return True


def children():
    try:
        values = Path('/proc/self/task/'+str(os.getpid())+'/children').read_text().split()
    except OSError:
        return []
    result = []
    for value in values:
        try:
            pid = int(value)
        except ValueError:
            continue
        item = identity(pid)
        if item and item['parent'] == os.getpid():
            result.append(item)
    return result


report_ends = False


def report_end(pid, exit_code):
    # Whoever started this supervisor knows its browser by PID. It hears of the end here, at once,
    # also while other children live on or hold the browser's pipes open.
    signal_name = ''
    if exit_code < 0:
        try:
            signal_name = f'signal={signal.Signals(-exit_code).name} '
        except ValueError:
            signal_name = f'signal=SIG{-exit_code} '
    # The leading newline ends whatever the browser left unfinished on the same stream.
    line = f'\nCHARIOX-BROWSER-ENDED pid={pid} {signal_name}code={exit_code if exit_code >= 0 else 128 - exit_code}\n'
    try:
        os.write(2, line.encode())
    except OSError:
        pass


def reap(main_pid=None):
    code = None
    adopted_error = None
    while True:
        try:
            pid, status = os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            break
        if not pid:
            break
        exit_code = os.waitstatus_to_exitcode(status)
        if report_ends:
            report_end(pid, exit_code)
        if pid == main_pid:
            code = exit_code
        elif exit_code != 0:
            adopted_error = exit_code
    return code, adopted_error


def run(command):
    global report_ends
    stopping = False

    def stop(_signal, _frame):
        nonlocal stopping
        stopping = True

    for value in [signal.SIGTERM, signal.SIGINT]:
        signal.signal(value, stop)
    signal.signal(signal.SIGCHLD, signal.SIG_DFL)  # An inherited 'ignore' would hide the children's ends.
    parent = os.getppid()
    libc = ctypes.CDLL(None, use_errno=True)
    libc.prctl.argtypes = [ctypes.c_int] + [ctypes.c_ulong] * 4
    for option, value in [(36, 1), (1, signal.SIGTERM)]:  # CHILD_SUBREAPER / PDEATHSIG
        if libc.prctl(option, value, 0, 0, 0):
            raise OSError(ctypes.get_errno())
    if os.getppid() != parent:
        return 128 + signal.SIGTERM
    # Forward only the existing readiness/CDP pipes; never inherit arbitrary FDs.
    report_exit = report_ends = os.environ.pop('CHARIOX_SUPERVISOR_REPORT_EXIT', None) == '1'
    descriptors = []
    for fd in [3, 4]:
        try:
            os.fstat(fd)
            descriptors.append(fd)
        except OSError:
            pass
    child = subprocess.Popen(command, pass_fds=descriptors)
    for fd in descriptors:
        os.close(fd)
    # From here on these signals stay pending until sigwait takes them, so one that
    # comes between looking at the children and going to sleep is not lost. The child
    # is already started and does not inherit this.
    wakes = {signal.SIGCHLD, signal.SIGTERM, signal.SIGINT}
    signal.pthread_sigmask(signal.SIG_BLOCK, wakes)
    code = None
    adopted_error = None
    try:
        while not stopping:
            ended, adopted = reap(child.pid)
            if ended is not None:
                code = ended
            # Only attribute adopted-child failures after a clean (code=0) Exec launcher handoff;
            # transient helper exits while the main process is still running must not override a later clean exit.
            if code == 0 and adopted is not None:
                adopted_error = adopted
            # A successful Exec launcher may hand its GUI to adopted children.
            # Keep owning them until they exit or this supervisor is cancelled.
            if code is not None and (code != 0 or not children()):
                break
            if signal.sigwait(wakes) != signal.SIGCHLD:
                stopping = True
        if report_exit and not stopping and code is not None:
            report_code = code if code != 0 else (adopted_error if adopted_error is not None else code)
            if report_code < 0:
                try:
                    sig_name = signal.Signals(-report_code).name
                except ValueError:
                    sig_name = f'SIG{-report_code}'
                sys.stderr.write(f'CHARIOX-BROWSER-EXIT signal={sig_name} code={128 - report_code}\n')
            else:
                sys.stderr.write(f'CHARIOX-BROWSER-EXIT code={report_code}\n')
            sys.stderr.flush()
    finally:
        report_ends = False
        deadline = time.monotonic() + 1
        while children():
            value = signal.SIGTERM if time.monotonic() < deadline else signal.SIGKILL
            for item in children():
                signal_child(item, value)
            reap(child.pid)
            time.sleep(.02)
    final_code = code if code is not None and code != 0 else (adopted_error if adopted_error is not None else code)
    child.returncode = final_code if final_code is not None else -signal.SIGTERM
    return final_code if final_code is not None and final_code >= 0 else 128 - child.returncode


if __name__ == '__main__':
    try:
        sys.exit(run(sys.argv[1:]))
    except Exception as error:
        print('MP-08 / MP-11: desktop supervision '+type(error).__name__, file=sys.stderr)
        sys.exit(1)
