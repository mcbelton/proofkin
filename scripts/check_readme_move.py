#!/usr/bin/env python3
"""Check that moving the README's reference into docs/ lost no text (#3205).

Reads README.md from the git revision given (the commit before the move) and looks for each
of its paragraphs in the working tree's README.md or a page of docs/. A paragraph is a run of
lines between blank lines. Paragraphs are compared with link targets ignored (a link counts
as its text) and with heading levels ignored, since a heading moves up a level or two on its
page. Prints each paragraph it doesn't find, with its line in the old README, and fails if
there is any.

Usage: python scripts/check_readme_move.py REV
"""

import glob
import re
import subprocess
import sys

LINK_TARGET = re.compile(r"\]\(\s*(?:<[^>]*>|(?:[^()\s]|\([^()\s]*\))*)(?:\s+\"[^\"]*\")?\s*\)")
HEADING = re.compile(r"^ {0,3}#{1,6}(?:[ \t]+|$)")


def normalize(par):
    lines = [HEADING.sub("", line.rstrip()) for line in par]
    text = "\n".join(lines)
    text = LINK_TARGET.sub("]", text)
    return text.replace("[", "").replace("]", "")


def paragraphs(text):
    """(first line number, lines) of each paragraph."""
    out = []
    cur = []
    start = 0
    for n, line in enumerate(text.split("\n"), 1):
        if line.strip():
            if not cur:
                start = n
            cur.append(line)
        elif cur:
            out.append((start, cur))
            cur = []
    if cur:
        out.append((start, cur))
    return out


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__.strip().split("\n")[-1])
    rev = sys.argv[1]
    old = subprocess.run(
        ["git", "show", f"{rev}:README.md"], check=True, capture_output=True
    ).stdout.decode("utf-8")
    found = set()
    for path in ["README.md", *sorted(glob.glob("docs/**/*.md", recursive=True))]:
        with open(path, encoding="utf-8") as f:
            for _, par in paragraphs(f.read()):
                found.add(normalize(par))
    checked = missing = 0
    for line, par in paragraphs(old):
        checked += 1
        if normalize(par) not in found:
            missing += 1
            print(f"README.md:{line} at {rev} is in neither README.md nor docs/:")
            for text in par:
                print(f"    {text}")
    print(f"{checked} paragraphs checked, {missing} not found")
    sys.exit(1 if missing else 0)


if __name__ == "__main__":
    main()
