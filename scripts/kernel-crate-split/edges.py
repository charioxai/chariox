#!/usr/bin/env python3
"""Precise crate:: references per file: full paths from `use crate::...` trees and inline `crate::a::b::C` paths.

usage: edges.py <modgraph.json> <out.json>
out: list of {"file", "from" (module path of file), "test" (bool), "path" (referenced path, e.g. runtime::state::X)}
Also resolves `super::` chains to absolute paths so cross-submodule refs inside one top module are visible.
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
REL_USE_RE = re.compile(r'\buse\s+([A-Za-z_][A-Za-z0-9_]*)\s*::')
USE_RE = re.compile(r'\buse\s+(crate|super|self)\s*::')
INLINE_RE = re.compile(r'(?<![A-Za-z0-9_:])(crate|(?:super\s*::\s*)+super|super)\s*::\s*((?:[A-Za-z_][A-Za-z0-9_]*\s*::\s*)*[A-Za-z_][A-Za-z0-9_]*)')

for f, info in mg['files'].items():
    mod = [p for p in info['mod'].split('::') if p] if not info['mod'].startswith('<') else []
    if info['mod'].startswith('<'):
        frm = info['mod']
    else:
        frm = info['mod']
    text = strip_comments(open(f, encoding='utf-8').read())
    # a file whose name is mod.rs / lib.rs / foo.rs: its own module path is `mod`; super = parent
    found = set()
    for m in USE_RE.finditer(text):
        root = m.group(1)
        j = m.end()
        # handle super::super::
        base = []
        if root == 'crate':
            base = []
        elif root == 'self':
            base = list(mod)
        else:
            base = list(mod[:-1])
            while True:
                mm = re.compile(r'\s*super\s*::').match(text, j)
                if not mm:
                    break
                base = base[:-1]
                j = mm.end()
        try:
            paths, _ = expand_tree(base, text, j)
        except IndexError:
            continue
        for p in paths:
            found.add('::'.join(p))
    for m in REL_USE_RE.finditer(text):
        ident = m.group(1)
        if ident in ('crate', 'super', 'self', 'std', 'core', 'alloc'):
            continue
        cand = '::'.join(mod + [ident])
        if cand in MODS:
            try:
                paths, _ = expand_tree(list(mod), text, m.start(1))
            except IndexError:
                continue
            for p in paths:
                found.add('::'.join(p))
    for m in INLINE_RE.finditer(text):
        root = re.sub(r'\s', '', m.group(1))
        rest = re.sub(r'\s', '', m.group(2)).split('::')
        if root == 'crate':
            base = []
        else:
            n = root.count('super')
            base = list(mod[:len(mod) - n]) if n <= len(mod) else []
        found.add('::'.join(base + rest))
    for p in found:
        out.append({"file": f, "from": frm, "test": info['test'], "path": p})

json.dump(out, open(sys.argv[2], 'w'))
print(len(out), 'refs')
