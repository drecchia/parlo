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
description = "Says hello."
api = "0.1.0"
icon = "assets/icon.svg"
"""
ICON = "<svg/>"


class Packages(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.plugin = self.folder / "first"
        self.dist = self.plugin / "dist"
        (self.plugin / "tests").mkdir(parents=True)
        (self.plugin / "tests" / "hello.toml").write_text("about = 'x'\n", "utf-8")
        for name, text in {
            "assets/icon.svg": ICON,
            "i18n/de.json": '{"Says hello.": "Sagt hallo."}',
            "i18n/fr.json": '{"Something else": "Autre chose"}',
        }.items():
            (self.plugin / name).parent.mkdir(exist_ok=True)
            (self.plugin / name).write_text(text, "utf-8")
        self.wasm = self.folder / "first.wasm"
        self.wasm.write_bytes(package.COMPONENT)

    def publish(self, version, plugin_id="you.first", repository=None):
        """What package.py does once the plugin is built. Returns what it said."""
        repository = repository or self.plugin
        text = MANIFEST.format(version=version).replace("you.first", plugin_id)
        (self.plugin / "parlo-plugin.toml").write_text(text, "utf-8")
        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            unpacked = self.folder / "packages" / plugin_id
            dist = repository / "dist"
            archive = package.write(self.plugin, self.wasm, unpacked, dist, published=True)
            package.write_index(self.plugin, archive, repository)
        return said.getvalue()

    def index(self, repository=None):
        path = (repository or self.plugin) / "parlo-plugins.json"
        return json.loads(path.read_text("utf-8"))

    def test_the_index_describes_the_package(self):
        self.publish("0.1.0")
        data = (self.dist / "you.first-0.1.0.parlo-plugin").read_bytes()
        expected = {
            "format": 1,
            "name": "Primeiro é este",
            "serial": 1,
            "plugins": [
                {
                    "id": "you.first",
                    "name": "Primeiro é este",
                    "description": "Says hello.",
                    "i18n": {"de": {"description": "Sagt hallo."}},
                    "icon": ICON,
                    "versions": [
                        {
                            "version": "0.1.0",
                            "api": "0.1.0",
                            "file": "dist/you.first-0.1.0.parlo-plugin",
                            "size": len(data),
                            "sha256": hashlib.sha256(data).hexdigest(),
                        }
                    ],
                }
            ],
        }
        self.assertEqual(self.index(), expected)

    def test_stories_are_only_in_the_unpacked_folder(self):
        self.publish("0.1.0")
        with zipfile.ZipFile(self.dist / "you.first-0.1.0.parlo-plugin") as zipped:
            self.assertFalse([name for name in zipped.namelist() if "tests" in name])
        self.assertTrue((self.folder / "packages/you.first/tests/hello.toml").is_file())

    def test_out_of_a_repository_a_new_version_takes_the_place_of_the_last_one_alone(self):
        self.publish("0.1.0")
        others = ["you.first-1-0.1.0.parlo-plugin", "you.other-0.1.0.parlo-plugin"]
        for name in others:
            (self.dist / name).write_bytes(b"")
        package.clear(self.dist, "you.first")
        there = sorted(path.name for path in self.dist.glob("*.parlo-plugin"))
        self.assertEqual(there, sorted(others))

    def test_what_was_published_stays(self):
        self.publish("0.1.0")
        index = self.index()
        index["name"] = "Mine"
        index["plugins"][0]["experimental"] = True
        index["plugins"][0]["versions"][0]["needs"] = ["option:hook.sender@1"]
        (self.plugin / "parlo-plugins.json").write_text(json.dumps(index), "utf-8")
        # Nothing new is nothing to publish.
        self.publish("0.1.0")
        self.assertEqual(self.index(), index)

        self.publish("0.2.0")
        now = self.index()
        self.assertEqual((now["name"], now["serial"]), ("Mine", 2))
        (plugin,) = now["plugins"]
        self.assertTrue(plugin["experimental"])
        self.assertEqual([one["version"] for one in plugin["versions"]], ["0.2.0", "0.1.0"])
        self.assertEqual(plugin["versions"][0]["needs"], ["option:hook.sender@1"])
        for one in plugin["versions"]:
            self.assertTrue((self.plugin / one["file"]).is_file())

        self.wasm.write_bytes(package.COMPONENT + b"more")
        self.assertIn("Raise `version`", self.publish("0.2.0"))
        self.assertEqual(self.index()["serial"], 3)

    def test_the_serial_never_passes_what_parlo_reads(self):
        self.publish("0.1.0")
        index = self.index()
        index["serial"] = 2**64 - 1
        (self.plugin / "parlo-plugins.json").write_text(json.dumps(index), "utf-8")
        for version in ("0.2.0", "0.3.0"):
            self.assertIn("the last `serial`", self.publish(version))
            self.assertEqual(self.index()["serial"], package.MAX_SERIAL)

    def test_several_plugins_share_a_repository(self):
        for plugin_id in ("you.first", "you.second"):
            self.publish("0.1.0", plugin_id, self.folder)
        ids = [one["id"] for one in self.index(self.folder)["plugins"]]
        self.assertEqual(ids, ["you.first", "you.second"])
        self.assertTrue((self.folder / "dist/you.second-0.1.0.parlo-plugin").is_file())

    def test_a_signature_has_to_be_made_again(self):
        self.assertNotIn("sign", self.publish("0.1.0"))
        (self.plugin / "parlo-plugins.sig").write_text("{}", "utf-8")
        self.assertNotIn("sign", self.publish("0.1.0"))
        self.assertIn("sign parlo-plugins.json again", self.publish("0.2.0"))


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
