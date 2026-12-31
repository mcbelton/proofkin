#!/usr/bin/env python3
"""Whether everything that changed between two commits is this package's version bump (#4838).

    python scripts/ci_version_bump.py --base <commit> --head <commit>

It prints `version_bump=true` or `version_bump=false`, the only line on standard output, and
the reason on standard error. It is true only when:

- exactly two files differ, the root Cargo.toml and Cargo.lock, both modified in place, with
  the same mode;
- one line of Cargo.toml differs: `version` in [package];
- one line of Cargo.lock differs: `version` of the [[package]] entry that has the package's
  name and no `source`;
- in both files the version went from the same old one to the same new one.

The files are compared byte for byte, so a changed comment, blank line or line ending is a
change too. Which `version` a changed line sets is told by parsing the files, not by its text:
a dependency can have the same version number.

Whatever it can't decide is false, with exit code 0, so that CI then runs everything: a
missing, empty or unknown commit, a git error, or a file it can't read or parse. It needs git
and Python 3.11 or newer (tomllib), and only the standard library.
"""

import argparse
import re
import subprocess
import sys

MANIFEST = "Cargo.toml"
LOCK = "Cargo.lock"
FILE_MODES = ("100644", "100755")
VERSION_LINE = re.compile(rb'(version[ \t]*=[ \t]*")([^"\\\r\n]+)("[^\n]*\n?)')


class NotABump(Exception):
    """Why the answer is false."""


def git(*args):
    done = subprocess.run(["git", "--no-replace-objects", *args], capture_output=True)
    if done.returncode != 0:
        error = done.stderr.decode("utf-8", "replace").strip()
        raise NotABump(f"git {args[0]} failed: {error!a}")
    return done.stdout


def commit(name, which):
    """The hash of the commit `name`."""
    if not name:
        raise NotABump(f"no {which} commit was given")
    if not name.startswith("-"):
        try:
            found = git("rev-parse", "--verify", "--quiet", name + "^{commit}")
        except NotABump:
            found = b""
        if re.fullmatch(rb"[0-9a-f]{40,64}\n", found):
            return found.decode("ascii").strip()
    raise NotABump(f"the {which} commit {name!a} isn't in this repository")


def changed_files(base, head):
    """The contents of Cargo.toml and Cargo.lock at both commits, as {path: (old, new)}, when
    they are all that differs."""
    # A submodule's own `ignore` setting would hide its change.
    options = ("-r", "-z", "--raw", "--no-abbrev", "--no-renames", "--ignore-submodules=none")
    fields = git("diff-tree", *options, base, head).split(b"\0")[:-1]
    entries = {}
    for entry, path in zip(fields[::2], fields[1::2], strict=True):
        entries[path.decode("utf-8", "surrogateescape")] = entry.decode("ascii").lstrip(":").split()
    for path in entries:
        if path not in (MANIFEST, LOCK):
            raise NotABump(f"{path!a} changed too")
    for path in (MANIFEST, LOCK):
        if path not in entries:
            raise NotABump(f"{path} didn't change")
        old_mode, new_mode, _, _, status = entries[path]
        if status != "M" or old_mode != new_mode or old_mode not in FILE_MODES:
            raise NotABump(f"{path} wasn't only modified: {status}, {old_mode} to {new_mode}")
    return {
        path: tuple(git("cat-file", "blob", blob) for blob in entry[2:4])
        for path, entry in entries.items()
    }


def changed_version(path, old, new):
    """The old and new version, when one line differs and it sets a `version`."""
    old_lines, new_lines = old.split(b"\n"), new.split(b"\n")
    if len(old_lines) != len(new_lines):
        raise NotABump(f"{path} has lines added or removed")
    changed = [pair for pair in zip(old_lines, new_lines) if pair[0] != pair[1]]
    if len(changed) != 1:
        raise NotABump(f"{path} has {len(changed)} changed lines, not one")
    before, after = (VERSION_LINE.fullmatch(line) for line in changed[0])
    if not (before and after) or before.group(1, 3) != after.group(1, 3):
        raise NotABump(f"{path}'s changed line isn't only a version")
    return before[2].decode("utf-8"), after[2].decode("utf-8")


def parse(path, text):
    import tomllib

    try:
        return tomllib.loads(text.decode("utf-8"))
    except ValueError as error:
        raise NotABump(f"{path} can't be parsed: {str(error)!a}") from error


def own_entry(lock, name):
    """The package's own entry in the parsed Cargo.lock."""
    own = [p for p in lock["package"] if p["name"] == name and "source" not in p]
    if len(own) != 1:
        raise NotABump(f"{LOCK} has {len(own)} entries named {name!a} without a source, not one")
    return own[0]


def check_bump(path, contents, versions, table):
    """Fails unless the version that `table` finds in the parsed file is all that changed."""
    old, new = (parse(path, text) for text in contents)
    before, after = table(old), table(new)
    if (before["version"], after["version"]) == versions:
        before["version"] = after["version"]
        if old == new:
            return
    raise NotABump(f"{path}'s changed line isn't this package's version")


def bump(base, head):
    """The old and new version of the bump; raises NotABump when it is anything else."""
    files = changed_files(commit(base, "base"), commit(head, "head"))
    versions = {path: changed_version(path, *files[path]) for path in (MANIFEST, LOCK)}
    check_bump(MANIFEST, files[MANIFEST], versions[MANIFEST], lambda doc: doc["package"])
    name = parse(MANIFEST, files[MANIFEST][1])["package"]["name"]
    check_bump(LOCK, files[LOCK], versions[LOCK], lambda doc: own_entry(doc, name))
    if versions[MANIFEST] != versions[LOCK]:
        raise NotABump(
            "the versions differ: "
            + ", ".join(f"{path} {old!a} to {new!a}" for path, (old, new) in versions.items())
        )
    return versions[MANIFEST]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0], allow_abbrev=False)
    # Optional, with optional values: an unset variable in a workflow gives false, not an error.
    parser.add_argument("--base", nargs="?", help="the commit to compare from")
    parser.add_argument("--head", nargs="?", help="the commit to compare to")
    args, unknown = parser.parse_known_args()
    try:
        if unknown:
            raise NotABump(f"unknown arguments: {unknown!a}")
        old, new = bump(args.base, args.head)
        answer, reason = "true", f"only this package's version changed, {old!a} to {new!a}"
    except NotABump as error:
        answer, reason = "false", str(error)
    except Exception as error:  # noqa: BLE001 - whatever goes wrong, CI runs everything
        answer, reason = "false", f"can't decide: {type(error).__name__}: {str(error)!a}"
    print(f"Not a version bump: {reason}" if answer == "false" else reason, file=sys.stderr)
    # No carriage return on Windows: the line goes into $GITHUB_OUTPUT.
    sys.stdout.reconfigure(newline="\n")
    print(f"version_bump={answer}")


if __name__ == "__main__":
    main()
