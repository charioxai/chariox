"""MP-08/MP-10/MP-11: execute on the existing private Room desktop bus."""
import os
from pathlib import Path
import re
import stat
import sys
import time


def _valid_unix_dbus_address(address):
    if not isinstance(address, str) or not address.startswith('unix:') or len(address) > 480:
        return False
    if any(ord(ch) <= 0x20 or ord(ch) == 0x7f or ch == ';' for ch in address):
        return False
    params = {}
    for entry in address[len('unix:'):].split(','):
        if '=' not in entry:
            return False
        key, value = entry.split('=', 1)
        if not value or key in params:
            return False
        params[key] = value
    has_path = 'path' in params
    has_abstract = 'abstract' in params
    if has_path == has_abstract:
        return False
    allowed = {'path', 'abstract', 'guid'}
    if not set(params).issubset(allowed):
        return False
    if 'guid' in params and not re.fullmatch(r'[0-9a-fA-F]{32}', params['guid']):
        return False
    return True


def desktop_environment():
    private = os.environ.get('CHARIOX_SLICE_PRIVATE_ROOT')
    runtime = Path(private) / 'runtime' if private else Path(os.environ.get('CHARIOX_SLICE_ROOT', '/opt/chariox-slice')) / 'private'
    if not runtime.is_absolute():
        raise ValueError('private desktop binding required')
    dir_meta = runtime.lstat()
    if not stat.S_ISDIR(dir_meta.st_mode) or dir_meta.st_uid != os.getuid() or dir_meta.st_mode & 0o022:
        raise ValueError('private desktop binding required')
    fd = os.open(runtime / 'desktop-session-address', os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        metadata = os.fstat(fd)
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.getuid() or metadata.st_nlink != 1 or metadata.st_mode & 0o077 or metadata.st_size > 512:
            raise ValueError('private desktop binding required')
        raw = os.read(fd, 513)
        if len(raw) > 512:
            raise ValueError('invalid desktop binding')
        try:
            address = raw.decode('utf-8')
        except UnicodeDecodeError:
            raise ValueError('invalid desktop binding') from None
        if not _valid_unix_dbus_address(address):
            raise ValueError('invalid desktop binding')
    finally:
        os.close(fd)
    return {**os.environ, 'DBUS_SESSION_BUS_ADDRESS': address, 'NO_AT_BRIDGE': '0',
            'GTK_A11Y': 'always', 'ACCESSIBILITY_ENABLED': '1'}


if __name__ == '__main__':
    try:
        if len(sys.argv) < 2:
            raise ValueError('desktop command required')
        deadline = time.monotonic() + 5
        while True:
            try:
                environment = desktop_environment()
                break
            except FileNotFoundError:
                # Openbox publishes its bus during supervised desktop startup.
                if time.monotonic() >= deadline:
                    raise
                time.sleep(.05)
        os.execvpe(sys.argv[1], sys.argv[1:], environment)
    except Exception:
        # Never log command arguments, the bus address, or input contents.
        sys.stderr.write('MP-11: Room desktop environment unavailable\n')
        sys.exit(1)
