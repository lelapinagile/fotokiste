#!/usr/bin/env python3
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
"""Collects the licence texts of everything built into Fotokiste.

python3 packaging/licenses.py > THIRD-PARTY-LICENSES.txt
"""
import json, pathlib, subprocess, collections

root = pathlib.Path(__file__).resolve().parent.parent
crates, graph = {}, collections.defaultdict(set)
for target in ("x86_64-pc-windows-msvc", "aarch64-apple-darwin", "x86_64-apple-darwin"):
    m = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target], cwd=root))
    packages = {p["id"]: p for p in m["packages"]}
    nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
    todo, seen = [m["resolve"]["root"]], set()
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        # Only what ends up in the program, no build or test tools
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
        p = packages[i]
        if p["source"]:
            crates[p["name"], p["version"]] = p

texts, missing = collections.defaultdict(list), []
for (name, version), p in sorted(crates.items()):
    d = pathlib.Path(p["manifest_path"]).parent
    files = sorted(f for f in d.iterdir() if f.is_file()
                   and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT")))
    if not files:
        missing.append(f"{name} {version}: {p['license']} ({p['repository'] or 'https://crates.io/crates/' + name})")
    for f in files:
        texts[f.read_text("utf-8", "replace").strip()].append(f"{name} {version}")

print("Fotokiste contains the following software by others.\n")
for (name, version), p in sorted(crates.items()):
    print(f"- {name} {version}: {p['license'] or 'see below'}")
print("\nFonts: Inter (SIL Open Font License), Phosphor Icons (MIT)\n")
if missing:
    print("These packages name their licence but contain no licence text:\n")
    print("\n".join("- " + m for m in missing), "\n")
for f in sorted((root / "licenses").iterdir()):
    texts[f.read_text("utf-8").strip()].append(f.stem)
for text, users in sorted(texts.items(), key=lambda t: (-len(t[1]), t[1])):
    print("=" * 78 + "\n" + ", ".join(dict.fromkeys(users)) + "\n" + "=" * 78 + "\n\n" + text + "\n")
