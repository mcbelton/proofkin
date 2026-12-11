---
name: production-readiness
description: "Judge whether a feature is ready for production: requirements traced and measurable, a readiness checklist, and a report of each item with its evidence or its gap"
---
# Production readiness

Read `spec/SPEC.md`, `design/` (the threat model, the test plan, the operations plan) and the code: its tests, CI workflows, deployment, configuration and lockfiles. Write the readiness package in `ready/`, keeping the starter's headings, tables and id formats (`proofkin design init` writes one). Checked by `ready:requirements` and `ready:checklist`.

## `ready/requirements.md`
- `## Functional requirements`: a table `| ID | Requirement | Traces | Measure |`. FR-1, FR-2, ... Traces names the user stories and acceptance criteria of `spec/SPEC.md` it comes from (US-1, AC-2); every story is traced by one. Measure says how it is proven: the test, by name if it exists.
- `## Non-functional requirements`: a table `| ID | Category | Requirement | Target | Measure |`. NFR-1, ... At least one per category: Security, Privacy, Reliability, Performance, Scalability, Observability, Accessibility, Compliance, Cost. Every Target has a number (99.9% over 28 days, p95 under 300 ms, 0 high findings, under $200 a month); Measure says where it is measured (a test, an SLO, a scan, a report).

## `ready/checklist.md`
`## Checklist` with `| ID | Area | Item | Proof |`, RC-1, ... An item for each area: CI/CD; Unit tests; End-to-end tests; Performance tests; Threat mitigations; Privacy and data retention; Backups and recovery; SLOs and alerts; Runbooks; Rollout and rollback; Dependencies and licenses; Secrets. Proof says what would show it is done.

## `ready/report.md`
- `## Verdict`: one line starting with **Ready** (every item Met), **Ready with gaps** or **Not ready**, then why.
- `## Items`: `| ID | Status | Evidence | Gap | Done when | Issue |`, a row per checklist item.
  - **Met** only with evidence you found: a file, a workflow, a passing run, a test's name, a drill's record. Never Met on a promise. Threat mitigations are Met only if every threat in `design/threat-model.md` is Mitigated or Accepted.
  - **Partial** or **Missing**: Gap says what is missing; Issue names the issue that closes it (`#12`) if there is one, else Done when says what done means, as conditions someone can check, joined by `;`. Each gap without an issue becomes an issue with that Done when.
  - Write `-` in the cells that don't apply.

Be honest: a gap found now is cheaper than one found in production.
