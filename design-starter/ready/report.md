# {{title}}: production readiness report

Where each item of `ready/checklist.md` stands. A Met item names its evidence. A Partial or Missing one says what is missing (Gap) and either the issue that closes it (#12) or what done means (Done when), so the readiness playbook files an issue for it. `proofkin spec check ready` validates it (`ready:checklist`).

## Verdict

Ready with gaps: the load test, the threat mitigations, the privacy review and a restore drill must be done before the feature reaches every member.

## Items

| ID | Status | Evidence | Gap | Done when | Issue |
| --- | --- | --- | --- | --- | --- |
| RC-1 | Met | .github/workflows/ci.yml; the main branch's last run passed | - | - | - |
| RC-2 | Met | The CI run's test report: 48 unit tests | - | - | - |
| RC-3 | Met | The end-to-end suite: a test for each story (US-1, US-2) | - | - | - |
| RC-4 | Partial | A load test of listing items | It runs with 100 members, not the 10,000 of NFR-5 | The load test runs with 10,000 members of 500 items each; the 95th percentile stays under 300 ms | - |
| RC-5 | Partial | TM-6 is accepted | TM-1 to TM-5 and TM-7 are planned, not yet mitigated | Every threat in design/threat-model.md is Mitigated or Accepted; each mitigation has a test | - |
| RC-6 | Partial | The data dictionary gives each field's retention | The privacy review hasn't happened yet | - | #12 |
| RC-7 | Missing | - | No backup has been restored | A restore of last night's backup takes under 1 hour and loses under 15 minutes of data; the drill is recorded | - |
| RC-8 | Met | The "Items health" dashboard; the error budget alert fired in staging | - | - | - |
| RC-9 | Met | A runbook for each alert in design/operations.md, tried in the game day | - | - | - |
| RC-10 | Met | The items-list flag; the rollback drill took 3 minutes | - | - | - |
| RC-11 | Met | Cargo.lock; the dependency scan and the license report have no findings | - | - | - |
| RC-12 | Met | The secret scan passes; the vault rotates keys every 90 days | - | - | - |
