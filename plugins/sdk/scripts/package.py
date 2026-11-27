#!/usr/bin/env python3
"""Builds plugins into what Parlo loads.

    python plugins/sdk/scripts/package.py ../my-plugin
    python plugins/sdk/scripts/package.py plugins/translation
    python plugins/sdk/scripts/package.py --all --out <folder>

A plugin is a folder with a parlo-plugin.toml, in this repository or anywhere
else; --all is every plugins/*/parlo-plugin.toml of this one. Each gives:

    <id>/                         for the development folder, with its tests/
    <id>-<version>.parlo-plugin   the same files, zipped
    parlo-plugin.json             what Parlo reads to install and update the
                                  plugin from a GitHub repository

The first goes to packages/ in the target folder: CARGO_TARGET_DIR when it is
set, else target/plugins/ for a plugin of this repository, else the plugin's
target/. The other two go to --out, or to the plugin's dist/, which its author
commits; what an earlier version left there goes. A plugin of this repository
comes with Parlo: without --out its package stays beside the first, and there is
no parlo-plugin.json, as there is none for several plugins in one folder.

A parlo-plugin.json that was signed has to be signed again after each run: the
signature is of one package.

On one system, the same sources and compiler give the same bytes while the SDK
stays in the same folder. --locked fails instead of changing a Cargo.lock.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
TRIPLE = "wasm32-wasip2"
INDEX = "parlo-plugin.json"
COMPONENT = b"\0asm\x0d\0\x01\0"
# Small rather than fast: a plugin mostly waits for the host.
PROFILE = {
    "CARGO_PROFILE_RELEASE_OPT_LEVEL": "s",
    "CARGO_PROFILE_RELEASE_LTO": "fat",
    "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "1",
    "CARGO_PROFILE_RELEASE_PANIC": "abort",
    "CARGO_PROFILE_RELEASE_STRIP": "true",
}


def target_folder(plugin):
    inside = plugin.is_relative_to(ROOT)
    default = ROOT / "target" / "plugins" if inside else plugin / "target"
    return Path(os.environ.get("CARGO_TARGET_DIR", default)).resolve()


def cargo_env(plugin):
    # Panic messages name source files. Without this they would carry the
    # folders, and the user name, of whoever built the plugin.
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    folders = {home: "/cargo", ROOT: "/parlo"}
    if not plugin.is_relative_to(ROOT):
        folders[plugin] = "/plugin"
    flags = [f"--remap-path-prefix={folder}={name}" for folder, name in folders.items()]
    return (
        os.environ
        | PROFILE
        | {
            "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags),
            "CARGO_TARGET_DIR": str(target_folder(plugin)),
        }
    )


def add_target(crate):
    """Parlo's own rust-toolchain.toml does not ask for WebAssembly."""
    library = subprocess.run(
        ["rustc", "--print", "target-libdir", "--target", TRIPLE],
        cwd=crate,
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    )
    if Path(library.stdout.strip()).is_dir():
        return
    if not shutil.which("rustup"):
        sys.exit(f"this Rust has no {TRIPLE} target, and there is no rustup to add it")
    subprocess.run(["rustup", "target", "add", TRIPLE], cwd=crate, check=True)


def build(plugin, crate, locked):
    """Builds the crate's component and returns its path."""
    add_target(crate)
    built = subprocess.run(
        ["cargo", "build", "--release", "--target", TRIPLE]
        + ["--manifest-path", str(crate / "Cargo.toml")]
        + ["--message-format", "json-render-diagnostics"]
        + (["--locked"] if locked else []),
        cwd=crate,
        env=cargo_env(plugin),
        stdout=subprocess.PIPE,
    )
    if built.returncode:
        sys.exit(f"{plugin}: cargo could not build it")
    for line in built.stdout.splitlines():
        message = json.loads(line)
        if message["reason"] != "compiler-artifact":
            continue
        if Path(message["manifest_path"]).parent != crate:
            continue
        for name in message["filenames"]:
            if name.endswith(".wasm"):
                return Path(name)
    sys.exit(f"{crate}: no .wasm was built; is it a cdylib?")


def files(plugin, wasm):
    """What goes into the package: path inside it, and the file."""
    found = {"parlo-plugin.toml": plugin / "parlo-plugin.toml", "plugin.wasm": wasm}
    for folder in ("i18n", "assets"):
        for path in (plugin / folder).rglob("*"):
            if path.is_file():
                found[path.relative_to(plugin).as_posix()] = path
    for name in ("README.md", "LICENSE"):
        if (plugin / name).is_file():
            found[name] = plugin / name
    if plugin.is_relative_to(ROOT):
        found.setdefault("LICENSE", ROOT / "LICENSE")
    return dict(sorted(found.items()))


def clear(out, plugin_id):
    """Removes the plugin's earlier packages, of any version."""
    # An id has one dot, so a longer id never reads as this one and a version.
    earlier = re.compile(re.escape(plugin_id) + r"-\d+\.\d+\.\d+.*\.parlo-plugin")
    for path in out.iterdir():
        if earlier.fullmatch(path.name):
            path.unlink()


def write(plugin, wasm, folder, out):
    """Writes the package twice, and returns the zipped one."""
    manifest = read_manifest(plugin)
    contents = files(plugin, wasm)
    if folder.exists():
        shutil.rmtree(folder)
    out.mkdir(parents=True, exist_ok=True)
    clear(out, manifest["id"])
    archive = out / f"{manifest['id']}-{manifest['version']}.parlo-plugin"
    with zipfile.ZipFile(archive, "w") as zipped:
        for path, source in contents.items():
            data = source.read_bytes()
            (folder / path).parent.mkdir(parents=True, exist_ok=True)
            (folder / path).write_bytes(data)
            # A fixed date and mode, whatever the disk says.
            entry = zipfile.ZipInfo(path, (1980, 1, 1, 0, 0, 0))
            entry.compress_type = zipfile.ZIP_DEFLATED
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            zipped.writestr(entry, data)
    # Parlo does not load these; `parlo plugin test` runs them.
    if (plugin / "tests").is_dir():
        shutil.copytree(plugin / "tests", folder / "tests")
    return archive


def read_manifest(plugin):
    return tomllib.loads((plugin / "parlo-plugin.toml").read_text("utf-8"))


def write_index(plugin, archive):
    manifest = read_manifest(plugin)
    data = archive.read_bytes()
    index = {
        "format": 1,
        "id": manifest["id"],
        "name": manifest["name"],
        "version": manifest["version"],
        "api": manifest["api"],
        "file": archive.name,
        "size": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
    }
    path = archive.parent / INDEX
    signed = path.is_file() and "key" in json.loads(path.read_text("utf-8"))
    text = json.dumps(index, ensure_ascii=False, indent=2) + "\n"
    path.write_text(text, "utf-8", newline="\n")
    print(path)
    if signed:
        print(f"{INDEX} was signed: sign it again, or nobody who has the plugin can update it")


def package(plugin, given, alone):
    inside = plugin.is_relative_to(ROOT)
    packages = target_folder(plugin) / "packages"
    out = given.out or (packages if inside else plugin / "dist")
    # A folder has one index, so it is for one plugin.
    indexed = alone and out != packages
    crate = plugin / "component"
    wasm = build(plugin, crate if crate.is_dir() else plugin, given.locked)
    if not wasm.read_bytes().startswith(COMPONENT):
        sys.exit(f"{wasm} is not a component")
    folder = packages / read_manifest(plugin)["id"]
    archive = write(plugin, wasm, folder, out)
    print(f"{folder}: plugin.wasm {wasm.stat().st_size:,} bytes")
    print(f"{archive}: {archive.stat().st_size:,} bytes", flush=True)
    if indexed:
        write_index(plugin, archive)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("plugin", nargs="*", type=Path, help="a plugin's folder")
    parser.add_argument("--all", action="store_true", help="every plugin of this repository")
    parser.add_argument("--out", type=Path, help="where the packages go")
    parser.add_argument("--locked", action="store_true", help="keep each Cargo.lock as it is")
    given = parser.parse_args()
    if given.all == bool(given.plugin):
        parser.error("give the folders of plugins, or --all")

    plugins = [folder.resolve() for folder in given.plugin]
    if given.all:
        plugins = sorted(path.parent for path in ROOT.glob("plugins/*/parlo-plugin.toml"))
    for plugin in plugins:
        if not (plugin / "parlo-plugin.toml").is_file():
            sys.exit(f"{plugin}: no parlo-plugin.toml there")
    if given.out:
        given.out = given.out.resolve()
        given.out.mkdir(parents=True, exist_ok=True)
    if not plugins:
        print(f"no plugins in {ROOT / 'plugins'}")
    alone = not given.all and (len(plugins) == 1 or not given.out)
    for plugin in plugins:
        package(plugin, given, alone)


if __name__ == "__main__":
    main()
