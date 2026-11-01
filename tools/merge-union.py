#!/usr/bin/env python3
"""Resolve git conflict markers by keeping both sides (ours, then theirs lines not already in ours). For additive
files (Cargo.toml, mod lists, registration tables). Splits doubled `[[bench]]` names into separate bench blocks and
keeps contiguous `pub mod` blocks sorted (rustfmt order)."""
import re, sys
def union(m):
    ours, theirs = m.group(1), m.group(2)
    seen = set(ours.splitlines())
    return ours + "".join(l + "\n" for l in theirs.splitlines() if l not in seen)
for p in sys.argv[1:]:
    s = open(p).read()
    s = re.sub(r'<<<<<<< [^\n]*\n(.*?)=======\n(.*?)>>>>>>> [^\n]*\n', union, s, flags=re.S)
    if p.endswith('.toml'):
        while True:
            n = re.sub(r'(name = "[^"]+"\n)(name = "[^"]+"\n)(harness = false)', r'\1\3\n\n[[bench]]\n\2\3', s)
            if n == s:
                break
            s = n
    if p.endswith('.rs'):
        L = s.split("\n"); i = 0
        while i < len(L):
            if L[i].startswith("pub mod "):
                j = i
                while j < len(L) and L[j].startswith("pub mod "):
                    j += 1
                L[i:j] = sorted(L[i:j]); i = j
            else:
                i += 1
        s = "\n".join(L)
    open(p, 'w').write(s)
