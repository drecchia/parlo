#!/usr/bin/env python3
"""Starts a plugin from plugins/sdk/template.

    python plugins/sdk/scripts/new.py <publisher>.<name> "<Name to show>" [<folder>]

Without a folder it goes to plugins/<name>/ of this repository. Any other place
works too; the folder must not exist yet, or be empty.
"""

import json
import os
import re
import shutil
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SDK = ROOT / "plugins" / "sdk"
PACKAGE = SDK / "scripts" / "package.py"
# Not a branch: the ones that hold the SDK are rewritten at every sync.
SHARING = """\
# A checkout of Parlo on this computer. To share the source, name a commit:
# parlo-plugin = { git = "https://github.com/drecchia/parlo", rev = "<commit>" }
"""
TOOLCHAIN = """\
[toolchain]
channel = "{channel}"
components = ["rustfmt", "clippy"]
targets = ["wasm32-wasip2"]
"""


def replace(path, *changes):
    text = path.read_text("utf-8")
    for old, new in changes:
        if old not in text:
            sys.exit(f"{path}: the template no longer has {old!r}")
        text = text.replace(old, new, 1)
    path.write_text(text, "utf-8", newline="\n")


def main():
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    plugin_id, name = sys.argv[1], sys.argv[2].strip()
    # A crate's name starts with a letter, which Parlo does not ask of an id.
    if not re.fullmatch(r"[a-z0-9-]+\.[a-z][a-z0-9-]*", plugin_id):
        sys.exit(f"{plugin_id!r}: write <publisher>.<name>, each of a-z, 0-9 and -")
    if not name:
        sys.exit("the name to show is empty")
    crate = plugin_id.split(".")[1]
    folder = Path(sys.argv[3]).resolve() if len(sys.argv) == 4 else ROOT / "plugins" / crate
    if folder.exists() and any(folder.iterdir()):
        sys.exit(f"{folder} is not empty")

    shutil.copytree(
        SDK / "template",
        folder,
        dirs_exist_ok=True,
        ignore=shutil.ignore_patterns("target", "Cargo.lock"),
    )
    try:
        sdk = Path(os.path.relpath(SDK / "parlo-plugin", folder)).as_posix()
    except ValueError:  # another drive of Windows
        sdk = (SDK / "parlo-plugin").as_posix()
    dependency = 'parlo-plugin = { path = "../parlo-plugin" }'
    reached = f'parlo-plugin = {{ path = "{sdk}" }}'
    # Inside, Parlo's own rust-toolchain.toml counts.
    if not folder.is_relative_to(ROOT):
        reached = SHARING + reached
        parlos = tomllib.loads((ROOT / "rust-toolchain.toml").read_text("utf-8"))
        text = TOOLCHAIN.format(channel=parlos["toolchain"]["channel"])
        (folder / "rust-toolchain.toml").write_text(text, "utf-8", newline="\n")
    replace(
        folder / "Cargo.toml",
        ('name = "hello"', f'name = "{crate}"'),
        (dependency, reached),
    )
    # A JSON string is also a TOML one.
    replace(
        folder / "parlo-plugin.toml",
        ('id = "example.hello"', f'id = "{plugin_id}"'),
        ('name = "Hello"', f"name = {json.dumps(name, ensure_ascii=False)}"),
    )
    print(f"{folder}: change src/lib.rs, then")
    print(f'python "{PACKAGE}" "{folder}"')


if __name__ == "__main__":
    main()
