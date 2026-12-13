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
_SCANNER_DIR = None
_SCANNER_BIN = None


def setUpModule():
    """Build the Rust `syn` edge scanner once for the whole test suite."""
    global _SCANNER_DIR, _SCANNER_BIN
    if os.environ.get('CHARIOX_EDGES_BIN'):
        _SCANNER_BIN = os.environ['CHARIOX_EDGES_BIN']
        return
    sys.path.insert(0, HERE)
    import edges as edges_mod
    _SCANNER_DIR = tempfile.TemporaryDirectory(prefix='chariox-syn-edges-test-')
    _SCANNER_BIN = edges_mod.build_scanner(_SCANNER_DIR.name)


def tearDownModule():
    global _SCANNER_DIR, _SCANNER_BIN
    if _SCANNER_DIR is not None:
        _SCANNER_DIR.cleanup()
        _SCANNER_DIR = None
    _SCANNER_BIN = None


def write(root, rel, text):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, 'w', encoding='utf-8') as f:
        f.write(textwrap.dedent(text).lstrip())


def graph(kernel):
    """Run modgraph.py + edges.py on a fixture kernel dir; return the edge records."""
    env = os.environ.copy()
    if _SCANNER_BIN:
        env['CHARIOX_EDGES_BIN'] = _SCANNER_BIN
    with tempfile.TemporaryDirectory() as out:
        subprocess.run([sys.executable, os.path.join(HERE, 'modgraph.py'), os.path.join(kernel, 'src'), os.path.join(out, 'm.json')], check=True, capture_output=True, env=env)
        subprocess.run([sys.executable, os.path.join(HERE, 'edges.py'), os.path.join(out, 'm.json'), os.path.join(out, 'e.json')], check=True, capture_output=True, cwd=kernel, env=env)
        with open(os.path.join(out, 'e.json'), encoding='utf-8') as f:
            return [(e['from'], e['path'], e['test']) for e in json.load(f)]


class Fixture(unittest.TestCase):
    def kernel(self, files):
        tree = tempfile.TemporaryDirectory()
        self.addCleanup(tree.cleanup)
        root = tree.name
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


    def test_a_test_only_field_ends_at_its_own_comma(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod app;
                pub mod slice;
                #[cfg(test)]
                pub(crate) mod test_support;
                ''',
            'src/app.rs': '''
                pub struct App {
                    #[cfg(test)]
                    pub(crate) probe: Option<crate::test_support::Probe>,
                    #[cfg(test)]
                    pauses: BTreeMap<String, std::sync::Weak<()>>,
                    pub(crate) slices: crate::slice::SliceStore,
                }

                pub fn new() -> App {
                    App {
                        #[cfg(test)]
                        probe: None,
                        slices: crate::slice::SliceStore::open(),
                    }
                }
                ''',
            'src/slice.rs': 'pub struct SliceStore;\n',
            'src/test_support.rs': 'pub struct Probe;\n',
        })
        edges = graph(k)
        self.assertIn(('app', 'test_support::Probe', True), edges)
        self.assertIn(('app', 'slice::SliceStore', False), edges)
        self.assertIn(('app', 'slice::SliceStore::open', False), edges)


    def test_comparisons_are_not_generics(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod app;
                pub mod slice;
                #[cfg(test)]
                pub(crate) mod test_support;
                ''',
            'src/app.rs': '''
                pub fn new(a: u32, b: u32) -> App {
                    App {
                        #[cfg(test)]
                        enabled: a < b,
                        slices: crate::slice::SliceStore::default(),
                        #[cfg(test)]
                        ready: a > b && crate::test_support::ready(),
                    }
                }
                ''',
            'src/slice.rs': 'pub struct SliceStore;\n',
            'src/test_support.rs': 'pub fn ready() -> bool { true }\n',
        })
        edges = graph(k)
        self.assertIn(('app', 'slice::SliceStore::default', False), edges)
        self.assertNotIn(('app', 'slice::SliceStore::default', True), edges)
        self.assertIn(('app', 'test_support::ready', True), edges)
        self.assertNotIn(('app', 'test_support::ready', False), edges)

    def test_const_generic_comparison_in_cfg_test_field_keeps_test_scope(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod app;
                pub mod slice;
                #[cfg(test)]
                pub(crate) mod test_support;
                ''',
            'src/app.rs': '''
                pub struct Holder<const OK: bool, T>(std::marker::PhantomData<T>);
                pub struct App {
                    #[cfg(test)]
                    pub(crate) probe: Holder<{ 2 > 1 }, crate::test_support::Probe>,
                    pub slices: crate::slice::SliceStore,
                }
                ''',
            'src/slice.rs': 'pub struct SliceStore;\n',
            'src/test_support.rs': 'pub struct Probe;\n',
        })
        edges = graph(k)
        self.assertIn(('app', 'test_support::Probe', True), edges)
        self.assertNotIn(('app', 'test_support::Probe', False), edges)
        self.assertIn(('app', 'slice::SliceStore', False), edges)
        self.assertNotIn(('app', 'slice::SliceStore', True), edges)

    def test_paths_inside_raw_strings_and_string_literals_are_ignored(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod app;
                pub mod fake;
                pub mod real;
                ''',
            'src/app.rs': '''
                pub const DOC: &str = r#"
                    use crate::fake::FromRawUse;
                    let _ = crate::fake::FromRawPath;
                "#;
                pub const MSG: &str = "crate::fake::FromString";
                pub fn run() {
                    crate::real::go();
                }
                ''',
            'src/fake.rs': 'pub struct FromRawUse;\npub struct FromRawPath;\npub struct FromString;\n',
            'src/real.rs': 'pub fn go() {}\n',
        })
        edges = graph(k)
        self.assertIn(('app', 'real::go', False), edges)
        self.assertFalse(any(path.startswith('fake::') for _, path, _ in edges), edges)

    def test_nested_block_comments_do_not_leak_references(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod app;
                pub mod fake;
                pub mod real;
                ''',
            'src/app.rs': '''
                /* outer comment
                   /* nested block comment */
                   use crate::fake::CommentedUse;
                   crate::fake::CommentedPath;
                */
                pub fn run() {
                    crate::real::go();
                }
                ''',
            'src/fake.rs': 'pub struct CommentedUse;\npub struct CommentedPath;\n',
            'src/real.rs': 'pub fn go() {}\n',
        })
        edges = graph(k)
        self.assertIn(('app', 'real::go', False), edges)
        self.assertFalse(any(path.startswith('fake::') for _, path, _ in edges), edges)

    def test_cfg_test_variant_match_arm_and_macro_arguments(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod app;
                pub mod slice;
                #[cfg(test)]
                pub(crate) mod test_support;
                ''',
            'src/app.rs': '''
                pub enum Mode {
                    Prod(crate::slice::SliceStore),
                    #[cfg(test)]
                    Test(crate::test_support::Probe),
                }

                pub fn inspect(mode: Mode) -> Vec<usize> {
                    match mode {
                        Mode::Prod(_) => vec![crate::slice::COUNT],
                        #[cfg(test)]
                        Mode::Test(_) => vec![crate::test_support::COUNT],
                    }
                }
                ''',
            'src/slice.rs': 'pub struct SliceStore;\npub const COUNT: usize = 1;\n',
            'src/test_support.rs': 'pub struct Probe;\npub const COUNT: usize = 2;\n',
        })
        edges = graph(k)
        self.assertIn(('app', 'slice::SliceStore', False), edges)
        self.assertIn(('app', 'slice::COUNT', False), edges)
        self.assertIn(('app', 'test_support::Probe', True), edges)
        self.assertNotIn(('app', 'test_support::Probe', False), edges)
        self.assertIn(('app', 'test_support::COUNT', True), edges)
        self.assertNotIn(('app', 'test_support::COUNT', False), edges)

    def test_serde_path_attributes_are_captured_and_doc_attributes_ignored(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod app;
                pub mod fake;
                pub mod session;
                #[cfg(test)]
                pub(crate) mod test_support;
                ''',
            'src/app.rs': '''
                #[doc = "see crate::fake::DocOnly"]
                pub struct Wire {
                    #[serde(default, skip_serializing_if = "crate::session::is_false")]
                    pub flag: bool,
                    #[cfg(test)]
                    #[serde(with = "crate::test_support::wire")]
                    pub probe: u8,
                }
                ''',
            'src/fake.rs': 'pub struct DocOnly;\n',
            'src/session.rs': 'pub fn is_false(v: &bool) -> bool { !*v }\n',
            'src/test_support.rs': 'pub mod wire {}\n',
        })
        edges = graph(k)
        self.assertIn(('app', 'session::is_false', False), edges)
        self.assertIn(('app', 'test_support::wire', True), edges)
        self.assertNotIn(('app', 'test_support::wire', False), edges)
        self.assertFalse(any(path.startswith('fake::') for _, path, _ in edges), edges)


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

    def test_callers_of_a_re_exported_module_reach_the_crate_that_owns_it(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod runtime;
                pub use chariox_kernel_display::display_native;
                ''',
            'src/runtime.rs': '''
                pub fn start() { crate::display_native::run(); }
                ''',
            'src/main.rs': '''
                fn main() { chariox_kernel::display_native::probe_codec(); }
                ''',
            'src/kernel_display.rs': 'pub mod display_native;\n',
            'src/display_native.rs': 'pub fn run() {}\npub fn probe_codec() {}\n',
            'display/Cargo.toml': '''
                [package]
                name = "chariox-kernel-display"
                [lib]
                name = "chariox_kernel_display"
                path = "../src/kernel_display.rs"
                ''',
        })
        edges = graph(k)
        self.assertIn(('<bin:chariox-kernel>', '@chariox_kernel_display::display_native::probe_codec', False), edges)
        self.assertIn(('runtime', '@chariox_kernel_display::display_native::run', False), edges)

    def test_a_renamed_re_export_resolves_by_its_binding_and_leaves_local_names_alone(self):
        k = self.kernel({
            'src/lib.rs': '''
                pub mod runtime;
                pub mod display_native;
                pub use chariox_kernel_display::display_native as worker;
                ''',
            'src/runtime.rs': '''
                pub fn start() {
                    crate::worker::run();
                    crate::display_native::local_fn();
                }
                ''',
            'src/display_native.rs': 'pub fn local_fn() {}\n',
            'src/kernel_display.rs': '#[path = "worker_impl.rs"]\npub mod display_native;\n',
            'src/worker_impl.rs': 'pub fn run() {}\n',
            'display/Cargo.toml': '''
                [package]
                name = "chariox-kernel-display"
                [lib]
                name = "chariox_kernel_display"
                path = "../src/kernel_display.rs"
                ''',
        })
        edges = graph(k)
        self.assertIn(('runtime', '@chariox_kernel_display::display_native::run', False), edges)
        self.assertIn(('runtime', 'display_native::local_fn', False), edges)
        self.assertNotIn(('runtime', '@chariox_kernel_display::display_native::local_fn', False), edges)


if __name__ == '__main__':
    unittest.main()
