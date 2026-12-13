#!/usr/bin/env python3
"""Rebuild a Module.symvers for the RUNNING kernel from the stock modules on disk.

linux-headers for 6.12.49-1 is no longer published, and the kernel has CONFIG_MODVERSIONS=y, so new
modules need the exact symbol CRCs. Every stock .ko records the CRC of each symbol it imports in its
__versions section; the union over all modules covers every symbol any module uses.
Usage: gen-symvers.py /lib/modules/<release> > Module.symvers
"""
import os, struct, subprocess, sys

root = sys.argv[1]
owner = {}
with open(os.path.join(root, "modules.symbols")) as f:
    for line in f:
        p = line.split()
        if len(p) == 3 and p[0] == "alias" and p[1].startswith("symbol:"):
            owner[p[1][7:]] = p[2]
paths = {}
with open(os.path.join(root, "modules.dep")) as f:
    for line in f:
        rel = line.split(":")[0]
        name = os.path.basename(rel)[:-3].replace("-", "_")
        paths[name] = rel[:-3].removeprefix("kernel/")
crc = {}
bad = 0
for d, _, files in os.walk(root):
    for fn in files:
        if not fn.endswith(".ko"):
            continue
        out = subprocess.run(["modprobe", "--dump-modversions", os.path.join(d, fn)],
                             capture_output=True, text=True).stdout
        for line in out.splitlines():
            c, sym = line.split()
            c = int(c, 16)
            if crc.setdefault(sym, c) != c:
                bad += 1
                sys.stderr.write(f"CRC conflict for {sym} in {fn}\n")
for sym in sorted(crc):
    mod = owner.get(sym)
    where = paths.get(mod.replace("-", "_"), mod) if mod else "vmlinux"
    print(f"0x{crc[sym]:08x}\t{sym}\t{where}\tEXPORT_SYMBOL_GPL\t")
sys.stderr.write(f"{len(crc)} symbols, {bad} conflicts\n")
