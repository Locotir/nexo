#!/usr/bin/env python3
"""Render the Homebrew formula, Scoop bucket file and WinGet manifests for one release.

usage: render.py VERSION SHA256SUMS OUTDIR
Writes OUTDIR/Formula/nexo.rb, OUTDIR/bucket/nexo.json and OUTDIR/packaging/winget/*.yaml.
"""
import pathlib
import sys

version, sums_file, out = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3])
here = pathlib.Path(__file__).resolve().parent / "templates"

sums = {}
for line in pathlib.Path(sums_file).read_text().splitlines():
    parts = line.split()
    if len(parts) == 2:
        sums[parts[1].lstrip("*")] = parts[0].lower()

assets = {
    "MACOS_AARCH64": "nexo-macos-aarch64",
    "MACOS_X86_64": "nexo-macos-x86_64",
    "LINUX_AARCH64": "nexo-linux-aarch64",
    "LINUX_X86_64": "nexo-linux-x86_64",
    "WINDOWS_AARCH64": "nexo-windows-aarch64.exe",
    "WINDOWS_X86_64": "nexo-windows-x86_64.exe",
}
values = {"VERSION": version}
for key, asset in assets.items():
    if asset not in sums:
        sys.exit(f"SHA256SUMS has no entry for {asset}")
    values[f"SHA_{key}"] = sums[asset]
    values[f"SHA_{key}_UPPER"] = sums[asset].upper()


def render(src, dst):
    text = src.read_text()
    for key, val in values.items():
        text = text.replace(f"@{key}@", val)
    if "@SHA_" in text or "@VERSION@" in text:
        sys.exit(f"unfilled placeholder in {src.name}")
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_text(text)


render(here / "nexo.rb.tpl", out / "Formula" / "nexo.rb")
render(here / "nexo.json.tpl", out / "bucket" / "nexo.json")
for tpl in sorted((here / "winget").glob("*.tpl")):
    render(tpl, out / "packaging" / "winget" / tpl.name[: -len(".tpl")])
