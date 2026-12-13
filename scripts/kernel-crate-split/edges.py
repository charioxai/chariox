#!/usr/bin/env python3
"""Precise references between kernel modules parsed with Rust's `syn` AST.

Full paths from `use` trees and inline paths rooted at `crate::`, `super::`,
`self::`, a child module, or a workspace crate (`chariox_kernel_display::X`;
crate prefixes from modgraph.json).

usage: edges.py <modgraph.json> <out.json>
out: list of {"file", "from" (module path of the file), "test" (bool), "path" (referenced module path, e.g. runtime::state::X)}
A reference is test code when its file is, or when it sits inside a `#[cfg(test)]`
or `#[cfg(all(..., test, ...))]` AST node (item, field, variant, match arm,
argument, statement, or expression). `super::` and `self::` resolve from the
inline module that contains the reference. A path that goes through a `pub use`
of a workspace crate (`pub use chariox_kernel_display::display_native;`)
resolves to the crate that owns it.
"""
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
MANIFEST = os.path.join(HERE, 'syn-edges', 'Cargo.toml')
BIN_NAME = 'chariox-kernel-crate-split-edges' + ('.exe' if os.name == 'nt' else '')


def build_scanner(target_dir):
    """Build the standalone `syn` AST scanner into `target_dir` and return its binary path."""
    cmd = [
        'cargo',
        'build',
        '--locked',
        '--quiet',
        '--manifest-path',
        MANIFEST,
        '--target-dir',
        target_dir,
    ]
    env = dict(os.environ)
    env.pop('CARGO_BUILD_TARGET', None)
    res = subprocess.run(cmd, capture_output=True, text=True, env=env)
    if res.returncode != 0:
        sys.stderr.write(res.stdout)
        sys.stderr.write(res.stderr)
        raise SystemExit(
            f'edges.py: failed to build {MANIFEST} (exit {res.returncode}); '
            'ensure `cargo` is on PATH and dependencies are available'
        )
    binary = os.path.join(target_dir, 'debug', BIN_NAME)
    if not os.path.isfile(binary):
        raise SystemExit(f'edges.py: expected scanner binary at {binary}')
    return binary


def run_scanner(binary, modgraph_path, out_path):
    res = subprocess.run([binary, modgraph_path, out_path])
    if res.returncode != 0:
        raise SystemExit(res.returncode)


def main():
    if len(sys.argv) != 3:
        sys.stderr.write('usage: edges.py <modgraph.json> <out.json>\n')
        raise SystemExit(2)
    modgraph_path, out_path = sys.argv[1], sys.argv[2]

    prebuilt = os.environ.get('CHARIOX_EDGES_BIN')
    if prebuilt:
        if not os.path.isfile(prebuilt):
            raise SystemExit(f'edges.py: CHARIOX_EDGES_BIN does not exist: {prebuilt}')
        run_scanner(prebuilt, modgraph_path, out_path)
        return

    shared_target = os.environ.get('CARGO_TARGET_DIR')
    if shared_target:
        binary = build_scanner(shared_target)
        run_scanner(binary, modgraph_path, out_path)
        return

    with tempfile.TemporaryDirectory(prefix='chariox-syn-edges-') as target_dir:
        binary = build_scanner(target_dir)
        run_scanner(binary, modgraph_path, out_path)


if __name__ == '__main__':
    main()
