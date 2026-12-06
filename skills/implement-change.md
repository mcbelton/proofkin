---
name: implement-change
description: Implement a change in small verified steps, with tests that prove it
---
# Implement a change

1. Read the design and the code you will touch. Follow the codebase's existing conventions.
2. Write or update tests first for each acceptance criterion; make sure they fail for the right reason.
3. Make the smallest change that makes them pass. No unrelated refactoring.
4. Run the project's build, tests and linters; fix everything they report.
5. Update docs (README, comments where needed) and changelogs if the project keeps them. A feature's long description goes in a docs page of its own (such as `docs/<feature>.md`), linked from the README with a sentence or two, rather than growing the README's shared sections.
6. Name each new test in a claim when the project keeps claims (`evidence/`): put new claims in a new claims file of the change's own, `evidence/claims/<issue>-<name>.json` (`{ "claims": [ ... ] }`, the same format as `evidence/claims.json`), with ids no other claim uses. Don't add to the end of `evidence/claims.json`: parallel changes that all do conflict there. Change an existing claim where it is.

## Rules
- Never weaken, skip or delete tests or checks to make them pass.
- No secrets, no real personal data in code, tests or fixtures.
- Handle errors explicitly; don't swallow them.
- Keep changes to shared files (README sections, the claims file, long lists) small: new files of the change's own merge without conflicts.

## Report
Files changed, the tests added and what they prove, and anything left to do.
