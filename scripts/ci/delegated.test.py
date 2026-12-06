"""The delegated test run keeps the caller's test environment through sudo."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).with_name('delegated.sh')


class DelegatedEnvironment(unittest.TestCase):
    def test_values_survive_sudo_resetting_the_environment(self):
        with tempfile.TemporaryDirectory(prefix='delegated-') as directory:
            root = Path(directory)
            calls = root / 'systemd-run.args'
            toolchain = root / 'toolchain'
            toolchain.mkdir()
            fake_cargo = toolchain / 'cargo'
            fake_cargo.write_text('#!/bin/sh\nexit 0\n')
            fake_cargo.chmod(0o755)
            # sudo resets the environment, as its env_reset default does.
            (root / 'sudo').write_text(
                f'#!/bin/sh\nexec env -i PATH="{root}:/usr/bin:/bin" "$@"\n'
            )
            (root / 'systemd-run').write_text(
                f'#!/bin/sh\nprintf "%s\\n" "$@" > "{calls}"\n'
            )
            for fake in ('sudo', 'systemd-run'):
                (root / fake).chmod(0o755)
            environment = {
                'PATH': f'{toolchain}:{root}:/usr/bin:/bin',
                'HOME': '/home/tester',
                'CARGO_HOME': '/opt/cargo home',
                'RUST_MIN_STACK': '16777216',
                'UNRELATED': 'dropped',
            }
            subprocess.run(
                ['bash', str(SCRIPT), 'cargo', 'test'],
                env=environment,
                check=True,
            )
            arguments = calls.read_text().splitlines()
        self.assertIn('--setenv=CARGO_HOME=/opt/cargo home', arguments)
        self.assertIn('--setenv=RUST_MIN_STACK=16777216', arguments)
        self.assertIn('--setenv=HOME=/home/tester', arguments)
        self.assertFalse(any('UNRELATED' in argument for argument in arguments))
        self.assertEqual(arguments[-3:], ['--', str(fake_cargo), 'test'])


if __name__ == '__main__':
    unittest.main()
