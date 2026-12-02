#!/usr/bin/env python3
"""cut.py <tmpdir> <prefix>... : back-edges from a candidate lower set (module path prefixes) to the rest.
Prints distinct referenced items outside the set, grouped by target module, prod and test separately."""
import collections, json, sys
L = sys.argv[1].rstrip('/') + '/'
prefixes = sys.argv[2:]
verbose = False
if prefixes and prefixes[0] == '-v':
    verbose = True; prefixes = prefixes[1:]
mg = json.load(open(L + 'modgraph.json')); E = json.load(open(L + 'edges.json'))
mods = set(i['mod'] for i in mg['files'].values())
tops = set(m.split('::')[0] for m in mods)
def inside(path):
    return any(path == p or path.startswith(p + '::') for p in prefixes)
lines = sum(i['lines'] for i in mg['files'].values() if inside(i['mod']))
prod = collections.Counter(); test = collections.Counter(); pfiles = collections.defaultdict(set)
for e in E:
    if not inside(e['from']) or inside(e['path']):
        continue
    if e['path'].split('::')[0] not in tops:
        continue
    (test if e['test'] else prod)[e['path']] += 1
    if not e['test']:
        pfiles[e['path']].add(e['file'])
print(f'lines={lines} prod_items={len(prod)} prod_files={len(set().union(*pfiles.values())) if pfiles else 0} test_items={len(test)}')
by = collections.defaultdict(list)
for p, c in prod.items():
    seg = p.split('::')
    by['::'.join(seg[:2])].append(p)
for k, v in sorted(by.items(), key=lambda x: -len(x[1])):
    print(f'  {k}: {len(v)}' + (': ' + ', '.join(sorted(x.split("::", 2)[-1] for x in v)[:12]) if verbose else ''))
