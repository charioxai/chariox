#!/usr/bin/env python3
"""Fixture tests for the kernel module graph scripts: python3 -m unittest scripts/kernel-crate-split/test_edges.py"""
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))


def write(root, rel, text):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, 'w', encoding='utf-8') as f:
        f.write(textwrap.dedent(text).lstrip())


def graph(kernel):
    """Run modgraph.py + edges.py on a fixture kernel dir; return the edge records."""
    out = tempfile.mkdtemp()
    subprocess.run([sys.executable, os.path.join(HERE, 'modgraph.py'), os.path.join(kernel, 'src'), os.path.join(out, 'm.json')], check=True, capture_output=True)
    subprocess.run([sys.executable, os.path.join(HERE, 'edges.py'), os.path.join(out, 'm.json'), os.path.join(out, 'e.json')], check=True, capture_output=True, cwd=kernel)
    with open(os.path.join(out, 'e.json'), encoding='utf-8') as f:
        return [(e['from'], e['path'], e['test']) for e in json.load(f)]


class Fixture(unittest.TestCase):
    def kernel(self, files):
        root = tempfile.mkdtemp()
        self.addCleanup(lambda: subprocess.run(['rm', '-rf', root]))
        write(root, 'Cargo.toml', '''
            [package]
            name = "chariox-kernel"
            [lib]
            name = "chariox_kernel"
            path = "src/lib.rs"
            ''')
        os.makedirs(os.path.join(root, 'src', 'bin'), exist_ok=True)
        for rel, text in files.items():
            write(root, rel, text)
        return root


class MixedFile(Fixture):
    def test_inline_test_module_references_are_test_edges(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod app;
                pub mod session;
                #[cfg(test)]
                pub(crate) mod test_support;
                ''',
            'src/app.rs': '''
                use crate::session::Session;

                pub fn run(_: Session) {}

                #[cfg(test)]
                mod tests {
                    use super::run;
                    use crate::test_support::TestTempDir;
                }
                ''',
            'src/session.rs': 'pub struct Session;\n',
            'src/test_support.rs': 'pub struct TestTempDir;\n',
        })
        edges = graph(k)
        self.assertIn(('app', 'session::Session', False), edges)
        self.assertIn(('app', 'test_support::TestTempDir', True), edges)
        self.assertNotIn(('app', 'test_support::TestTempDir', False), edges)
        # `super` inside the inline module is the file's own module, not its parent.
        self.assertIn(('app', 'app::run', True), edges)


class TwoCrates(Fixture):
    def test_a_workspace_crate_import_survives_a_module_move(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod runtime;
                pub use chariox_kernel_display::display_native;
                ''',
            'src/runtime.rs': '''
                pub(crate) use chariox_kernel_display::RASTER_SLOT_NAMES;
                ''',
            'src/kernel_display.rs': '''
                pub const RASTER_SLOT_NAMES: [&str; 1] = ["0"];
                pub mod display_native;
                ''',
            'src/display_native.rs': '''
                pub(crate) use crate::RASTER_SLOT_NAMES;
                ''',
            'display/Cargo.toml': '''
                [package]
                name = "chariox-kernel-display"
                [lib]
                name = "chariox_kernel_display"
                path = "../src/kernel_display.rs"
                ''',
        })
        edges = graph(k)
        # The kernel's use of the moved constant is still a production edge, now into the display crate.
        self.assertIn(('runtime', '@chariox_kernel_display::RASTER_SLOT_NAMES', False), edges)
        # Inside the display crate, `crate::` is that crate's root, not the kernel's.
        self.assertIn(('@chariox_kernel_display::display_native', '@chariox_kernel_display::RASTER_SLOT_NAMES', False), edges)
        self.assertIn(('', '@chariox_kernel_display::display_native', False), edges)


if __name__ == '__main__':
    unittest.main()
