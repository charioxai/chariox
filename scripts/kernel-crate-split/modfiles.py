"""Map every kernel source file to its module path, following `mod x;`, `#[path]` and `include!`.

Crate roots: src/lib.rs and every src/kernel_<name>.rs (split crates), main.rs and src/bin/*.rs.
A file under a `#[cfg(test)]` module or named like a test module is marked as test code.
"""
import os
import re

PATH_RE = re.compile(r'path\s*=\s*"([^"]+)"')
MOD_RE = re.compile(r'^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;')


def _walk(files, path, modpath, is_mod_rs, test):
    if path in files or not os.path.exists(path):
        return
    text = open(path, encoding='utf-8').read()
    files[path] = {'mod': modpath, 'lines': text.count('\n'), 'test': bool(test)}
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
            _walk(files, cand, child, os.path.basename(cand) == 'mod.rs', child_test)
            continue
        c1, c2 = os.path.join(base_dir, name + '.rs'), os.path.join(base_dir, name, 'mod.rs')
        if os.path.exists(c1):
            _walk(files, c1, child, False, child_test)
        elif os.path.exists(c2):
            _walk(files, c2, child, True, child_test)
    for inc in re.findall(r'include!\("([^"]+)"\)', text):
        _walk(files, os.path.normpath(os.path.join(os.path.dirname(path), inc)), modpath, False, True)


def module_info(src):
    """{file: {'mod', 'lines', 'test'}} for every crate root under src."""
    files = {}
    roots = ['lib.rs'] + sorted(f for f in os.listdir(src) if f.startswith('kernel_') and f.endswith('.rs'))
    for r in roots:
        _walk(files, os.path.join(src, r), '', True, False)
    _walk(files, os.path.join(src, 'main.rs'), '<main>', True, False)
    for b in sorted(os.listdir(os.path.join(src, 'bin'))):
        if b.endswith('.rs'):
            _walk(files, os.path.join(src, 'bin', b), f'<bin:{b}>', True, False)
    return files


def module_files(src):
    return {f: i['mod'] for f, i in module_info(src).items()}
