---
name: split-move
description: "Splitting a large file into parts as a plain move, verified by script: the same tests by name, path-only edits outside the split, and parts that concatenate byte-identical to the original"
---
# Split a large file as a plain move

**When it applies**: a file has grown too large to read or review, and you split it into
parts without changing what it does. **What it checks**: that the split only moved code,
proved by a script that anyone can run again.

## The move

1. Split along seams that are already there: a module, a group of functions, a section.
   Move code as it is. Don't rename, reformat or fix anything, and add no behavior. Any of
   that goes in a change of its own, before or after the split.
2. Keep the original's names working where callers find them, by re-exporting them or by
   including the parts. Outside the split, only paths change, if anything does.
3. A file that is served or built as one, such as a script or a stylesheet, stays one where
   it is served: its parts are concatenated in a fixed order.

## Verify it by script

Write a script that compares the split with the commit before it. Keep it with the change or
paste it in the pull request. It fails when any of these doesn't hold:

- **The same tests, by name.** List the tests before and after with the test runner where
  it can list them, not with a text search. No test is lost, added or renamed. A test's
  module path may change with its part, but its name doesn't.
- **Path-only edits outside the split.** Every changed line in other files differs only in
  a path or a module name, such as an import or a link. The script prints any other
  changed line and fails.
- **Parts that concatenate byte-identical to the original.** For a file served as one, its
  parts concatenated in their order have the original's bytes; compare the hashes. For
  code split into modules, each line of the original is in exactly one part, in order,
  apart from the lines that declare the parts.

Then run the build and every test.

## Report

The parts and what each holds, the script and its output, and the test run.
