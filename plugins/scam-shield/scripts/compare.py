#!/usr/bin/env python3
"""Compares the rules of a commit with those of the working tree.

    python plugins/scam-shield/scripts/compare.py <commit>

Runs both over every message of today's corpus and prints how many went from each
level to each. Ends with 1 when a harmful message went from warned to silent, or
a harmless one from silent to high, unless ALLOWED says why. Messages are named
by their set and place only, since those of `unseen` are not to be read.
"""

import subprocess
import sys
import tarfile
import tempfile
from collections import Counter
from io import BytesIO
from pathlib import Path

PLUGIN = Path(__file__).resolve().parents[1]
ROOT = PLUGIN.parents[1]
LEVELS = ["silent", "attention", "high"]
# (kind, set, place): the rule, and why it is right.
ALLOWED = {}


def levels(plugin):
    out = subprocess.run(
        ["cargo", "run", "-q", "--release", "-p", "scam-shield-core", "--example", "levels"],
        cwd=plugin,
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    ).stdout
    rows = (line.rsplit(" ", 1) for line in out.splitlines())
    return {tuple(message.split(" ")): level for message, level in rows}


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    with tempfile.TemporaryDirectory(dir=PLUGIN / "target") as folder:
        kept = ["plugins/scam-shield", "plugins/sdk"]
        archive = subprocess.run(
            ["git", "archive", sys.argv[1], *kept], cwd=ROOT, stdout=subprocess.PIPE, check=True
        ).stdout
        tarfile.open(fileobj=BytesIO(archive)).extractall(folder, filter="data")
        old = Path(folder) / "plugins" / "scam-shield"
        # Today's messages, with the rules of then.
        for file in ["core/examples/levels.rs", *(
            f"core/tests/corpus/{name}.rs" for name in ["named", "reviewed", "seen", "tuned", "unseen"]
        )]:
            (old / file).parent.mkdir(parents=True, exist_ok=True)
            (old / file).write_bytes((PLUGIN / file).read_bytes())
        before = levels(old)
    now = levels(PLUGIN)
    assert before.keys() == now.keys()

    wrong = []
    for kind, forbidden in [
        ("harmless", lambda a, b: a == "silent" and b == "high"),
        ("harmful", lambda a, b: a != "silent" and b == "silent"),
    ]:
        moves = Counter((before[m], now[m]) for m in now if m[0] == kind)
        print(f"\n{kind}, {sum(moves.values())} messages")
        print("| before | " + " | ".join(f"now {level}" for level in LEVELS) + " |")
        print("|---|---|---|---|")
        for a in LEVELS:
            print(f"| {a} | " + " | ".join(str(moves[a, b]) for b in LEVELS) + " |")
        wrong += [m for m in now if m[0] == kind and forbidden(before[m], now[m])]
    print()
    for message in wrong:
        why = ALLOWED.get(message)
        print(*message, before[message], "->", now[message], why or "NOT EXPLAINED")
    sys.exit(any(message not in ALLOWED for message in wrong))


if __name__ == "__main__":
    main()
