#!/usr/bin/env python3
"""Dynamic call counts by target from callgrind files.
Usage: calls.py CG_OWN CG_O0 CG_O2 [N]"""
import collections, sys
def calls(path):
    c = collections.Counter(); tgt = None
    for line in open(path, errors="replace"):
        if line.startswith("cfn="): tgt = line[4:].strip()
        elif line.startswith("calls="): c[tgt] += int(line.split()[0][6:])
    return c
a, b, o = (calls(p) for p in sys.argv[1:4])
n = int(sys.argv[4]) if len(sys.argv) > 4 else 15
print(f"total calls: own {sum(a.values()):,}  O0 {sum(b.values()):,}  O2 {sum(o.values()):,}")
for k in sorted(set(a) | set(b) | set(o), key=lambda k: -(a[k] - o[k]))[:n]:
    print(f"{k:42s} own {a[k]:>12,} O0 {b[k]:>12,} O2 {o[k]:>12,}")
