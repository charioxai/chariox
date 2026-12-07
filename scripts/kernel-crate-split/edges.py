#!/usr/bin/env python3
"""Precise references between kernel modules: full paths from `use` trees and inline paths rooted at `crate::`,
`super::`, `self::`, a child module, or a workspace crate (`chariox_kernel_display::X`; crate prefixes from modgraph.json).

usage: edges.py <modgraph.json> <out.json>
out: list of {"file", "from" (module path of the file), "test" (bool), "path" (referenced module path, e.g. runtime::state::X)}
A reference is test code when its file is, or when it sits inside a `#[cfg(test)]` part of that file: an item (inline
test module, test function, test `use`) up to its block or semicolon, or a field, initializer or argument up to its own
comma. `super::` and `self::` resolve from the inline module that contains the reference. A path that goes through a
`pub use` of a workspace crate (`pub use chariox_kernel_display::display_native;`) resolves to the crate that owns it.
"""
import json, re, sys

mg = json.load(open(sys.argv[1]))
out = []

def strip_comments(t):
    t = re.sub(r'//[^\n]*', '', t)
    t = re.sub(r'/\*.*?\*/', '', t, flags=re.S)
    return t

def expand_tree(prefix, s, i):
    """parse use-tree starting at s[i] ('{' or ident); return ([(path, binding)], new_i). The binding is the name the
    import is known by where it is declared: its `as` name, else its last segment."""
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
    path = prefix if seg == 'self' else prefix + [seg]
    binding = path[-1] if path else seg
    # optional `as name`
    m2 = re.compile(r'\s+as\s+([A-Za-z_][A-Za-z0-9_]*)').match(s, i)
    if m2:
        i, binding = m2.end(), m2.group(1)
    return [(path, binding)], i

MODS = set(i['mod'] for i in mg['files'].values())
CRATES = mg.get('crates', {})
PREFIX = {ident: [p for p in prefix.split('::') if p] for ident, prefix in CRATES.items()}
WORKSPACE = '|'.join(sorted((re.escape(c) for c in CRATES), key=len, reverse=True)) or r'(?!x)x'
ROOT = rf'crate|self|super|{WORKSPACE}'
USE_RE = re.compile(rf'\buse\s+(?:::)?({ROOT})\s*::')
REL_USE_RE = re.compile(r'\buse\s+([A-Za-z_][A-Za-z0-9_]*)\s*::')
INLINE_RE = re.compile(rf'(?<![A-Za-z0-9_:])({ROOT})\s*::\s*((?:[A-Za-z_][A-Za-z0-9_]*\s*::\s*)*[A-Za-z_][A-Za-z0-9_]*)')
TEST_ATTR_RE = re.compile(r'#\[\s*cfg\s*\(\s*(?:test\s*\)|all\s*\(\s*test\b)[^\]]*\]')
ATTR_RE = re.compile(r'\s*#\[[^\]]*\]')
ITEM_RE = re.compile(r'\s*(?:pub(?:\s*\([^)]*\))?\s+)?(?:fn|impl|mod|struct|enum|trait|union|const|static|use|type|extern|unsafe|async|macro_rules)\b')
PUB_USE_RE = re.compile(r'\bpub(?:\s*\([^)]*\))?\s+use\s*$')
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


def part_end(text, j):
    """End of a field, initializer or argument starting at j: its own comma or semicolon outside brackets and generic
    arguments, or the bracket that closes the list it is in. A generic argument list opens with a `<` written right after a
    name (`Vec<`, `::<`, as rustfmt writes generics) and closes with the matching `>`; a spaced `a < b` or `a > b` is a
    comparison, and `->`, `=>`, `<=`, `>=` are never brackets."""
    depth = 0
    angle = 0
    k = j
    while k < len(text):
        c = text[k]
        if c in '([{':
            depth += 1
        elif c in ')]}':
            depth -= 1
            if depth < 0:
                return k
        elif c == '<' and k > 0 and (text[k - 1].isalnum() or text[k - 1] in '_:') and text[k + 1:k + 2] != '=':
            angle += 1
        elif c == '>' and angle > 0 and text[k - 1:k] not in ('-', '='):
            angle -= 1
        elif c in ',;' and depth == 0 and angle == 0:
            return k + 1
        k += 1
    return len(text)


def scopes(text):
    """([(start, end)] of #[cfg(test)] parts, [(start, end, name)] of inline modules)."""
    tests = []
    for m in TEST_ATTR_RE.finditer(text):
        j = m.end()
        while (more := ATTR_RE.match(text, j)):
            j = more.end()
        if not ITEM_RE.match(text, j):
            tests.append((m.start(), part_end(text, j)))
            continue
        semi, brace = text.find(';', j), text.find('{', j)
        if brace == -1 or (semi != -1 and semi < brace):
            tests.append((m.start(), semi + 1 if semi != -1 else len(text)))
        else:
            tests.append((m.start(), block_end(text, brace)))
    mods = [(m.start(), block_end(text, m.end() - 1), m.group(1)) for m in INLINE_MOD_RE.finditer(text)]
    return tests, mods


ALIASES = {}  # module path re-exported from a workspace crate -> the path in the crate that owns it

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
            pairs, _ = expand_tree(base, text, j)
        except IndexError:
            continue
        found.update(('::'.join(p), test) for p, _ in pairs)
        if m.group(1) in CRATES and PUB_USE_RE.search(text, max(0, m.start() - 40), m.start() + len('use')):
            # keyed by the exported binding (`as worker`), so only that name redirects into the owning crate
            ALIASES.update(('::'.join(here + [name]), '::'.join(p)) for p, name in pairs if p and name != '*')
    for m in REL_USE_RE.finditer(text):
        here, test = at(m.start())
        ident = m.group(1)
        if ident in ('crate', 'super', 'self', 'std', 'core', 'alloc') or ident in CRATES:
            continue
        if '::'.join(here + [ident]) in MODS:
            try:
                pairs, _ = expand_tree(list(here), text, m.start(1))
            except IndexError:
                continue
            found.update(('::'.join(p), test) for p, _ in pairs)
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


def through_aliases(path):
    """The path a caller of a re-exported module really reaches (longest re-exported prefix wins)."""
    segs = path.split('::')
    for n in range(len(segs), 0, -1):
        target = ALIASES.get('::'.join(segs[:n]))
        if target is not None and target != '::'.join(segs[:n]):
            return '::'.join([target] + segs[n:])
    return path


for record in out:
    record['path'] = through_aliases(record['path'])

json.dump(out, open(sys.argv[2], 'w'))
print(len(out), 'refs')
