#!/usr/bin/env python3
"""List / extract a Behringer `dcp_corefs_*.update` container (X005).

Format (reverse-engineered, see docs/research/firmware.md):
  128-byte records. Record 0: name = version string, u32le count (entries), u32le total size in 512-byte sectors,
  32-byte digest. Records 1..count: name[88] (NUL padded path), u32le start sector (x512), u32le byte length,
  32-byte opaque field (NOT a SHA-256 of the stored bytes; `--verify` demonstrates the mismatch). Payloads follow,
  each starting on a 512-byte boundary; slack up to the boundary is random filler. In 4.15 every payload is
  encrypted (length-preserving, ~8 bits/byte), so `--extract` writes ciphertext only. No decryption is attempted.

Usage: python3 -I dcp_update.py <file.update> [--extract OUTDIR] [--verify]
Static analysis only; never commit the extracted files (they are proprietary firmware).
"""
import hashlib
import os
import struct
import sys

SECTOR = 512


def parse(data):
    name = data[:88].split(b"\0", 1)[0].decode()
    count, total_sectors = struct.unpack_from("<II", data, 88)
    head_digest = data[96:128]
    entries = []
    for i in range(1, count + 1):
        rec = data[i * 128:(i + 1) * 128]
        path = rec[:88].split(b"\0", 1)[0].decode()
        sec, length = struct.unpack_from("<II", rec, 88)
        entries.append((path, sec * SECTOR, length, rec[96:128]))
    return name, count, total_sectors, head_digest, entries


def main(argv):
    if len(argv) < 2:
        print(__doc__)
        return 2
    data = open(argv[1], "rb").read()
    name, count, total, hd, entries = parse(data)
    print(f"version={name} entries={count} sectors={total} ({total * SECTOR} bytes, file {len(data)})")
    verify = "--verify" in argv
    out = argv[argv.index("--extract") + 1] if "--extract" in argv else None
    ok = 0
    for path, off, length, digest in entries:
        blob = data[off:off + length]
        tag = ""
        if verify:
            good = hashlib.sha256(blob).digest() == digest
            ok += good
            tag = " sha256-ok" if good else " sha256-MISMATCH"
        print(f"{off:#09x} {length:9d} {path}{tag}")
        if out:
            dst = os.path.join(out, path.lstrip("/"))
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            with open(dst, "wb") as f:
                f.write(blob)
    if verify:
        print(f"sha256 ok: {ok}/{len(entries)}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
