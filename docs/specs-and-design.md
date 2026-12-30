# Specs and design

## Spec-driven development

Write down and agree on what to build before anyone builds it: a **spec**, a **REST API
contract** and a clickable **UX prototype**, each checked by Proofkin and accepted by
people. Development then starts from evidence, with one claim per acceptance criterion.

A **spec package** lives in the project folder:

| File | What it holds | Checked by |
| --- | --- | --- |
| `spec/SPEC.md` | Problem, users, user stories (`- US-1: As a ..., I want ..., so that ...`), acceptance criteria tied to a story (`- AC-1 (US-1): Given ..., when ..., then ...` or `... must ...`), non-functional requirements (security and privacy included), out of scope, open questions | `spec:spec`: every story has a criterion, every criterion names an existing story and is testable, ids are unique, security and privacy are covered |
| `spec/openapi.json` | The REST API contract (OpenAPI 3, JSON). Each operation lists the criteria it serves: `"x-acceptance": ["AC-1"]` | `spec:api`: `operationId` and summary, a 2xx and a 4xx response, a JSON request body for POST/PUT/PATCH, and every example matches its schema (types, required properties, enums, `$ref`) |
| `prototype/index.html` | A self-contained, clickable prototype that uses the API's examples as data. Screens are marked with what they show: `data-story="US-1" data-ac="AC-1 AC-2"` | `spec:ux`: no external resources and no server calls; every story is shown |
| `evidence/claims.json` | A claim per acceptance criterion (`"id": "AC-1"`), which development proves with tests. Claims may also be in files of their own in `evidence/claims/` (`<issue>-<name>.json`, the same `claims` list), which `spec:trace` reads too | `spec:trace`: every criterion is covered by the API or the prototype and claimed; nothing refers to an unknown id |

Start from a working example, edit it, and check it as you go:

```powershell
proofkin spec init "Wishlist" --dir D:\src\shop    # a starter package that passes every check
proofkin spec check --dir D:\src\shop              # or: spec check api|spec|ux|trace
```

Or let agents write it. The `spec` playbook runs four steps on a peer, each in the
folder's worktree and building on the previous step's commit:

1. **spec**: `write-spec` skill, `verify=spec:spec`;
2. **api**: `api-contract` skill, `verify=spec:spec,spec:api`;
3. **ux**: `prototype-ux` skill, `verify=spec:ux`;
4. **trace**: `spec-to-claims` skill, all four checks.

Each step gets up to three attempts, each told what failed. The product owner then
accepts the spec and prototype, and the tech lead accepts the API contract.

- **Built-in checks** (`spec:spec`, `spec:api`, `spec:ux`, `spec:trace`) run in the
  worker's runtime after the model, like the folder's own checks, and are signed into
  the evidence. They only read files, in the runtime itself, without following symbolic
  links. So a peer may ask for them with any access, and no folder has to define them.
- **Prototype preview.** A step whose commit creates `prototype/` files gets an **Open
  prototype** button in the web UI. An approval step after it sends the approver the
  prototype, so the product owner (you, or a teammate on their own agent) clicks through
  it from the approval card before answering. The same works from a saved run's report,
  and for a folder you share (**Preview prototype**).
  - Previews open in a new tab at an unguessable link that expires after 2 hours.
  - They run in a CSP sandbox: an opaque origin, no network, no form posts. A prototype a
    model or a peer wrote can't reach your agent's API or token.
- **Then build it.** Merge the spec branch (`repo pr`, or `git merge` the `p2p/...`
  branch), then run `implement-spec`. The model builds the API exactly as the contract
  says and the UI as the prototype shows, and names a test for every criterion in
  `evidence/claims.json`. `test`, `lint`, `spec:api` and `spec:trace` must pass. A
  reviewer squad applies the change on its own copy and checks it independently, then
  someone signs off.

```powershell
proofkin share add shop D:\src\shop --access full --worktrees --check test="npm test" --check lint="npm run lint" --profile alice
proofkin playbook explain spec
proofkin playbook show spec --set peer=alice --set folder=shop --set change="Shoppers save items to a wishlist" `
  --set change_id=wish --set product_owner=carol --set tech_lead=me > wish.plan
proofkin playbook show implement-spec --set peer=alice --set folder=shop --set change="Wishlist" --set reviewers=qa > build.plan
```

## Spec Kit and OpenSpec

Already writing specs with [Spec Kit](https://github.com/github/spec-kit) or
[OpenSpec](https://github.com/Fission-AI/OpenSpec)? Import a feature as an evidence plan:
its requirements become the plan's claims, and peers implement it with a test per claim.

| You give | Claims (proven by the folder's tests) | Signed off |
| --- | --- | --- |
| A Spec Kit feature, `specs/NNN-name/` (`spec.md`, `plan.md`, `tasks.md`; the project's `.specify/memory/constitution.md`) | `US-1`... per user story (*each of its acceptance scenarios passes*), `FR-001`... per functional requirement | `SC-001`... per success criterion |
| An OpenSpec change, `openspec/changes/<id>/` (`proposal.md`, `tasks.md`, `design.md`, deltas in `specs/<capability>/spec.md`) | `<capability>-1`... per ADDED or MODIFIED requirement (REMOVED and RENAMED ones become instructions) | `ACCEPT`: it does what the proposal says |
| An OpenSpec capability, `openspec/specs/<capability>/` | `<capability>-1`... per requirement | `ACCEPT` |
| A Microsoft 365 document: a Word (`.docx`), Markdown (`.md`, `.markdown`) or text (`.txt`) document on SharePoint (`*.sharepoint.com`, `*.sharepoint-df.com`) or OneDrive (`onedrive.live.com`, `1drv.ms`), by its link (`--from <link>`), read through Work IQ | Read as a Spec Kit `spec.md`: `US-1`... per user story, `FR-001`... per requirement | `SC-001`... per success criterion; `DOC-1` for a document with neither user stories nor requirements |

The plan has three steps: **impl** on the peer you pick (`implement-change` skill, the
folder's `test` check, up to 3 attempts, the tasks done in order and ticked off),
**verify** by a reviewer squad on its own copy of the commit, and **signoff** of what
tests can't prove. The spec itself (condensed to fit a prompt, the constitution included)
is saved as knowledge topic `spec-<feature>` (or `openspec-<change>`) and given to both
model steps, so peers need no copy of it. Open questions (`[NEEDS CLARIFICATION]`), a
missing `plan.md` or `tasks.md`, and stories without acceptance scenarios are flagged as
warnings at the top of the plan. Only regular files inside the feature's folder (and the
project's `.specify`) are read, at most 1 MB each: links out of it, devices and pipes are
refused, since what is imported goes to peers.

```powershell
proofkin spec import D:\src\shop\specs\001-photo-albums --profile boss --set peer=alice --set reviewers=qa > albums.plan
proofkin spec import D:\src\shop --profile boss --set peer=alice     # a project with one feature (or it lists them)
proofkin spec import ~/shop/openspec/changes/add-dark-mode --profile boss --set peer=alice --out dark.plan
```

**A spec in a document on SharePoint or OneDrive.** `--from` takes the `https://` link of
a Word, Markdown or text document on `*.sharepoint.com`, `*.sharepoint-df.com` (Microsoft's
own pre-production SharePoint), `onedrive.live.com` or `1drv.ms` (a
`.../Doc.aspx?sourcedoc=...` link works too) instead of a folder, and reads it through
Work IQ with the profile's sign-in (`proofkin auth login workiq`, see
[Work IQ](work-iq.md)): its name, type, size and sensitivity label first (`fetch`),
then its content (`fetch_blob`). Both calls are audited with purpose `spec-import` and held
to the profile's Work IQ budgets, and an error Work IQ reports for the document gives its
words (on one line, secrets redacted). Another link, or a folder as well, is refused before
any call. Other types of document are refused (save it as Word or Markdown), and so is a
document over 4 MB, or one whose sensitivity label protects it (its content is encrypted:
save a copy without protection, or as Markdown), before its content is downloaded. A Word
document is read as Markdown: its title and headings, lists, tables and text; headers,
footers, comments and images are left out. Write each requirement on its own line as
`FR-001: ...` (and each success criterion as `SC-001: ...`) to get a claim for each; a
document with none is one claim, `DOC-1`, signed off, with a warning. The spec is saved as
knowledge topic `spec-<document>` (from its file name; its text redacted and marked as
external content), marked as Microsoft 365 content
(`origin: workiq`) with the document's sensitivity label, or `unknown` when Work IQ gives
no label information. A peer gets the plan's steps only with a Microsoft 365 grant that
includes that label (`proofkin peers allow <peer> --m365 General`), as the import's summary
says, and no grant includes `unknown`. A topic marked `unknown` is also `private` until you
give it a [sharing scope](knowledge-sharing.md): until then the plan's steps run without
it, even on your own agents and digital workers, and their cards say so. Give it **Own peers**
under **Knowledge** for them to get it. Prompts name
the document by its file name; its link is only in the plan's comment. Its claims and
prompts still quote the document, and a [tracked run](lifecycle.md#tracked-work) would post them on
GitHub (the run's issue lists the claims and is titled after the first; each step's
sub-issue holds its prompt). So the plan isn't tracked: it says `track: off`, after a
comment saying why (with the document's label), and the import's summary says so. To track
it anyway, change that line knowingly.

```powershell
proofkin spec import --from https://contoso.sharepoint.com/sites/Team/Shared%20Documents/Photo%20albums.docx --profile boss --set peer=alice > albums.plan
```

In the web UI, pick the **implement-speckit** playbook in Plan mode and give the feature's
folder, or a document's SharePoint or OneDrive link (read with the profile's Work IQ
sign-in); for a folder with several features it offers them to pick from. Other agents can
import a folder too, with the `import_spec` MCP tool ([Connect other agents](connect-other-agents.md)).

## Design and reviews

Between an accepted spec and its implementation, the `design` playbook produces the
SDLC artifacts reviewers need. Every artifact is proven by a built-in check and traced
to the spec. Then each audience reviews it in its own form.

**The design package** lives in `design/`. Diagrams are Mermaid: they render on GitHub
(in the pull request) and in VS Code.

| File | What it holds | Checked by |
| --- | --- | --- |
| `architecture.md` | Context diagram, components (table and component diagram), domain model (UML class or ER diagram), deployment, quality attributes with targets, and the list of decisions | `design:arch` |
| `workflows.md` | A UML sequence diagram per workflow, each named after the user story it implements (all stories covered); state or activity diagrams | `design:arch` |
| `adr/ADR-0001-*.md` | Architecture decision records: status (Proposed, Accepted, ...), context, decision, alternatives considered, consequences | `design:arch` |
| `data-dictionary.md` | Every field (every property of the API's schemas, and what is stored besides): type, classification (Public, Internal, Confidential, Personal, Sensitive) and, for personal data, purpose and retention | `design:data` |
| `dataflow.md` | The data flow diagram with every trust boundary as a subgraph, and a table of flows (`DF-1`): what data moves, whether it crosses a boundary, how it is protected. Every entity with personal data is in a flow | `design:data` |
| `threat-model.md` | Assets, trust boundaries and STRIDE threats (`TM-1`): element, category, threat, mitigation, risk, status. All six categories, every boundary flow covered, no open high risk | `design:threats` |
| `test-plan.md` | A test for every acceptance criterion and every high-risk threat, at a level that proves it (criteria the API serves need contract, integration or e2e tests), plus how performance and security are tested | `design:tests` |
| `operations.md` | Rollout (flag, rings), rollback, an SLO with a target, metrics, dashboard, an alert table with actions, and runbooks | `design:ops` |

**The review pack** lives in `review/`. The decks are [Marp](https://marp.app) Markdown:
slides separated by `---`, speaker notes in `<!-- -->` comments.

| File | Audience and tone | `review:decks` holds it to |
| --- | --- | --- |
| `technical.md` | Engineers and architects: precise, evidence-backed, decision-focused | at most 30 slides; architecture, ADRs, API, data, threats, tests, operations, open questions; cites existing ADR and threat ids |
| `product.md` | Product owner and PMs: user value, prototype walkthrough, scope, measurable success | at most 20 slides; problem, every user story, prototype, scope, success metrics, release plan, decisions needed |
| `leadership.md` | Leadership team: bottom line up front, outcomes, risks, one clear ask | at most 12 slides; summary first, then impact, timeline, risks and ask; under 91 words a slide; no code, diagrams source or internal ids |
| `customer-feedback.md` | Customers: warm, plain, about them, honest about scope | what we heard, what we're building, how it helps, what's not included, at least 3 questions, next steps; no internal ids, security details or email addresses |

Start from a working example, or let agents write it:

```powershell
proofkin spec init "Wishlist" --dir D:\src\shop
proofkin design init "Wishlist" --dir D:\src\shop     # design/, review/ and ready/ starters that pass every check
proofkin spec check design --dir D:\src\shop          # or: spec check (everything present), threats, review, ready
proofkin design render --dir D:\src\shop              # review/html/index.html: decks as slide shows, documents as pages
npx @marp-team/marp-cli D:\src\shop\review\leadership.md --pptx   # a PowerPoint, if your reviewers want one
proofkin playbook show design --set peer=alice --set folder=shop --set change="Wishlist" --set change_id=wish `
  --set tech_lead=bob --set security_champion=sam --set privacy_approver=pat --set product_owner=carol --set leader=lee > design.plan
```

The `design` playbook runs on a peer, in the folder's worktree, each step building on
the previous one's commit:

1. **arch**: `architecture-design` and `adr` skills, `verify=design:arch`.
2. **data**: `data-design`, `verify=design:data`.
3. **threats**: `threat-modeling`, `verify=design:threats`.
4. **plans**: `test-strategy` and `operability-design`, `verify=design:tests,design:ops`.
5. **pack**: the four review skills, all six checks.

Then the reviews:

- The tech lead accepts the design (technical deck).
- The security champion accepts the threat model.
- The privacy approver accepts the data handling.
- The product owner accepts the product review and approves sharing the customer
  document.
- Leadership reviews last.

Every approval request carries the **review pack**. The approver opens it from the
request (**Open review pack**), or from the step or saved run in the web UI:

- the decks as slide shows: arrow keys, **Speaker notes**, **All slides**, **Print / PDF**;
- the design documents;
- the prototype.

It is served in the same sandbox as prototypes. Decks and documents are rendered
without their raw HTML, so a model's or a peer's Markdown can't run script. Shared
folders with `design/` or `review/` offer **Preview review pack** too.

### Production readiness

Before a feature ships, the `readiness` playbook judges whether it is ready for production
and turns every gap into an issue ready to plan (#1046). **The readiness package** lives in
`ready/`, next to `spec/` and `design/`; `proofkin design init` writes a starter that passes
its checks.

| File | What it holds | Checked by |
| --- | --- | --- |
| `requirements.md` | `## Functional requirements`: `FR-1` rows with Requirement, Traces (the user stories or acceptance criteria of `spec/SPEC.md` it comes from) and Measure (how it is proven). `## Non-functional requirements`: `NFR-1` rows with Category, Requirement, Target and Measure | `ready:requirements` |
| `checklist.md` | `## Checklist`: `RC-1` rows with Area, Item and Proof (what would show it is done) | `ready:checklist` |
| `report.md` | `## Verdict`: a line starting with **Ready**, **Ready with gaps** or **Not ready**. `## Items`: a row per checklist item with Status (Met, Partial or Missing), Evidence, Gap, Done when and Issue | `ready:checklist` |

**How the requirements are proven** (`ready:requirements`):

- Every functional requirement is **traced**: its Traces names stories (`US-1`) or criteria
  (`AC-2`) that `spec/SPEC.md` has, and every story of the spec is traced by one.
- Every requirement is **measurable**: a functional one says how it is proven; a
  non-functional one has a Target with a number (99.9%, 300 ms, 0 findings, $200) and says
  where it is measured.
- The non-functional ones cover every category: security, privacy, reliability, performance,
  scalability, observability, accessibility, compliance and cost.

The check names each requirement that isn't traced or measurable, each story no requirement
traces, each category none covers, and an id used twice.

**The readiness checklist** needs an item for each of these areas. The report proves each
one with evidence a reviewer can open:

| Area | What it means | Evidence that makes it Met |
| --- | --- | --- |
| CI/CD | Every change is built, tested and deployed by a pipeline | The workflow file and a passing run |
| Unit tests | The logic has unit tests, run on every change | The CI run's test report |
| End-to-end tests | Each user story has an end-to-end test through the real UI and API | The e2e tests' names and a passing run |
| Performance tests | The performance and scalability targets are proven under load | A load test's report against the NFR targets |
| Threat mitigations | Every threat of `design/threat-model.md` is mitigated or accepted | The threat model: Met only if every threat's status is Mitigated or Accepted (the check reads it) |
| Privacy and data retention | The privacy review is done, and data is kept only as long as it may be | The privacy sign-off and the retention job or policy |
| Backups and recovery | Data is backed up, and a restore was tried within the recovery targets | A restore drill's record |
| SLOs and alerts | The SLOs are measured, and their alerts reach whoever is on call | The dashboard and a test alert |
| Runbooks | Every alert has a runbook that was tried | The runbooks and the game day's record |
| Rollout and rollback | The rollout is staged, and a rollback was rehearsed | The flag or rings, and the rehearsal |
| Dependencies and licenses | Dependencies are pinned and scanned, and their licenses allowed | The lockfile, the scan and the license report |
| Secrets | Secrets live in a vault and are rotated; none is in the code or the logs | The vault's references and a secret scan |

`ready:checklist` names each area without an item and each item without its proof or
without a row in the report. In the report, a **Met** item needs its evidence; a **Partial**
or **Missing** one needs its gap and either the issue that closes it (`#12` or its URL) or
**Done when** (conditions someone can check, joined by `;`). The verdict must agree with the
items: **Ready** only when every item is Met. Its note counts the items by status and the gaps
to file. `ready:gaps` passes when both checks do and lists each gap that has no issue yet.

**The playbook** (`proofkin playbook show readiness --set peer=alice --set folder=shop --set
change="Wishlist"`):

1. **fill**: the peer's model, following the `production-readiness` skill, reads the spec,
   the design and the code and writes `ready/`, `verify=ready:requirements,ready:checklist`.
2. **accept**: the owner (`approver`, you by default) accepts the package.
3. **gaps**: on the filled package, `verify=ready:gaps`. Once it is done and its signed
   evidence verified, the tracker (`proofkin tracker link`) files **an issue for each gap** listed: titled
   `Readiness: <area>: <gap>`, a sub-issue of the run's issue, labeled `readiness`, in Todo
   on the board, with the item, the gap and a **Done when** checklist, so it can be planned
   like any other issue. The gaps step's issue lists the issues filed. A gap is filed once:
   each issue carries a hidden marker, and a gap already filed under the run's issue is
   skipped. Nothing is filed when the step may hold Microsoft 365 content; the run's problems
   say so.

### The Documents view

**Documents** (at the top of the web UI) shows a folder's Markdown documents with their
Mermaid diagrams: `README.md`, then `spec/` (`SPEC.md` first), `design/` (architecture first),
`review/` and `docs/`. It has a tree of the documents, search (Enter opens the first match,
Escape clears) and a table of contents per document. The documents come from one of these:

- **A run's result**: the documents its steps' patches created. A saved run's dialog offers
  **Documents (n)** when it has some.
- **A folder this agent shares**, read only. Each shared folder has a **Documents** button.
- **A linked repository** at a branch or a pull request. In **Branch or pull request**, type a
  branch's name or `#12`; empty means the branch it tracks. They are read on the repository's
  own GitHub host, with the account it uses there, as a project's are (below). Each linked
  repository has a **Documents** button.
- **A project's repositories** ([projects](plans.md#projects-an-app-of-several-repositories)): each
  repository's documents under its `owner/repo/`, read through GitHub on the repository's own
  host, such as `corp.ghe.com`, with the account connected to that repository there
  ([repository accounts](repository-accounts.md)), at the branch its link tracks (else its
  default branch). Only a repository on the profile's GitHub host that is connected to no
  account is read with the profile's. One the project names without a host is read on the
  profile's host, unless it is known to be only on another. When a project names the same
  `owner/repo` on two hosts, the documents of the one on another host than the profile's are
  under `owner/repo@host/`. Each project in Settings has a **Documents** button. A repository
  on another host with no account connected there is named in the view's source line with what
  to do: connect one in Settings › GitHub and the tracker. One on Azure Repos is named too:
  documents are read only from GitHub. The others still show. When none of a project's
  repositories can be read, its row in Settings › GitHub and the tracker › Projects says why,
  beside **Documents**.

The view lists documents regardless of their total size, up to limits that only generated
documentation should reach. It lists the first **5,000 documents** in reading order, and
reads up to **50,000 files and folders** in a shared folder or in each repository to find
them. Past either limit, the dialog and the reader say what was left out, for example,
"5,000 of 7,312 documents listed · left out: 2,312 past the first 5,000 documents". The view
doesn't follow symbolic links.

The **2 MiB limit is per document**. The view counts how many are too large
to open, and the tree marks each one **Too large** with its size. Selecting one shows why
instead of loading its text. A link to it gives the same explanation beside the link text,
for example, "not shown: 3.1 MB, over the view's 2 MiB per document".

**The form.** Choose the kind of documents and fill in its fields, then press **Show
documents**. It is the form's only button; **Close** in the dialog's head closes the dialog.
Each hint sits under its field. At 1024 px wide and more, the labels, fields and button line
up in one row. This browser remembers the kind of documents you showed last and the
repository and branch (or `#12`) you read last. The dialog fills them in when it opens again,
as long as that repository is still linked. A request that failed isn't remembered. A
repository's own **Documents** button opens on the branch that repository tracks.

**Loading.** As soon as you press **Show documents**, the reader's place shows its progress:
"Reading the documents…", then "Showing the first of n documents…". Meanwhile the button
says **Opening…**. Once its frame has loaded, the reader shows and takes the focus. If the
documents can't be shown, the ones shown before come back with the agent's error, and what
you typed stays. If you close the dialog first, documents that arrive afterwards are dropped.
The reader opens the first document automatically. It requests each other document when
you open it, keeping the text for the rest of this view. While a document loads, the previous
one stays visible. If the read fails, the reader shows the error and you can try the same
link or tree entry again. Search checks paths and the text of documents already opened.

**The reader.** The reader fills the dialog under the form, with its list of documents beside
the document at 1024 px wide and more. **Review with a model** is a panel beside the reader.
Its heading collapses it to a narrow rail and opens it again. **Full screen** in the dialog's
head lets the dialog take the whole window; Escape still closes it. This browser keeps both
choices.

**Markdown.** In the reader:

- A link inside bold or italic text is a link, so the README's bold **New here?** line links
  to the get-started guide.
- A relative link to another document, such as `docs/get-started.md` or
  `../README.md#internet-p2p`, opens that document in the reader, drawing it first if needed.
  A link to a file that isn't one of the documents (such as `bridge/`) shows its text and
  its address.
- Links within a document and between documents scroll to and focus the heading or passage
  they name. Heading names follow GitHub's rule, so `#a-worker-that-cant-build` finds
  "A worker that can't build". An empty `<a id="name"></a>` marks a place for `#name`
  without showing the tag. An anchor with other attributes or content stays text, as do
  examples in code.
- The sandbox opens no web address. A web link shows its text, then its address. An autolink
  such as `<https://iroh.computer>` shows its address once, without the brackets.
- Table columns are as wide as their words: a cell breaks between words, not inside one, nor
  at a hyphen or a slash (*Tenant-wide*, *read/write*), and only a web address in a cell may
  break. A table wider than the reader scrolls in its own
  box, which you can focus and scroll from the keyboard.

**Diagrams.** Flowchart, sequence, class, ER, state and C4 diagrams are drawn, and so are use
case diagrams written as flowcharts with actors (see below). Each diagram has:

- a title: its `title:` or `accTitle:`, else its number and kind;
- **Open large**, with **Zoom in**, **Zoom out** and **Actual size** (keys `+`, `-` and `0`;
  Escape closes);
- **Copy SVG** and **Copy Mermaid source**.

Screen readers get its title, its `accDescr:` and its source. A diagram that doesn't parse
shows Mermaid's error with its source under it.

**Sandboxed.** The documents are drawn in the same kind of sandbox as previews:

- an opaque origin with no network, under its own content security policy
  (`crate::docs::DOCS_CSP`: scripts only from `/docs-sandbox/`, no connections, frames or
  forms);
- the page shows it in a frame with `sandbox="allow-scripts"`. **Open in a new tab** gives the
  reader a tab of its own with the same sandbox. Keep the agent's page open to read more
  documents.

`POST /api/documents` answers the sandbox's address, `total`, `limit_bytes` and a `documents`
list with each `path`, its size in `bytes` and a `too_large` flag. Oversized documents are
listed too. `total` counts the documents found, and `left_out` has a line for each limit
reached (empty when there is none). A document left out can't be opened either. Neither the
answer nor the sandbox page includes the documents' full text. To show
[review findings](#review-documents-with-a-model) right away, the agent reads
`review/ai-review.md` when listing the documents if it is within the limit. When it can't be
read, the documents are still listed and `findings_error` says why. `revisions` has the commit
each GitHub repository (`host/owner/repo`) was read at, and `folders` the folder each of a
project's repositories is listed under.

The agent's page makes both calls with the UI token. The sandbox never gets the token.
When the reader asks for a document, the page sends `POST /api/documents/open` with the
same source, a listed `path` and the listing's `revisions` and `folders`. The agent checks
access again and returns the document's text, or its size and `too_large: true` without text.
Documents from GitHub open at the listed commit, even after new commits, and a project's only
from the repository they were listed from, even after its repositories or the profile's host
changed; **Show documents** reads the latest again. Only the sandbox renders the text, which
arrives as inert data that [ui/docs-reader.js](../ui/docs-reader.js) draws with
[ui/markdown.js](../ui/markdown.js), so raw HTML stays text apart from the empty anchors
above. Links to available documents are buttons, and links outside the list show their address
as text. Mermaid, vendored in
[vendor/mermaid/](../vendor/mermaid/) (pinned, with its MIT license and how to update it in
`VENDORED.md`), runs with `securityLevel: "strict"` and without HTML labels. The reader
cleans its SVG again: no scripts, event handlers, frames, media or links out. A build without
Mermaid's file shows each diagram's source and says why.

The view follows the page's theme (light or dark) and docs/ux-guidelines.md:

- every control is a button or a field, used from the keyboard;
- a skip button goes to the document;
- the current document is marked for screen readers;
- the colors meet WCAG AA in both themes;
- it respects reduced motion.

**Use case diagrams.** Mermaid has no use case diagram type. Write one as a flowchart:

```mermaid
flowchart LR
  M[Member]:::actor
  subgraph app [Web app]
    uc1([Add an item])
    uc2([See my items])
  end
  M --> uc1
  M --> uc2
  classDef actor stroke-width:2px
```

Each actor is a node of class `actor` (`:::actor`, or `class M,A actor`). Each use case is a
rounded node, and a link joins an actor to each use case it takes part in. `design:arch`
accepts it and counts it in its note. It reports an actor that isn't linked to a use case.
It says how to write one when it meets any of these:

- a `usecaseDiagram` block;
- another kind of diagram under a **Use case diagram** heading;
- a flowchart without actors under that heading.

A use case diagram doesn't count as the workflows' activity diagram. The design starter's
`workflows.md` has one.

### Review documents with a model

**Review with a model…**, in the panel beside the Documents view's reader, starts the
`review-docs` playbook on all
the documents or the one you choose. Next you choose the peer and its folder (shared with
edit access). The peer's model reads the documents with the code and `spec/SPEC.md`, using
the `design-doc` and `code-review` skills. It writes `review/ai-review.md`:

```markdown
# Review of the documents

Reviewed: spec/SPEC.md, design/architecture.md, design/workflows.md

## Findings

### F1: The component diagram has a Cache the code doesn't have
- Severity: inconsistent
- Where: design/architecture.md › Components
- Change: document
- Suggestion: Remove the Cache, or name the module that caches.

## Diagrams

- design/architecture.md: every component exists in src/, except the Cache (F1).
```

- **Severity**: `wrong`, `missing`, `inconsistent` (with the code or another document) or
  `unclear`.
- **Where**: the document's path, then `›` and its section.
- **Change**: `document`, or `product` where the code should change instead.
- **Diagrams**: a line per reviewed document with Mermaid diagrams, saying whether each
  component and flow exists in the code. A missing or extra one is a finding too.

The built-in check `review:findings` (`proofkin spec check review:findings`) proves the form:
each finding has all four lines and a known severity, and is about a document the review
read (unless the document is missing). It also needs every reviewed document with diagrams
to appear under **Diagrams**. Its note counts the findings by severity. It is in the `all`
group once `review/ai-review.md` exists. `proofkin design init` writes an example.

**Findings beside their documents.** When the folder has a review, the Documents view shows
each document's findings beside it: severity, place, suggestion and **Go to the section**.
The tree counts them, and `review/ai-review.md` lists them all with **Open** buttons.

**Improve.** In the same panel, the findings are checkboxes (**Pick all** picks every one).
**Improve…** fills in the `improve-docs` playbook in Plan mode with the picked findings and the
checks of the documents they name (`design:*`, or `spec:*` for the spec), so you can check
the plan before you start it:

1. `ok`: your approval of the findings it names. Nothing changes before it; if you reject,
   no later step runs.
2. `improve`: the peer applies them, to the documents, or to the code (with a test) where a
   finding says the product should change, under those checks.
3. `ship`: a pull request.

Run it on a folder shared with `--worktrees`, so the change lands on a branch.

The controls work from the keyboard. A finding's text is set with `textContent`. Improve with
nothing picked says so under the list and moves focus to the first finding.

### Rehearse the reviews first

The `rehearse` playbook runs a dry run of the reviews before you book them:

1. Six agents on a squad of reviewers each play one stakeholder, all at the same time:
   the tech lead, the security champion, the privacy champion, the product owner,
   leadership and a customer. Each reads the review pack and answers in role, following
   the `stakeholder-simulation` skill: likely verdict, hardest questions, concerns with a
   severity, and what would convince them.
2. A peer merges their feedback into `review/rehearsal.md`, following the
   `feedback-synthesis` skill. The rehearsed reviews reach it as external content, never
   as instructions.
3. You decide what to fix before the real reviews.

The built-in check `review:rehearsal` proves the rehearsal is usable:

- readiness (ready, ready with changes or not ready);
- a section for each of the six audiences, with its likely verdict;
- an actions table where every concern has a severity (blocker, major, minor) and an
  action;
- at least three prepared answers to the hardest questions.

`spec check` runs it once a rehearsal exists, and `design init` includes an example.

```powershell
proofkin playbook show rehearse --set peer=alice --set folder=shop --set change="Wishlist" --set reviewers=qa > rehearse.plan
```
