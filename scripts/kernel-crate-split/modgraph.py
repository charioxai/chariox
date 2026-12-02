#!/usr/bin/env python3
"""modgraph.py <kernel src dir> <out json>: every kernel source file with its module path, line count and test flag."""
import json, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from modfiles import module_info  # noqa: E402

files = module_info(sys.argv[1])
json.dump({'files': files}, open(sys.argv[2], 'w'), indent=1)
print(len(files), 'files mapped')
