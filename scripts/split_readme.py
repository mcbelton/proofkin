#!/usr/bin/env python3
"""Move the reference out of README.md into docs/, one page per area (#3205).

The text moves as it is. The script reads README.md and docs/ from a git revision (the
commit before the move, HEAD by default) and writes the working tree, so running it again
on the same revision gives the same files:

- it splits README.md at its headings and writes each moved part to its page (PAGES);
- a page that holds one section makes that section's heading its H1, and the headings
  under it move up with it; a page of several sections gets a title of its own, and their
  headings move up so the highest is `##`; a part added to an existing page goes at its end
  as a `##` section of its own;
- an `<a id="...">` line just above a heading moves with that heading;
- it maps each old anchor (GitHub's heading anchors and the explicit `<a id>`s) to its new
  page and anchor, worked out per page as GitHub does (lowercase, punctuation dropped,
  spaces to hyphens, -1, -2 for repeated headings);
- it rewrites every link to a moved section in README.md and docs/**/*.md, and every
  relative link in the moved text, relative to the file that now holds it; links in code
  blocks and code spans stay as they are;
- README.md keeps its opening, Develop Proofkin itself with its Quick start, and License.
  Each other `##` heading stays, with one line that links its page (`## Run` lists its
  pages), so the old top-level anchors still land next to the right link;
- last, it checks every relative link and anchor in README.md and docs/**/*.md, and fails
  on any that doesn't resolve.

Usage: python scripts/split_readme.py [--base REV]
"""

import argparse
import posixpath
import re
import subprocess
import sys
import unicodedata

KEEP = "README.md"
RUN = "run"

INSTALL = "docs/install.md"
DEVELOP = "docs/develop.md"
LAYOUT = "docs/layout.md"
ACCOUNTS = "docs/accounts-and-profiles.md"
P2P = "docs/internet-p2p.md"
COMMANDS = "docs/commands.md"
PLANS = "docs/plans.md"
PULLS = "docs/pull-request-steps.md"
EDD = "docs/evidence-driven-development.md"
LIFECYCLE = "docs/lifecycle.md"
IDEA = "docs/from-an-idea.md"
SPECS = "docs/specs-and-design.md"
WEB_UI = "docs/web-ui.md"
CONNECT = "docs/connect-other-agents.md"
WORK_IQ = "docs/work-iq.md"
LEAD = "docs/lead-sessions.md"
STAND_IN = "docs/stand-in.md"
INBOX = "docs/inbox.md"
SECURITY = "docs/security-model.md"
TROUBLE = "docs/troubleshooting.md"

# Where each `##` section of the README goes, in the README's order.
TOP = {
    "Install (no source code or Rust needed)": INSTALL,
    "Develop Proofkin itself": KEEP,
    "Requirements": DEVELOP,
    "Setup on Windows": DEVELOP,
    "Setup on Linux / macOS": DEVELOP,
    "Install the bridge (Claude and Codex SDKs)": DEVELOP,
    "Releasing": DEVELOP,
    "Accounts and profiles": ACCOUNTS,
    "Internet P2P": P2P,
    "Verify the setup": DEVELOP,
    "Run": RUN,
    "Web UI": WEB_UI,
    "Connect other agents (MCP and A2A)": CONNECT,
    "Microsoft 365 work context (Work IQ)": WORK_IQ,
    "Lead sessions": LEAD,
    "Stand-in": STAND_IN,
    "Inbox": INBOX,
    "Security model": SECURITY,
    "Test": DEVELOP,
    "Evidence-driven development": DEVELOP,
    "Troubleshooting": TROUBLE,
    "Layout": LAYOUT,
    "License": KEEP,
}

# Where each `###` section of Run goes. Run's own text, before its first `###`, opens
# docs/commands.md.
RUN_PARTS = {
    "Commands": COMMANDS,
    "Audit log": COMMANDS,
    "Cancelling tasks": COMMANDS,
    "Squads and plans": PLANS,
    "Microsoft 365 search in a step (`workiq=`)": PLANS,
    "Asking Microsoft 365 in a step (`@workiq`)": PLANS,
    "Making Microsoft 365 changes in a plan (`@workiq apply=`)": PLANS,
    "Team steps: handing work down a level": PLANS,
    "Pull request steps: opening the pull request from the plan": PULLS,
    "Projects: an app of several repositories": PLANS,
    "Scheduled plans": PLANS,
    "Evidence-driven development with agents": EDD,
    "The lifecycle: from a fresh project to operations": LIFECYCLE,
    "From an idea": IDEA,
    "Spec-driven development": SPECS,
    "Spec Kit and OpenSpec": SPECS,
    "Design and reviews": SPECS,
    "Running checks on demand": COMMANDS,
    "End-to-end UX tests (`e2e`)": COMMANDS,
    "Performance tests (`perf`)": COMMANDS,
    "Options": COMMANDS,
}

# Pages of several sections: their title and the line under it, with links written as the
# README writes them. Neither repeats a heading.
MULTI = {
    DEVELOP: (
        "Develop Proofkin",
        "How to build, test and release Proofkin from its source. The\n"
        "[Quick start](#quick-start-windows-after-setup) is on the front page.",
    ),
    COMMANDS: ("Run: commands and options", None),
    PLANS: ("Plans", None),
    SPECS: ("Specs and design", None),
}

# Pages that exist: the moved part goes at their end.
APPEND = {IDEA, WORK_IQ, STAND_IN, INBOX, TROUBLE}

# How README.md's `## Run` lists its pages, in this order.
RUN_INDEX = [
    (COMMANDS, "Commands, the audit log, cancelling tasks, checks on demand and options"),
    (PLANS, "Squads and plans, Microsoft 365 in a step, team steps, projects and schedules"),
    (PULLS, "Pull request steps"),
    (EDD, "Evidence-driven development with agents"),
    (LIFECYCLE, "The lifecycle: from a fresh project to operations"),
    (IDEA, "From an idea"),
    (SPECS, "Spec-driven development, Spec Kit and OpenSpec, design and reviews"),
]

# Text fixed as it moves: (old text, new text), each found exactly once in the README.
README_FIXES = [
    # An example in a list of what Markdown shows, not a link to anywhere.
    ("[links](https://...)", "links"),
]

# Links broken before the move: (file, old anchor) -> the anchor it means.
ANCHOR_FIXES = {
    ("docs/ci-fix-logs.md", "a-run-that-goes-on"): "when-the-failed-jobs-run-is-still-going",
}

REPO_URL = "https://github.com/mcbelton/proofkin"

FENCE = re.compile(r"^\s*(`{3,}|~{3,})")
HEADING = re.compile(r"^( {0,3})(#{1,6})([ \t]+|$)(.*)$")
EXPLICIT_ID = re.compile(r"<a\s+(?:id|name)=\"([^\"]+)\"")
SCHEME = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:|^//")


def git(*args):
    out = subprocess.run(["git", *args], check=True, capture_output=True)
    return out.stdout.decode("utf-8")


def code_lines(lines):
    """For each line, whether it is part of a fenced code block (fences included)."""
    inside = []
    fence = None
    for line in lines:
        m = FENCE.match(line)
        if fence is None:
            if m:
                fence = m.group(1)
                inside.append(True)
                continue
            inside.append(False)
        else:
            inside.append(True)
            s = line.strip()
            if m and s.startswith(fence) and s.strip(fence[0]) == "":
                fence = None
    return inside


def headings(text):
    """(line index, level, text) of each ATX heading outside code blocks."""
    lines = text.split("\n")
    out = []
    for i, (line, code) in enumerate(zip(lines, code_lines(lines))):
        if code:
            continue
        m = HEADING.match(line)
        if m:
            out.append((i, len(m.group(2)), m.group(4)))
    return out


def explicit_ids(text):
    lines = text.split("\n")
    out = []
    for i, (line, code) in enumerate(zip(lines, code_lines(lines))):
        if code:
            continue
        for start, end in prose_spans(line):
            for m in EXPLICIT_ID.finditer(line, start, end):
                out.append((i, m.group(1)))
    return out


def heading_text(raw):
    t = re.sub(r"[ \t]+#+[ \t]*$", "", raw).strip()
    if re.fullmatch(r"#+", t):
        t = ""
    t = re.sub(r"!\[([^\]]*)\]\([^)]*\)", "", t)
    t = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", t)
    t = re.sub(r"<[^>]+>", "", t)
    return t


class Slugger:
    """GitHub's anchors (github-slugger): the same text again gets -1, -2, ..."""

    def __init__(self):
        self.seen = {}

    @staticmethod
    def base(text):
        text = heading_text(text).lower()
        kept = "".join(
            c for c in text if c in " -_" or unicodedata.category(c)[0] in "LMN"
        )
        return kept.replace(" ", "-")

    def slug(self, text):
        slug = original = self.base(text)
        while slug in self.seen:
            self.seen[original] += 1
            slug = f"{original}-{self.seen[original]}"
        self.seen[slug] = 0
        return slug


def page_anchors(text):
    slugger = Slugger()
    anchors = {slugger.slug(h) for _, _, h in headings(text)}
    anchors.update(name for _, name in explicit_ids(text))
    return anchors


def prose_spans(par):
    """The (start, end) ranges of a paragraph outside its code spans."""
    spans = []
    i = start = 0
    n = len(par)
    while i < n:
        c = par[i]
        if c == "\\":
            i += 2
            continue
        if c != "`":
            i += 1
            continue
        j = i
        while j < n and par[j] == "`":
            j += 1
        ticks = j - i
        k = j
        close = -1
        while k < n:
            if par[k] == "`":
                e = k
                while e < n and par[e] == "`":
                    e += 1
                if e - k == ticks:
                    close = e
                    break
                k = e
            else:
                k += 1
        if close < 0:
            i = j
            continue
        spans.append((start, i))
        start = i = close
    spans.append((start, n))
    return spans


def link_destinations(par, start, end):
    """(start, end) of each inline link's destination in par[start:end]."""
    out = []
    i = start
    while True:
        i = par.find("](", i, end)
        if i < 0:
            return out
        j = i + 2
        while j < end and par[j] in " \t\n":
            j += 1
        if j < end and par[j] == "<":
            k = par.find(">", j, end)
            if k < 0:
                i += 2
                continue
            out.append((j + 1, k))
            i = k
            continue
        k = j
        depth = 0
        while k < end:
            c = par[k]
            if c == "\\":
                k += 2
                continue
            if c in " \t\n":
                break
            if c == "(":
                depth += 1
            elif c == ")":
                if depth == 0:
                    break
                depth -= 1
            k += 1
        if k > j:
            out.append((j, k))
        i = k


def map_links(text, fn):
    """Replace each link destination outside code with fn(destination)."""
    lines = text.split("\n")
    code = code_lines(lines)
    out = []
    i = 0
    while i < len(lines):
        if code[i]:
            out.append(lines[i])
            i += 1
            continue
        j = i
        while j < len(lines) and not code[j] and lines[j].strip():
            j += 1
        if j == i:
            out.append(lines[i])
            i += 1
            continue
        par = "\n".join(lines[i:j])
        edits = []
        for start, end in prose_spans(par):
            for d0, d1 in link_destinations(par, start, end):
                new = fn(par[d0:d1])
                if new != par[d0:d1]:
                    edits.append((d0, d1, new))
        for d0, d1, new in reversed(edits):
            par = par[:d0] + new + par[d1:]
        out.extend(par.split("\n"))
        i = j
    return "\n".join(out)


def all_links(text):
    found = []
    map_links(text, lambda d: found.append(d) or d)
    return found


def shift_headings(text, by):
    if by == 0:
        return text
    lines = text.split("\n")
    code = code_lines(lines)
    for i, line in enumerate(lines):
        if code[i]:
            continue
        m = HEADING.match(line)
        if m:
            level = len(m.group(2)) - by
            assert 1 <= level <= 6, line
            lines[i] = m.group(1) + "#" * level + m.group(3) + m.group(4)
    return "\n".join(lines)


class Part:
    """A run of the README's lines that goes to one file."""

    def __init__(self, dest, lines, heading=None):
        self.dest = dest
        self.lines = lines
        self.heading = heading  # (level, text) of its first line's heading, if any

    @property
    def text(self):
        return "\n".join(self.lines)


def split_readme(text):
    """The README as parts, each with the file its text goes to."""
    lines = text.split("\n")
    heads = headings(text)
    # A section starts at its heading, or at the `<a id>` lines just above it.
    starts = {}
    for idx, level, raw in heads:
        s = idx
        k = idx - 1
        while k >= 0 and (not lines[k].strip() or re.fullmatch(r"<a id=\"[^\"]+\"></a>", lines[k])):
            if lines[k].strip():
                s = k
            k -= 1
        starts[idx] = s

    tops = [(i, lv, h) for i, lv, h in heads if lv == 2]
    names = [h for _, _, h in tops]
    assert names == list(TOP), f"the README's ## sections changed: {names}"
    run_parts = []
    parts = [Part(KEEP, lines[: starts[tops[0][0]]])]
    for n, (idx, level, raw) in enumerate(tops):
        end = starts[tops[n + 1][0]] if n + 1 < len(tops) else len(lines)
        dest = TOP[raw]
        if dest != RUN:
            parts.append(Part(dest, lines[starts[idx] : end], (level, raw)))
            continue
        subs = [(i, lv, h) for i, lv, h in heads if idx < i < end and lv == 3]
        assert [h for _, _, h in subs] == list(RUN_PARTS), "Run's ### sections changed"
        assert starts[idx] == idx, "an <a id> above ## Run"
        first = starts[subs[0][0]]
        parts.append(Part(KEEP, lines[idx : idx + 1], (level, raw)))
        run_parts.append(Part(COMMANDS, lines[idx + 1 : first]))
        for m, (sidx, slevel, sraw) in enumerate(subs):
            send = starts[subs[m + 1][0]] if m + 1 < len(subs) else end
            run_parts.append(Part(RUN_PARTS[sraw], lines[starts[sidx] : send], (slevel, sraw)))
        parts.append(run_parts)
    return parts


def strip_blank(lines):
    lines = list(lines)
    while lines and not lines[0].strip():
        lines.pop(0)
    while lines and not lines[-1].strip():
        lines.pop()
    return lines


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--base", default="HEAD", help="the commit before the move")
    args = ap.parse_args()
    base = args.base

    readme = git("show", f"{base}:README.md")
    if len(readme.encode("utf-8")) < 200_000:
        sys.exit(f"README.md at {base} is already short: give --base the commit before the move")
    for old, new in README_FIXES:
        assert readme.count(old) == 1, old
        readme = readme.replace(old, new)

    docs = {
        p: git("show", f"{base}:{p}")
        for p in git("ls-tree", "-r", "--name-only", base, "docs").split("\n")
        if p.endswith(".md")
    }
    for page in APPEND:
        assert page in docs, page
    for page in set(TOP.values()) | set(RUN_PARTS.values()):
        if page not in (KEEP, RUN) and page not in APPEND:
            assert page not in docs, f"{page} exists already"

    parts = split_readme(readme)
    flat = []
    for p in parts:
        flat.extend(p if isinstance(p, list) else [p])

    # Old anchors, in the README's order, against the part that holds each.
    old_slugger = Slugger()
    readme_lines = readme.split("\n")
    line_part = []
    for p in flat:
        line_part.extend([p] * len(p.lines))
    assert len(line_part) == len(readme_lines)
    old_heads = [(i, lv, h, old_slugger.slug(h)) for i, lv, h in headings(readme)]
    old_ids = explicit_ids(readme)

    # Compose each page, working out its anchors in its order.
    pages = {}  # dest -> list of text blocks
    new_anchor = {}  # old README line index of a heading -> (file, anchor, is_top)
    dest_parts = {}
    for p in flat:
        if p.dest != KEEP:
            dest_parts.setdefault(p.dest, []).append(p)

    def place(part, page, slugger, shift):
        """A moved part's text on its page, giving its headings their new anchors."""
        for i, _, h, _ in old_heads:
            if line_part[i] is part:
                new_anchor[i] = (page, slugger.slug(h), False)
        return "\n".join(strip_blank(shift_headings(part.text, shift).split("\n")))

    for page, ps in dest_parts.items():
        slugger = Slugger()
        blocks = []
        if page in APPEND:
            existing = docs[page].rstrip("\n")
            for _, _, h in headings(existing):
                slugger.slug(h)
            blocks.append(existing)
            for part in ps:
                blocks.append(place(part, page, slugger, part.heading[0] - 2))
        elif page in MULTI:
            title, intro = MULTI[page]
            title_slug = slugger.slug(title)
            blocks.append(f"# {title}")
            if intro:
                blocks.append(intro)
            for part in ps:
                if part.heading is None:  # Run's own text
                    blocks.append("\n".join(strip_blank(part.lines)))
                    continue
                blocks.append(place(part, page, slugger, part.heading[0] - 2))
            clash = [
                h
                for i, _, h, _ in old_heads
                if new_anchor.get(i, ("",))[0] == page and Slugger.base(h) == title_slug
            ]
            assert not clash, f"{page}'s title repeats a heading: {clash}"
        else:
            assert len(ps) == 1, page
            part = ps[0]
            blocks.append(place(part, page, slugger, part.heading[0] - 1))
            # Its heading is the page's H1: a link from elsewhere goes to the page.
            top = min(i for i in new_anchor if new_anchor[i][0] == page)
            new_anchor[top] = (page, new_anchor[top][1], True)
        pages[page] = blocks

    # The new README: kept parts as they are, a linking line for each moved section.
    readme_blocks = []
    readme_slugger = Slugger()
    for p in parts:
        if isinstance(p, list):
            readme_blocks.append(
                "\n".join(f"- [{label}]({dest})" for dest, label in RUN_INDEX)
            )
            continue
        if p.dest == KEEP:
            readme_blocks.append("\n".join(strip_blank(p.lines)))
            for i, lv, h, _ in old_heads:
                if line_part[i] is p:
                    new_anchor[i] = (KEEP, readme_slugger.slug(h), False)
            continue
        level, raw = p.heading
        readme_slugger.slug(raw)
        hi = next(i for i, _, _, _ in old_heads if line_part[i] is p)
        page, anchor, is_top = new_anchor[hi]
        target = page if is_top else f"{page}#{anchor}"
        readme_blocks.append(f"{'#' * level} {raw}\n\nSee [{page}]({target}).")

    # Old anchor -> new place.
    anchor_map = {}
    for i, _, _, slug in old_heads:
        anchor_map[slug] = new_anchor[i]
    for i, name in old_ids:
        dest = line_part[i].dest
        assert name not in anchor_map, f"<a id={name}> repeats an anchor"
        anchor_map[name] = (dest, name, False)

    unresolved = []

    def relink(src, dest):
        """A link rewriter for text that was in src and is now in dest."""
        src_dir = posixpath.dirname(src)
        dest_dir = posixpath.dirname(dest)

        def fn(d):
            m = re.fullmatch(
                re.escape(REPO_URL) + r"(?:/blob/main/README\.md)?#(.+)", d
            )
            if m:
                if m.group(1) not in anchor_map:
                    return d
                page, anchor, is_top = anchor_map[m.group(1)]
                if page == KEEP:
                    return d
                return f"{REPO_URL}/blob/main/{page}" + ("" if is_top else f"#{anchor}")
            if SCHEME.match(d) or not d:
                return d
            path, _, frag = d.partition("#")
            target = posixpath.normpath(posixpath.join(src_dir, path)) if path else src
            is_top = False
            remapped = False
            if (src, frag) in ANCHOR_FIXES and target == src:
                frag = ANCHOR_FIXES[(src, frag)]
                remapped = True
            elif target == KEEP and frag:
                if frag not in anchor_map:
                    unresolved.append((src, d))
                    return d
                target, frag, is_top = anchor_map[frag]
                remapped = True
            if src == dest and not remapped:
                return d
            if target == dest:
                return f"#{frag}" if frag else posixpath.basename(dest)
            rel = posixpath.relpath(target, dest_dir or ".")
            if path.endswith("/"):
                rel += "/"
            if frag and not is_top:
                rel += f"#{frag}"
            return rel

        return fn

    outputs = {}
    for page, blocks in pages.items():
        text = "\n\n".join(blocks) + "\n"
        if page in APPEND:
            # Its earlier text links as it did, apart from links to the README.
            existing = docs[page].rstrip("\n")
            head = map_links(existing, relink(page, page))
            rest = text[len(existing) :]
            text = head + map_links(rest, relink(KEEP, page))
        else:
            text = map_links(text, relink(KEEP, page))
        outputs[page] = text
    new_readme = map_links("\n\n".join(readme_blocks) + "\n", relink(KEEP, KEEP))
    outputs[KEEP] = new_readme
    for path, text in docs.items():
        if path in outputs:
            continue
        new = map_links(text, relink(path, path))
        if new != text:
            outputs[path] = new
    if unresolved:
        for src, d in unresolved:
            print(f"unresolved README anchor: {src}: {d}")
        sys.exit(1)

    for path, text in outputs.items():
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(text)
        print(f"wrote {path} ({len(text.encode('utf-8'))} bytes)")

    sys.exit(verify())


def verify():
    """Every relative link and anchor in README.md and docs/**/*.md resolves."""
    tracked = set(git("ls-files").split("\n")) | set(
        git("ls-files", "--others", "--exclude-standard").split("\n")
    )
    tracked.discard("")
    dirs = set()
    for f in tracked:
        d = posixpath.dirname(f)
        while d:
            dirs.add(d)
            d = posixpath.dirname(d)
    files = [
        f for f in sorted(tracked) if f == KEEP or (f.startswith("docs/") and f.endswith(".md"))
    ]
    texts = {f: open(f, encoding="utf-8").read() for f in files}
    anchors = {f: page_anchors(t) for f, t in texts.items()}
    bad = 0
    for f, text in texts.items():
        for d in all_links(text):
            if SCHEME.match(d) or not d:
                continue
            path, _, frag = d.partition("#")
            target = posixpath.normpath(posixpath.join(posixpath.dirname(f), path)) if path else f
            if target not in tracked and target.rstrip("/") not in dirs:
                print(f"broken link: {f}: {d}")
                bad += 1
                continue
            if frag and target.endswith(".md"):
                if target not in anchors:
                    anchors[target] = page_anchors(open(target, encoding="utf-8").read())
                if frag not in anchors[target]:
                    print(f"broken anchor: {f}: {d}")
                    bad += 1
    size = len(texts[KEEP].encode("utf-8"))
    print(f"README.md is {size} bytes; {bad} broken links")
    return 1 if bad else 0


if __name__ == "__main__":
    main()
