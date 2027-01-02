#!/usr/bin/env python3
"""Builds plugins into what Parlo loads.

    python plugins/sdk/scripts/package.py ../my-plugin
    python plugins/sdk/scripts/package.py ../mine/first ../mine/second --repository ../mine
    python plugins/sdk/scripts/package.py plugins/translation
    python plugins/sdk/scripts/package.py --all --out <folder>

A plugin is a folder with a parlo-plugin.toml, in this repository or anywhere
else; --all is every plugins/*/parlo-plugin.toml of this one. Each gives:

    <id>/                         for the development folder, with its tests/
    <id>-<version>.parlo-plugin   the same files, zipped

The first goes to packages/ in the target folder: CARGO_TARGET_DIR when it is
set, else target/plugins/ for a plugin of this repository, else the plugin's
target/. The package goes to dist/ in the repository its author publishes: the
plugin's folder, or the one --repository names for several plugins. There, this
also writes

    parlo-plugins.json            what Parlo reads to install the plugins of the
                                  repository and to update them

and keeps what it says of other plugins and of earlier versions, whose packages
stay too. Commit both. With a signature beside it, parlo-plugins.sig, sign again
after each change.

With --out the packages only go to that folder, and take the place of earlier
versions there. So do those of this repository without it, which come with Parlo
and stay beside the first.

On one system, the same sources and compiler give the same bytes while the SDK
stays in the same folder. --locked fails instead of changing a Cargo.lock.
"""

import argparse
import copy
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
INDEX = "parlo-plugins.json"
SIGNATURE = "parlo-plugins.sig"
MAX_ICON = 4096
# The largest `serial` Parlo reads. An index that has it already is followed by
# others with the same, which Parlo takes too.
MAX_SERIAL = 2**53 - 1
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


def write(plugin, wasm, folder, out, published=False):
    """Writes the package twice, and returns the zipped one. What was published
    beside it stays."""
    manifest = read_manifest(plugin)
    contents = files(plugin, wasm)
    if folder.exists():
        shutil.rmtree(folder)
    out.mkdir(parents=True, exist_ok=True)
    if not published:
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


def described(plugin, manifest):
    """What the index says of a plugin to choose by."""
    entry = {name: manifest[name] for name in ("id", "name", "description")}
    translated = {}
    for path in sorted((plugin / "i18n").glob("*.json")):
        texts = json.loads(path.read_text("utf-8"))
        own = {name: texts.get(manifest[name]) for name in ("name", "description")}
        translated[path.stem] = {name: text for name, text in own.items() if text}
    translated = {locale: own for locale, own in translated.items() if own}
    if translated:
        entry["i18n"] = translated
    if "icon" in manifest:
        icon = (plugin / manifest["icon"]).read_text("utf-8").strip()
        if len(icon.encode()) <= MAX_ICON:
            entry["icon"] = icon
        else:
            print(f"{manifest['icon']} is larger than {MAX_ICON} bytes: the list goes without it")
    return entry


def write_index(plugin, archive, repository):
    """Has the repository's index name this package."""
    manifest = read_manifest(plugin)
    data = archive.read_bytes()
    release = {
        "version": manifest["version"],
        "api": manifest["api"],
        "file": archive.relative_to(repository).as_posix(),
        "size": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
    }
    path = repository / INDEX
    index = {"format": 1, "name": manifest["name"], "serial": 0, "plugins": []}
    if path.is_file():
        index = json.loads(path.read_text("utf-8"))
        if index["format"] != 1:
            sys.exit(f"{path} is of a later format than this script writes")
    before = copy.deepcopy(index)

    plugins = index["plugins"]
    known = next((one for one in plugins if one["id"] == manifest["id"]), None)
    if known is None:
        known = {"versions": []}
        plugins.append(known)
    versions = known.pop("versions")
    # What only the author knows stays as they wrote it.
    kept = {"experimental": known["experimental"]} if "experimental" in known else {}
    same = next((one for one in versions if one["version"] == release["version"]), None)
    last = same or (versions[0] if versions else {})
    if "needs" in last:
        release["needs"] = last["needs"]
    if same is None:
        versions.insert(0, release)
    else:
        if same["sha256"] != release["sha256"]:
            print(
                f"{release['version']} was there with other content: if you published it, "
                "nobody can install this one. Raise `version` instead"
            )
        versions[versions.index(same)] = release
    known.clear()
    known.update(described(plugin, manifest) | kept | {"versions": versions})

    if index == before:
        return
    index["serial"] = min(index["serial"] + 1, MAX_SERIAL)
    if index["serial"] == MAX_SERIAL:
        print(f"{MAX_SERIAL} is the last `serial` there is: every later index keeps it")
    text = json.dumps(index, ensure_ascii=False, indent=2) + "\n"
    path.write_text(text, "utf-8", newline="\n")
    print(path)
    if (repository / SIGNATURE).is_file():
        print(f"sign {INDEX} again, or Parlo takes nothing from here")


def package(plugin, given):
    packages = target_folder(plugin) / "packages"
    repository = given.repository
    if not repository and not given.out and not plugin.is_relative_to(ROOT):
        repository = plugin
    out = repository / "dist" if repository else given.out or packages
    crate = plugin / "component"
    wasm = build(plugin, crate if crate.is_dir() else plugin, given.locked)
    if not wasm.read_bytes().startswith(COMPONENT):
        sys.exit(f"{wasm} is not a component")
    folder = packages / read_manifest(plugin)["id"]
    archive = write(plugin, wasm, folder, out, published=bool(repository))
    print(f"{folder}: plugin.wasm {wasm.stat().st_size:,} bytes")
    print(f"{archive}: {archive.stat().st_size:,} bytes", flush=True)
    if repository:
        write_index(plugin, archive, repository)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("plugin", nargs="*", type=Path, help="a plugin's folder")
    parser.add_argument("--all", action="store_true", help="every plugin of this repository")
    where = parser.add_mutually_exclusive_group()
    where.add_argument("--out", type=Path, help="where the packages go, and nothing else")
    where.add_argument(
        "--repository", type=Path, help="the folder you publish, with several plugins"
    )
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
    if given.repository:
        given.repository = given.repository.resolve()
    if not plugins:
        print(f"no plugins in {ROOT / 'plugins'}")
    for plugin in plugins:
        package(plugin, given)


if __name__ == "__main__":
    main()
