# {{title}}: production readiness checklist

What must be true before the feature goes to production, and how each item is proven. Where each item stands is in `ready/report.md`. `proofkin spec check ready` validates both (`ready:checklist`).

## Checklist

| ID | Area | Item | Proof |
| --- | --- | --- | --- |
| RC-1 | CI/CD | Every change is built, tested and deployed by the pipeline; nobody deploys by hand | The CI workflow and a passing run of the main branch |
| RC-2 | Unit tests | The domain logic has unit tests, run on every change | The CI run's test report |
| RC-3 | End-to-end tests | Each user story has an end-to-end test through the real UI and API | The end-to-end suite's report |
| RC-4 | Performance tests | The performance and scalability targets are proven under load | The load test's report against NFR-4 and NFR-5 |
| RC-5 | Threat mitigations | Every threat in design/threat-model.md is mitigated or accepted | The threat model's statuses and the tests of its mitigations |
| RC-6 | Privacy and data retention | The privacy review is done, and data is kept only as long as the data dictionary says | The privacy review's sign-off and the retention job's test |
| RC-7 | Backups and recovery | Data is backed up, and a restore was tried within the recovery targets | A restore drill's record: how long it took and how much data was lost |
| RC-8 | SLOs and alerts | The SLOs are measured, and their alerts reach the on-call engineer | The dashboard, and an alert fired in a test |
| RC-9 | Runbooks | Every alert has a runbook the on-call engineer has tried | The runbooks in design/operations.md and the game day's notes |
| RC-10 | Rollout and rollback | The rollout is staged behind a flag, and a rollback was rehearsed | The rollout plan and the rollback drill's record |
| RC-11 | Dependencies and licenses | Dependencies are pinned, scanned for vulnerabilities, and their licenses allowed | The lockfile, the dependency scan and the license report |
| RC-12 | Secrets | Secrets live in a vault and are rotated; none is in the code or the logs | The secret scan of the repository and the vault's rotation policy |
