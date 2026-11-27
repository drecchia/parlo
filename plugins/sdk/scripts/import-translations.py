#!/usr/bin/env python3
"""Brings each feature's translations from its branch of Parlo.

    python plugins/sdk/scripts/import-translations.py <parlo checkout> [<plugin>...]

The plugin's texts are those of its manifest and of i18n/pt-BR.json. For every
language the branch has, i18n/<language>.json gets the texts the branch
translates, looked up as the branch does: the feature's own words, then the
app's, then those of Settings > Providers. A text the branch does not have stays
out and reads in English; one already in the file stays there.

It only reads the checkout, and can be run again.
"""

import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

PLUGINS = Path(__file__).resolve().parents[2]
FEATURES = [
    "call-transcription",
    "cross-account-forward",
    "external-tools",
    "http-api",
    "mcp",
    "message-history",
    "tone-guard",
    "transcription",
    "translation",
]
# The branches that are not feat/<plugin>.
BRANCHES = {"transcription": "remote-transcription"}
# Where a branch keeps Brazilian Portuguese in the code, as pairs.
TABLES = {"cross-account-forward": ["src/cross_forward/i18n.rs"]}
MAX_TRANSLATION = 4 * 1024
MAX_ALL = 4 * 1024 * 1024
# What Parlo's manifest.rs refuses in a translation, beside control characters.
HIDDEN = re.compile(
    "[\x00-\x1f\x7f-\x9f\u00ad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f"
    "\u200b\u200e\u200f\u2028-\u202e\u2060-\u206f\u2800\u3164\ufeff\uffa0\ufff0-\ufffb"
    "\U0001d159\U0001d173-\U0001d17a\U000e0000-\U000e0fff]"
)
STRING = r'"((?:[^"\\]|\\.)*)"'


class Branch:
    def __init__(self, checkout, feature):
        self.git = ["git", "-C", str(checkout)]
        self.feature = feature
        self.rev = f"origin/feat/{feature}"
        folders = [f"assets/{feature}/i18n", "assets/i18n", "assets/llm-providers/i18n"]
        if feature == "remote-transcription":  # the one that asks them the other way round
            folders[1:] = reversed(folders[1:])
        paths = self.run("ls-tree", "-r", "--name-only", self.rev, *folders).splitlines()
        # The first folder that has a text wins, so they are read last to first.
        self.languages = {}
        for folder in reversed(folders):
            for path in paths:
                name = path.removeprefix(folder + "/")
                if name.endswith(".po") and "/" not in name:
                    words = self.languages.setdefault(name.removesuffix(".po"), {})
                    words.update(read_po(self.show(path)))
        for path in TABLES.get(feature, []):
            self.languages["pt-BR"].update(read_table(self.show(path)))

    def run(self, *arguments):
        done = subprocess.run(self.git + list(arguments), stdout=subprocess.PIPE, check=True)
        return done.stdout.decode("utf-8")

    def show(self, path):
        return self.run("show", f"{self.rev}:{path}")


def rebrand(text):
    """The branches show upstream's name as Parlo's (src/brand.rs)."""
    return text.replace("ZapFast", "Parlo")


def read_po(text):
    """Finished entries without a context or a plural."""
    found = {}
    for block in re.split(r"\n\s*\n", text.replace("\r\n", "\n")):
        fields, last, fuzzy = {}, None, False
        for line in block.splitlines():
            if line.startswith("#,") and "fuzzy" in line:
                fuzzy = True
            entry = re.match(r'([a-z_\[\]0-9]+)\s+(".*")\s*$', line)
            if entry:
                last = entry[1]
                fields[last] = json.loads(entry[2])
            elif line.startswith('"') and last:
                fields[last] += json.loads(line)
        plain = set(fields) == {"msgid", "msgstr"}
        if plain and not fuzzy and fields["msgid"] and fields["msgstr"]:
            found[rebrand(fields["msgid"])] = rebrand(fields["msgstr"])
    return found


def read_table(source):
    table = re.search(r"const PT_BR[^=]*=\s*&\[(.*?)\n\];", source, re.S)
    if not table:
        sys.exit("a table of translations is not where it was")
    pairs = re.findall(rf"\(\s*{STRING},\s*{STRING},?\s*\)", table[1])
    return {json.loads(f'"{key}"'): json.loads(f'"{text}"') for key, text in pairs}


def texts_of(plugin):
    """Every English text the plugin shows, in no order."""
    texts = set()
    manifest = plugin / "parlo-plugin.toml"
    if manifest.is_file():
        manifest = tomllib.loads(manifest.read_text("utf-8"))
        texts |= {manifest["name"], manifest["description"]}
        for setting in manifest.get("settings", []):
            texts |= {setting[key] for key in ("label", "description") if key in setting}
    return texts | set(read_json(plugin / "i18n" / "pt-BR.json"))


def read_json(path):
    return json.loads(path.read_text("utf-8")) if path.is_file() else {}


def placeholders(text):
    return sorted(set(re.findall(r"\{[^{}]*\}", text)))


def fits(key, text):
    return (
        text.strip()
        and not HIDDEN.search(text)
        and len(text.encode("utf-8")) <= MAX_TRANSLATION
        and placeholders(key) == placeholders(text)
    )


def bring(checkout, name):
    plugin = PLUGINS / name
    texts = texts_of(plugin)
    if not texts:
        print(f"{name}: no texts yet")
        return
    print(f"{name}: {len(texts)} texts")
    size = 0
    for language, words in sorted(Branch(checkout, BRANCHES.get(name, name)).languages.items()):
        path = plugin / "i18n" / f"{language}.json"
        there = {key: text for key, text in read_json(path).items() if key in texts}
        brought = {key: words[key] for key in texts if key in words}
        unfit = [key for key, text in brought.items() if not fits(key, text)]
        for key in unfit:
            del brought[key]
        result = dict(sorted((there | brought).items()))
        if result:
            data = (json.dumps(result, ensure_ascii=False, indent=2) + "\n").encode("utf-8")
            size += len(data)
            path.parent.mkdir(exist_ok=True)
            path.write_bytes(data)
        out = len(texts) - len(brought)
        more = f" ({len(unfit)} that Parlo would refuse)" if unfit else ""
        kept = len(set(there) - set(brought))
        more += f"; {kept} kept as they were" if kept else ""
        print(f"  {language:8} {len(brought):4} brought, {out:4} left out{more}")
    if size > MAX_ALL:
        sys.exit(f"{name}: the translations are over 4 MiB together")


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    for name in sys.argv[2:] or FEATURES:
        if name not in FEATURES:
            sys.exit(f"{name}: not a feature with a branch")
        bring(Path(sys.argv[1]), name)


if __name__ == "__main__":
    main()
