#!/usr/bin/env python3
"""Layer the kernel module graph around its largest strongly connected component.

usage: layers.py <tmpdir> [--tests]   (reads modgraph.json + edges.json, writes graph2.json + layers.json)
Nodes: runtime::state::<x>, otherwise the first two module segments. Prod refs only unless --tests.
"""
import collections, json, sys
sys.setrecursionlimit(100000)
L = sys.argv[1].rstrip('/') + '/'
with_tests = '--tests' in sys.argv
mg = json.load(open(L + 'modgraph.json')); E = json.load(open(L + 'edges.json'))

def node_of_mod(m):
    p = [x for x in m.split('::') if x]
    if not p or m.startswith('<'):
        return m or '<lib>'
    if p[0] == 'runtime' and len(p) > 1 and p[1] == 'state':
        return '::'.join(p[:3])
    return '::'.join(p[:2])

size = collections.Counter(); nodes = set(); files_of = collections.defaultdict(list)
for f, i in mg['files'].items():
    n = node_of_mod(i['mod']); size[n] += i['lines']; nodes.add(n); files_of[n].append(f)

def resolve(path):
    p = path.split('::')
    for k in range(min(len(p), 3), 0, -1):
        cand = node_of_mod('::'.join(p[:k]))
        if cand in nodes:
            return cand
    return None

adj = collections.defaultdict(collections.Counter)
for e in E:
    if e['test'] and not with_tests:
        continue
    a = node_of_mod(e['from']); b = resolve(e['path'])
    if b and a != b:
        adj[a][b] += 1
# a parent module declares (and may re-export) its children
for n in nodes:
    p = n.split('::')
    if len(p) > 1:
        parent = '::'.join(p[:-1])
        if parent in nodes:
            adj[parent][n] += 0

idx = {}; low = {}; st = []; on = set(); sccs = []; c = [0]
def sc(v):
    idx[v] = low[v] = c[0]; c[0] += 1; st.append(v); on.add(v)
    for w in adj[v]:
        if w not in idx:
            sc(w); low[v] = min(low[v], low[w])
        elif w in on:
            low[v] = min(low[v], idx[w])
    if low[v] == idx[v]:
        comp = []
        while True:
            w = st.pop(); on.discard(w); comp.append(w)
            if w == v:
                break
        sccs.append(comp)
for v in sorted(nodes):
    if v not in idx:
        sc(v)
sccs.sort(key=lambda s: -sum(size[x] for x in s))
giant = set(sccs[0])
radj = collections.defaultdict(set)
for a, bs in adj.items():
    for b in bs:
        radj[b].add(a)
def reach(start, A):
    seen = set(start); stack = list(start)
    while stack:
        x = stack.pop()
        for y in A.get(x, ()):
            if y not in seen:
                seen.add(y); stack.append(y)
    return seen
below = reach(giant, adj) - giant
above = reach(giant, radj) - giant
neither = set(nodes) - giant - below - above
print('nodes', len(nodes), 'sccs', len(sccs), 'top sccs', [(len(s), sum(size[x] for x in s)) for s in sccs[:4]])
for name, s in (('giant', giant), ('below', below), ('above', above), ('neither', neither)):
    t = collections.Counter()
    for n in s:
        t[n.split('::')[0]] += size[n]
    print(name, len(s), sum(t.values()), t.most_common(16))
json.dump({'adj': {k: dict(v) for k, v in adj.items()}, 'size': size, 'giant': sorted(giant)}, open(L + 'graph2.json', 'w'))
json.dump({'below': sorted(below), 'above': sorted(above), 'neither': sorted(neither), 'giant': sorted(giant)}, open(L + 'layers.json', 'w'))
