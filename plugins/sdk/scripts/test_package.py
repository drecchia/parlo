#!/usr/bin/env python3
"""Tests of package.py and new.py that build nothing.

    python plugins/sdk/scripts/test_package.py
"""

import contextlib
import hashlib
import io
import json
import subprocess
import sys
import tempfile
import tomllib
import unittest
import zipfile
from pathlib import Path

sys.dont_write_bytecode = True
import package  # noqa: E402

MANIFEST = """\
id = "you.first"
name = "Primeiro é este"
version = "{version}"
api = "0.1.0"
"""


class Packages(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.plugin = self.folder / "first"
        self.dist = self.plugin / "dist"
        (self.plugin / "tests").mkdir(parents=True)
        (self.plugin / "tests" / "hello.toml").write_text("about = 'x'\n", "utf-8")
        self.wasm = self.folder / "first.wasm"
        self.wasm.write_bytes(package.COMPONENT)

    def publish(self, version):
        """What package.py does once the plugin is built. Returns what it said."""
        text = MANIFEST.format(version=version)
        (self.plugin / "parlo-plugin.toml").write_text(text, "utf-8")
        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            unpacked = self.folder / "packages" / "you.first"
            archive = package.write(self.plugin, self.wasm, unpacked, self.dist)
            package.write_index(self.plugin, archive)
        return said.getvalue()

    def index(self):
        return json.loads((self.dist / "parlo-plugin.json").read_text("utf-8"))

    def test_the_index_describes_the_package_beside_it(self):
        self.publish("0.1.0")
        data = (self.dist / "you.first-0.1.0.parlo-plugin").read_bytes()
        expected = {
            "format": 1,
            "id": "you.first",
            "name": "Primeiro é este",
            "version": "0.1.0",
            "api": "0.1.0",
            "file": "you.first-0.1.0.parlo-plugin",
            "size": len(data),
            "sha256": hashlib.sha256(data).hexdigest(),
        }
        self.assertEqual(self.index(), expected)

    def test_stories_are_only_in_the_unpacked_folder(self):
        self.publish("0.1.0")
        with zipfile.ZipFile(self.dist / "you.first-0.1.0.parlo-plugin") as zipped:
            self.assertEqual(zipped.namelist(), ["parlo-plugin.toml", "plugin.wasm"])
        self.assertTrue((self.folder / "packages/you.first/tests/hello.toml").is_file())

    def test_a_new_version_takes_the_place_of_the_last_one_alone(self):
        self.publish("0.1.0")
        others = ["you.first-1-0.1.0.parlo-plugin", "you.other-0.1.0.parlo-plugin"]
        for name in others:
            (self.dist / name).write_bytes(b"")
        self.publish("0.2.0-beta.1")
        self.publish("0.2.0")
        there = sorted(path.name for path in self.dist.glob("*.parlo-plugin"))
        self.assertEqual(there, sorted(["you.first-0.2.0.parlo-plugin", *others]))

    def test_a_signature_does_not_outlive_its_package(self):
        self.assertNotIn("sign", self.publish("0.1.0"))
        signed = self.index() | {"key": "00", "signature": "00"}
        (self.dist / "parlo-plugin.json").write_text(json.dumps(signed), "utf-8")
        self.assertIn("sign it again", self.publish("0.1.0"))
        self.assertFalse({"key", "signature"} & set(self.index()))
        self.assertNotIn("sign", self.publish("0.1.0"))


class New(unittest.TestCase):
    def test_a_plugin_outside_reaches_the_sdk_and_parlos_compiler(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder).resolve() / "a" / "second"
            script = Path(__file__).with_name("new.py")
            subprocess.run(
                [sys.executable, script, "you.second", "Second", folder],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            cargo = tomllib.loads((folder / "Cargo.toml").read_text("utf-8"))
            sdk = folder / cargo["dependencies"]["parlo-plugin"]["path"]
            self.assertTrue((sdk / "Cargo.toml").samefile(package.ROOT / "plugins/sdk/parlo-plugin/Cargo.toml"))
            toolchain = tomllib.loads((folder / "rust-toolchain.toml").read_text("utf-8"))
            parlos = tomllib.loads((package.ROOT / "rust-toolchain.toml").read_text("utf-8"))
            self.assertEqual(toolchain["toolchain"]["channel"], parlos["toolchain"]["channel"])


if __name__ == "__main__":
    unittest.main()
