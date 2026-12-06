# {{title}}: review of the documents

A starter example of a review written by a model (the review-docs playbook writes it). Each finding says how serious it is, where it is and what to change; `proofkin spec check review:findings` checks its form.

Reviewed: spec/SPEC.md, design/architecture.md, design/workflows.md, design/operations.md

## Findings

### F1: The components table has no rate limit, but the operations runbook throttles clients
- Severity: inconsistent
- Where: design/architecture.md › Components
- Change: document
- Suggestion: Add the rate limit to the components table and its diagram, or take it out of the runbook.

### F2: The list's page size isn't said where the workflow pages through items
- Severity: unclear
- Where: design/workflows.md › See my items
- Change: document
- Suggestion: Say that a page holds 50 items, as the architecture's quality attributes do.

### F3: No acceptance criterion covers a name longer than 200 characters
- Severity: missing
- Where: spec/SPEC.md › Acceptance criteria
- Change: product
- Suggestion: Add a criterion that the API refuses such a name with a clear error, and a test for it.

## Diagrams

- design/architecture.md: the context and component diagrams match the code; the rate limit is missing (F1).
- design/workflows.md: the sequence and state diagrams match the code.
