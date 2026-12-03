"""Map every kernel source file to its crate and module path, following `mod x;`, `#[path]` and `include!`.

Crate roots come from the Cargo targets of the kernel package and of every split crate beside it (apps/kernel/Cargo.toml
and apps/kernel/*/Cargo.toml): each [lib] and each [[bin]], plus the auto-discovered src/main.rs and src/bin/*.rs.
Module paths: the chariox-kernel library's modules keep their plain paths (`runtime::state`); another library's modules
start with `@<lib name>` (`@chariox_kernel_display::display_native`); a binary's with `<bin:NAME>`.
A file under a `#[cfg(test)]` module or named like a test module is marked as test code.
"""
import glob
import os
import re
import tomllib

PATH_RE = re.compile(r'path\s*=\s*"([^"]+)"')
MOD_RE = re.compile(r'^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;')
KERNEL_PACKAGE = 'chariox-kernel'


def _walk(files, path, modpath, is_mod_rs, test, crate):
    if path in files or not os.path.exists(path):
        return
    text = open(path, encoding='utf-8').read()
    files[path] = {'mod': modpath, 'lines': text.count('\n'), 'test': bool(test), 'crate': crate}
    stem = os.path.splitext(os.path.basename(path))[0]
    base_dir = os.path.dirname(path) if is_mod_rs else os.path.join(os.path.dirname(path), stem)
    lines = text.split('\n')
    for i, line in enumerate(lines):
        m = MOD_RE.match(line)
        if not m:
            continue
        name = m.group(1)
        attrs, j = '', i - 1
        while j >= 0 and lines[j].strip().startswith('#['):
            attrs = lines[j].strip() + attrs
            j -= 1
        compact = attrs.replace(' ', '')
        child_test = test or 'cfg(test)' in compact or 'cfg(all(test' in compact or name in ('tests', 'test') or name.endswith('_tests')
        child = f'{modpath}::{name}' if modpath else name
        pm = PATH_RE.search(attrs)
        if pm:
            cand = os.path.normpath(os.path.join(os.path.dirname(path), pm.group(1)))
            _walk(files, cand, child, os.path.basename(cand) == 'mod.rs', child_test, crate)
            continue
        c1, c2 = os.path.join(base_dir, name + '.rs'), os.path.join(base_dir, name, 'mod.rs')
        if os.path.exists(c1):
            _walk(files, c1, child, False, child_test, crate)
        elif os.path.exists(c2):
            _walk(files, c2, child, True, child_test, crate)
    for inc in re.findall(r'include!\("([^"]+)"\)', text):
        _walk(files, os.path.normpath(os.path.join(os.path.dirname(path), inc)), modpath, False, True, crate)


def crate_roots(kernel_dir):
    """[(crate ident, module prefix, root file)] for every Cargo lib and bin target of the kernel and its split crates."""
    roots = []
    manifests = [os.path.join(kernel_dir, 'Cargo.toml')] + sorted(glob.glob(os.path.join(kernel_dir, '*', 'Cargo.toml')))
    for manifest in manifests:
        if not os.path.exists(manifest):
            continue
        with open(manifest, 'rb') as f:
            cargo = tomllib.load(f)
        package = cargo.get('package', {}).get('name')
        if not package:
            continue
        here = os.path.dirname(manifest)
        lib = cargo.get('lib', {})
        lib_path = os.path.normpath(os.path.join(here, lib.get('path', 'src/lib.rs')))
        if os.path.exists(lib_path):
            ident = lib.get('name', package.replace('-', '_'))
            roots.append((ident, '' if package == KERNEL_PACKAGE else f'@{ident}', lib_path))
        bins = {os.path.normpath(os.path.join(here, b['path'])): b['name'] for b in cargo.get('bin', []) if 'path' in b}
        main = os.path.join(here, 'src', 'main.rs')
        if os.path.exists(main):
            bins.setdefault(main, package)
        for auto in sorted(glob.glob(os.path.join(here, 'src', 'bin', '*.rs'))):
            bins.setdefault(auto, os.path.splitext(os.path.basename(auto))[0])
        for path, name in sorted(bins.items()):
            roots.append((name.replace('-', '_'), f'<bin:{name}>', path))
    return roots


def module_info(src):
    """({file: {'mod', 'lines', 'test', 'crate'}}, {crate ident: module prefix}) for the kernel whose sources are in src."""
    files, crates = {}, {}
    for ident, prefix, root in crate_roots(os.path.dirname(os.path.abspath(src))):
        crates.setdefault(ident, prefix)
        _walk(files, os.path.relpath(root) if not os.path.isabs(src) else root, prefix, True, False, ident)
    return files, crates


def module_files(src):
    return {f: i['mod'] for f, i in module_info(src)[0].items()}
