#!/usr/bin/env python3
"""Precise references between kernel modules: full paths from `use` trees and inline paths rooted at `crate::`,
`super::`, `self::`, a child module, or a workspace crate (`chariox_kernel_display::X`; crate prefixes from modgraph.json).

usage: edges.py <modgraph.json> <out.json>
out: list of {"file", "from" (module path of the file), "test" (bool), "path" (referenced module path, e.g. runtime::state::X)}
A reference is test code when its file is, or when it sits inside a `#[cfg(test)]` item of that file (an inline test module,
a test function, a test `use`). `super::` and `self::` resolve from the inline module that contains the reference.
"""
import json, re, sys

mg = json.load(open(sys.argv[1]))
out = []

def strip_comments(t):
    t = re.sub(r'//[^\n]*', '', t)
    t = re.sub(r'/\*.*?\*/', '', t, flags=re.S)
    return t

def expand_tree(prefix, s, i):
    """parse use-tree starting at s[i] ('{' or ident); return (paths, new_i)"""
    paths = []
    def skip_ws(j):
        while j < len(s) and s[j] in ' \t\n\r':
            j += 1
        return j
    i = skip_ws(i)
    if s[i] == '{':
        i += 1
        while True:
            i = skip_ws(i)
            if s[i] == '}':
                return paths, i + 1
            sub, i = expand_tree(prefix, s, i)
            paths += sub
            i = skip_ws(i)
            if s[i] == ',':
                i += 1
    # path segment(s)
    m = re.compile(r'(?:r#)?[A-Za-z_][A-Za-z0-9_]*|\*').match(s, i)
    if not m:
        return paths, i + 1
    seg = m.group(0)
    i = m.end()
    j = skip_ws(i)
    if s.startswith('::', j):
        j = skip_ws(j + 2)
        sub, i = expand_tree(prefix + [seg], s, j)
        return sub, i
    # optional `as name`
    m2 = re.compile(r'\s+as\s+[A-Za-z_][A-Za-z0-9_]*').match(s, i)
    if m2:
        i = m2.end()
    if seg == 'self':
        return [prefix], i
    return [prefix + [seg]], i

MODS = set(i['mod'] for i in mg['files'].values())
CRATES = mg.get('crates', {})
PREFIX = {ident: [p for p in prefix.split('::') if p] for ident, prefix in CRATES.items()}
WORKSPACE = '|'.join(sorted((re.escape(c) for c in CRATES), key=len, reverse=True)) or r'(?!x)x'
ROOT = rf'crate|self|super|{WORKSPACE}'
USE_RE = re.compile(rf'\buse\s+(?:::)?({ROOT})\s*::')
REL_USE_RE = re.compile(r'\buse\s+([A-Za-z_][A-Za-z0-9_]*)\s*::')
INLINE_RE = re.compile(rf'(?<![A-Za-z0-9_:])({ROOT})\s*::\s*((?:[A-Za-z_][A-Za-z0-9_]*\s*::\s*)*[A-Za-z_][A-Za-z0-9_]*)')
TEST_ATTR_RE = re.compile(r'#\[\s*cfg\s*\(\s*(?:test\s*\)|all\s*\(\s*test\b)[^\]]*\]')
INLINE_MOD_RE = re.compile(r'\bmod\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{')


def block_end(text, brace):
    """Index after the `}` that closes the `{` at brace."""
    depth = 0
    for k in range(brace, len(text)):
        if text[k] == '{':
            depth += 1
        elif text[k] == '}':
            depth -= 1
            if depth == 0:
                return k + 1
    return len(text)


def scopes(text):
    """([(start, end)] of #[cfg(test)] items, [(start, end, name)] of inline modules)."""
    tests = []
    for m in TEST_ATTR_RE.finditer(text):
        semi, brace = text.find(';', m.end()), text.find('{', m.end())
        if brace == -1 or (semi != -1 and semi < brace):
            tests.append((m.start(), semi + 1 if semi != -1 else len(text)))
        else:
            tests.append((m.start(), block_end(text, brace)))
    mods = [(m.start(), block_end(text, m.end() - 1), m.group(1)) for m in INLINE_MOD_RE.finditer(text)]
    return tests, mods


for f, info in mg['files'].items():
    file_mod = [p for p in info['mod'].split('::') if p]
    crate_root = PREFIX.get(info.get('crate'), [])
    text = strip_comments(open(f, encoding='utf-8').read())
    tests, mods = scopes(text)

    def at(offset):
        """(module path, test) of the code at offset: the file's module plus the inline modules around it."""
        path = file_mod + [name for start, end, name in mods if start <= offset < end]
        return path, info['test'] or any(start <= offset < end for start, end in tests)

    def base_of(root, here, j):
        """Module path a reference rooted at root refers to, from module here; j is where the path continues."""
        if root == 'crate':
            return list(crate_root), j
        if root == 'self':
            return list(here), j
        if root == 'super':
            base = here[:-1]
            while True:
                more = re.compile(r'\s*super\s*::').match(text, j)
                if not more:
                    return base, j
                base, j = base[:-1], more.end()
        return list(PREFIX[root]), j

    found = set()
    for m in USE_RE.finditer(text):
        here, test = at(m.start())
        base, j = base_of(m.group(1), here, m.end())
        try:
            paths, _ = expand_tree(base, text, j)
        except IndexError:
            continue
        found.update(('::'.join(p), test) for p in paths)
    for m in REL_USE_RE.finditer(text):
        here, test = at(m.start())
        ident = m.group(1)
        if ident in ('crate', 'super', 'self', 'std', 'core', 'alloc') or ident in CRATES:
            continue
        if '::'.join(here + [ident]) in MODS:
            try:
                paths, _ = expand_tree(list(here), text, m.start(1))
            except IndexError:
                continue
            found.update(('::'.join(p), test) for p in paths)
    for m in INLINE_RE.finditer(text):
        here, test = at(m.start())
        root = m.group(1)
        base, _ = base_of(root, here, m.start(2)) if root != 'super' else (here[:-1], m.start(2))
        rest = re.sub(r'\s', '', m.group(2)).split('::')
        while root == 'super' and rest and rest[0] == 'super':
            base, rest = base[:-1], rest[1:]
        found.add(('::'.join(base + rest), test))
    for path, test in found:
        out.append({"file": f, "from": info['mod'], "test": test, "path": path})

json.dump(out, open(sys.argv[2], 'w'))
print(len(out), 'refs')
