#!/usr/bin/env python3
"""THIRD-PARTY-NOTICES.txt for a throbac download: every crate built into it for one target
(name, version, license and its own license files, from cargo's sources), the fonts it embeds,
and Microsoft's ConPTY when given (Windows).

    python3 .github/scripts/notices.py <target-triple> <out-file> [<conpty-dir>]

Run from the repo root after the build (cargo has the sources then). Identical license texts are
written once, with every crate that uses them.
"""

import hashlib
import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
APP = "termcode-iced"
NAMES = ("license", "licence", "copying", "notice", "copyright", "unlicense")


def crates(target):
    """(name, version, license, dir, authors) of every crate the app links for `target`, normal deps only."""
    meta = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
            cwd=ROOT / "app",
        )
    )
    pkgs = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    ours = set(meta["workspace_members"])
    start = next(i for i in ours if pkgs[i]["name"] == APP)
    seen, todo = set(), [start]
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        for d in nodes[i]["deps"]:
            if any(k["kind"] is None for k in d["dep_kinds"]):
                todo.append(d["pkg"])
    out = []
    for i in seen - ours:
        p = pkgs[i]
        dir = pathlib.Path(p["manifest_path"]).parent
        out.append((p["name"], p["version"], p.get("license") or "see its files", dir, p.get("authors") or []))
    return sorted(out)


MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software
and associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT
OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""


def license_files(d):
    return sorted(f for f in d.iterdir() if f.is_file() and f.name.lower().startswith(NAMES))


def main():
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    target, out = sys.argv[1], pathlib.Path(sys.argv[2])
    texts = {}  # hash -> (text, [who])
    order = []
    listing = []

    def add(text, who):
        h = hashlib.sha256(text.encode()).hexdigest()
        if h not in texts:
            texts[h] = (text, [])
            order.append(h)
        texts[h][1].append(who)

    for name, version, lic, d, authors in crates(target):
        files = license_files(d)
        listing.append(f"- {name} {version}: {lic}")
        for f in files:
            add(f.read_text(encoding="utf-8", errors="replace").strip(), f"{name} {version} ({f.name})")
        if not files:
            # No license file in the crate: its license's standard text, under its authors.
            who = ", ".join(authors) or f"the {name} authors"
            ids = lic.replace("(", " ").replace(")", " ").replace("/", " ").split()
            if "MIT" in ids:
                add(f"MIT License\n\nCopyright (c) {who}\n\n{MIT}", f"{name} {version} (MIT)")
            else:
                spdx = [i for i in ids if i not in ("OR", "AND", "WITH")]
                add(f"{name} {version}, by {who}: {lic}. Full text: " + " ".join(f"https://spdx.org/licenses/{i}.html" for i in spdx), f"{name} {version}")

    fonts = sorted((ROOT / "app/assets/fonts").glob("*-OFL.txt"))
    for f in fonts:
        add(f.read_text(encoding="utf-8", errors="replace").strip(), f"{f.name.removesuffix('-OFL.txt')} font (SIL Open Font License 1.1)")
    if len(sys.argv) == 4:
        who = "Microsoft ConPTY: conpty.dll, OpenConsole.exe"
        found = [f for f in pathlib.Path(sys.argv[3]).rglob("*") if f.is_file() and f.name.lower().startswith(NAMES)]
        for f in found:
            add(f.read_text(encoding="utf-8", errors="replace").strip(), f"{who} ({f.name})")
        if not found:
            # The package has no license file: Windows Terminal's (github.com/microsoft/terminal).
            add(f"MIT License\n\nCopyright (c) Microsoft Corporation. All rights reserved.\n\n{MIT}", f"{who} (MIT)")

    parts = [
        "Third-party notices for throbac",
        "",
        "throbac itself is MIT or Apache-2.0 (LICENSE.txt). It is built with the software below,",
        f"used under these licenses. Target: {target}.",
        "",
        "Crates",
        "",
        *listing,
        "",
        *[f"- {f.name.removesuffix('-OFL.txt')} font: SIL Open Font License 1.1" for f in fonts],
    ]
    if len(sys.argv) == 4:
        parts.append("- Microsoft ConPTY (conpty.dll, OpenConsole.exe): MIT")
    for h in order:
        text, who = texts[h]
        parts += ["", "=" * 78, "Used by:", *[f"  {w}" for w in who], "-" * 78, text]
    out.write_text("\n".join(parts) + "\n", encoding="utf-8")
    print(f"{out}: {len(listing)} crates, {len(order)} license texts")


if __name__ == "__main__":
    main()
