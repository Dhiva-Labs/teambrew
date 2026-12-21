#!/usr/bin/env python3
"""Stub vendored crates that are never built for this target.

Usage: stub-crates.py VENDOR_DIR USED_LIST

USED_LIST holds one <name>-<version> per line (from cargo tree). Every
other crate directory keeps its Cargo.toml (cargo still resolves the whole
lockfile) and an empty src/lib.rs; its other files go, and its
.cargo-checksum.json lists no files but keeps the package checksum that
Cargo.lock pins.
"""
import json
import os
import shutil
import sys

vendor, used_list = sys.argv[1], sys.argv[2]
used = {l.strip() for l in open(used_list) if l.strip()}
stubbed = 0
for name in sorted(os.listdir(vendor)):
    d = os.path.join(vendor, name)
    if name in used or not os.path.isdir(d):
        continue
    ck = json.load(open(os.path.join(d, ".cargo-checksum.json")))
    for entry in os.listdir(d):
        if entry in ("Cargo.toml", ".cargo-checksum.json"):
            continue
        p = os.path.join(d, entry)
        shutil.rmtree(p) if os.path.isdir(p) and not os.path.islink(p) else os.remove(p)
    os.makedirs(os.path.join(d, "src"))
    open(os.path.join(d, "src", "lib.rs"), "w").close()
    json.dump({"files": {}, "package": ck.get("package")}, open(os.path.join(d, ".cargo-checksum.json"), "w"))
    stubbed += 1
missing = sorted(u for u in used if not os.path.isdir(os.path.join(vendor, u)))
if missing:
    sys.exit("used crates not in vendor/: " + ", ".join(missing))
print(f"stubbed {stubbed} crates; {len(used)} kept")
