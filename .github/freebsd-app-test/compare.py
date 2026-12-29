"""Compares two output folders of cli.py and reports how far they differ.

Usage: compare.py NAME-A FOLDER-A NAME-B FOLDER-B
"""

import glob
import json
import os
import sys

from checks import compare_png

name_a, a, name_b, b = sys.argv[1:5]
print(f"== {name_a} compared with {name_b}")
for path in sorted(glob.glob(os.path.join(a, "*.png"))):
    name = os.path.basename(path)
    other = os.path.join(b, name)
    if name in ("quarters.png",) or not os.path.exists(other):
        continue
    try:
        d = compare_png(path, other)
    except ValueError as error:
        print(f"{'?':9} {name}: {error}")
        continue
    word = "SAME" if d["changed"] == 0 else "DIFFERENT"
    print(f"{word:9} {name}: {d['changed']} of {d['pixels']} pixels differ, {d['over16']} by more than 16, largest {d['max']}, mean {d['mean']}, size {d['size']}")

one, two = (json.load(open(os.path.join(x, "state.json"), encoding="utf-8"))["exports"] for x in (a, b))
for kind in sorted(set(one) | set(two)):
    if kind not in one or kind not in two:
        print(f"ONLY      {kind} is written by {name_a if kind in one else name_b} alone")
        continue
    x, y = one[kind], two[kind]
    parts = [f"{key} {x[key]} and {y[key]}" for key in ("nodes", "artboard", "objects", "warnings") if x[key] != y[key] and key not in ("objects", "warnings")]
    if x["objects"] != y["objects"]:
        parts.append(f"{sum(p != q for p, q in zip(x['objects'], y['objects']))} objects read back differently")
    if x["warnings"] != y["warnings"]:
        parts.append("other notes on export")
    print(f"{'DIFFERENT' if parts else 'SAME':9} {kind} read back: {'; '.join(parts) or str(x['nodes']) + ' nodes alike'} (file sizes {x['size']} and {y['size']})")
