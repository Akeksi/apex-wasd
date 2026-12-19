"""Writes the license texts of every crate built into the exe to the given file."""
import json
import subprocess
import sys
from pathlib import Path

TARGET = "x86_64-pc-windows-msvc"
MIT_TERMS = "Permission is hereby granted" + Path(__file__).parents[1].joinpath("LICENSE").read_text("utf-8").split("Permission is hereby granted")[1].rstrip()


def cargo(*args):
    return subprocess.run(["cargo", *args], check=True, capture_output=True, encoding="utf-8").stdout


# `cargo tree` knows what is linked in; `cargo metadata` knows where the sources are.
linked = {tuple(line.split()[:2]) for line in
          cargo("tree", "--locked", "-e", "normal", "--target", TARGET, "--prefix", "none").splitlines() if line.strip()}
packages = json.loads(cargo("metadata", "--locked", "--format-version", "1"))["packages"]

parts = ["Apex WASD includes the following third-party software.\n"]
missing = []
for p in sorted(packages, key=lambda p: p["name"]):
    if p["source"] is None or (p["name"], "v" + p["version"]) not in linked:
        continue
    root = Path(p["manifest_path"]).parent
    files = sorted(f for f in root.rglob("*") if f.is_file() and f.suffix.lower() in ("", ".txt", ".md")
                   and any(w in f.name.lower() for w in ("license", "licence", "copying", "notice", "ofl", "ufl")))
    parts.append("=" * 78 + f"\n{p['name']} {p['version']}\nLicense: {p['license']}\n{p['repository'] or ''}\n")
    parts += [f"--- {f.relative_to(root).as_posix()} ---\n{f.read_text('utf-8', 'replace').strip()}\n" for f in files]
    if not files:
        # Every crate this applies to offers MIT, so give its terms and name the authors.
        assert "MIT" in p["license"], p["name"]
        missing.append(p["name"])
        parts.append(f"Copyright (c) {', '.join(p['authors']) or p['name'] + ' contributors'}\n\n{MIT_TERMS}\n")

Path(sys.argv[1]).write_text("\n".join(parts), "utf-8")
print(f"{len(linked) - 1} crates; no license file shipped by: {', '.join(missing) or 'none'}")
