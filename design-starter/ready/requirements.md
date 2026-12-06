# {{title}}: requirements

What the feature must do and how well, each requirement traced to the spec and measurable. This is a starter example: replace it with your feature's, keeping the headings and the id formats. `proofkin spec check ready` validates them (`ready:requirements`).

## Functional requirements

Each traces to the user stories or acceptance criteria of `spec/SPEC.md` it comes from, and says how it is proven. Every user story has one.

| ID | Requirement | Traces | Measure |
| --- | --- | --- | --- |
| FR-1 | A signed-in member adds an item with a name, and it appears at the top of their list | US-1, AC-1 | The end-to-end test of adding an item |
| FR-2 | An item without a name is refused with "Name is required", and nothing is saved | US-1, AC-2 | The contract test of a missing name |
| FR-3 | A member sees their items newest first, at most 50 per page | US-2, AC-3 | The end-to-end test of listing items |
| FR-4 | A member sees only their own items; a call without signing in gets 401 | US-2, AC-4 | The integration tests with another member's token and with none |

## Non-functional requirements

One or more for each category: Security, Privacy, Reliability, Performance, Scalability, Observability, Accessibility, Compliance and Cost. Each target has a number, and the measure says how it is checked.

| ID | Category | Requirement | Target | Measure |
| --- | --- | --- | --- | --- |
| NFR-1 | Security | Every call needs a valid member token, and members can't reach other members' items | 0 high or critical findings in the security review and the scans | The tests of the threat model's mitigations and the dependency scan in CI |
| NFR-2 | Privacy | Item names are never logged, and are deleted with the member's account | 0 item names in a week of sampled logs; deleted within 30 days | The log scan and the account deletion test |
| NFR-3 | Reliability | Item requests succeed | 99.9% of requests without a 5xx over 28 days | The availability SLO on the "Items health" dashboard |
| NFR-4 | Performance | Listing items is fast | 95th percentile under 300 ms at 50 requests per second | The load test, then the latency SLO |
| NFR-5 | Scalability | The service holds the expected growth | 10,000 members with 500 items each, listed as fast | The load test with the large data set |
| NFR-6 | Observability | Failures are seen before members report them | An alert within 10 minutes of the error budget burning | The alert rules, tried in a game day |
| NFR-7 | Accessibility | Everything works with the keyboard alone and with a screen reader | WCAG 2.2 AA: 0 automated violations | The automated accessibility checks and a manual pass |
| NFR-8 | Compliance | Personal data is handled under the company's privacy policy | 100% of fields classified in the data dictionary | The privacy review's sign-off |
| NFR-9 | Cost | Running the service stays within its budget | Under $200 a month at 10,000 members | The monthly cloud cost report |
