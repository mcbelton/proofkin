# UX design guidelines

For trust, privacy and compliance in one page, see [Trust, privacy and compliance](trust.md).

The web UI (`proofkin --ui`) is where owners run agents, review evidence and
configure what peers may use. These guidelines keep it calm, predictable and
accessible. Every UI change follows them, and the checklist at the end is part of
its definition of done.

Proofkin is a single-owner, local-first control room for supervising many long-running AI
runs on remote machines: a run console, an approval queue, a notification inbox, a tool that
drafts replies (the Stand-in) and a settings-heavy admin surface. Its actions have outside
effects (merging, posting as the owner in GitHub or Teams), its inputs are text from other
people, and the owner is often away. Its main UX failures are therefore not slips of
usability but trust set wrongly, approval fatigue, stale or missing information and a draft
taken for a sent message. The rules below, from the research in
[#2565](https://github.com/mcbelton/proofkin/issues/2565), are written against those.

Two labels mark a rule that isn't the whole story yet:

- **Proposed**: the research disagrees with how Proofkin works today and the owner hasn't
  decided. The rule is written as proposed, the rule it would replace stays in force, and
  nothing changes until the owner decides. No rule is proposed now: the three from
  [#2565](https://github.com/mcbelton/proofkin/issues/2565) were adopted on 2026-12-14. A busy
  button `aria-disabled` with its focus kept, and an incomplete form's primary action left
  enabled (#2670), are in [Components](#components), [Live data](#live-data) and
  [Forms](#forms); the plan editor as a routed page of its own, `#plan/edit` (#2671), is in
  [Layout](#layout) and [Forms](#forms); friction tiered by recoverability (#2672) is
  [Principle 3](#principles) and [Security-sensitive UX](#security-sensitive-ux).
- **To follow**: the rule needs a control or a state the UI doesn't have yet (each is a
  follow-up issue). Build it to this rule when it lands, and until then don't describe it as
  there.

Numbers such as 7-second toasts or 44 px targets on phones come from sources and judgement,
not from a standard; where a number is WCAG's, it says so.

## Principles

1. **Clear before clever.** Say what a control does in plain words ("Offer
   server", not "Submit"). Prefer one obvious path over several shortcuts.
2. **Show the consequence first.** Before anything is kept, run or shared, show
   what will happen: a plugin is reviewed before import, a schedule shows its next
   runs, a plan is checked before it runs.
3. **Friction follows recoverability.** A recoverable action (ignore, snooze, hold, turn
   off, pause, clear…) runs at once and offers a timed **Undo**, inline on the row or card it
   changed, for as long as undoing is still possible. An unrecoverable action, or one that
   leads to a merge, keeps one in-page confirm that names the object, what is lost and what
   stays. A typed name is only for the rare irreversible action with a wide reach. A confirm
   that appears for everything is clicked through for everything (the tiers and every
   caller's: [Security-sensitive UX](#security-sensitive-ux)). Defaults still pick the least
   power (read-only access for peers, the most restrictive minimum access for MCP servers).
4. **Never lose work.** Typed input survives mode switches, dialog backdrop
   clicks and failed requests. Errors leave the form filled in. Closing a changed
   form dialog asks first; a long form whose script sets `dialog.askToClose` (New
   from an idea's) has `guardDialog` ask it instead before Escape, the browser's
   close request or a backdrop click closes it with input in it.
5. **Secrets stay hidden.** Keys and tokens are typed into password fields, are
   never sent back to the page and show as `***` in listings.
6. **Same thing, same look.** A status, an access level or a time looks the same
   everywhere (see the components below).
7. **The owner decides what speaks for them.** Proofkin merges, approves and posts in the
   owner's name, and reads text the owner didn't write. Show what will act, by which rule
   and on whose words, and keep stopping it cheap (see [Agent trust and
   autonomy](#agent-trust-and-autonomy) and [Security-sensitive UX](#security-sensitive-ux)).
8. **Live data stays put.** The owner comes back to a page that kept changing. Nothing moves
   under the pointer or under a decision, and what changed meanwhile is said once (see
   [Live data](#live-data)).

## Layout

- Three columns on wide screens (peers pane, conversation, tasks pane), with a border
  between them. From 1180 px down,
  the panels move below and **the page scrolls**, while the conversation keeps the
  window's height beside the sidebar and stays in view (sticky), so its composer is
  always on screen; no region gets a fixed share of the viewport that can squeeze
  another. On phones (760 px and less) one pane at a time, picked with tabs
  (Conversation, Tasks, Peers; a `tablist` whose arrow keys, Home and End move).
  The feed scrolls in itself and the composer stays short (the conversation picker on
  one line with its label, no keyboard hint), so both fit the first screen.
- The layout is the owner's (ui/layout.js): the side panes collapse to a rail with their
  title and counts, any pane can be maximized, the borders between panes and between the
  feed and the message box resize, cards and the message box collapse. Each such control is
  a `<button>` with `aria-expanded`, `aria-controls` and a name (its own text,
  `aria-label` or the heading it collapses); a border is a focusable `role="separator"`
  with `aria-valuenow` that moves with the arrow keys as well as by dragging. Sizes have
  limits that leave the conversation its room. The layout is kept per browser and
  **Reset layout** returns to the default. Details that a list repeats for every row (a
  peer card's machine, hints and buttons) go behind a disclosure button (**Details**) that
  keeps its focus as the list redraws.
- A maximized pane uses the page's width: its cards have no width cap, and what it lists
  side by side in the sidebar's one column lays out in a responsive grid. Maximized, the
  Peers pane shows its machines side by side (`repeat(auto-fill, minmax(440px, 1fr))`), each
  a column with its agents under it, and their CPU, memory and disk charts as wide as their
  column; the sidebar keeps one column (tests/peers_full_view.test.cjs).
- Configuration lives on the **Settings** page (ui/settings.js, `#settings`), not on the
  main page: the main page is for the peers, the feed, the composer and the tasks. Where
  the main page needs a setting it links to its section (`<a href="#settings/github">Set
  up GitHub</a>`), or to one setting's card in it when it means that one
  (`#settings/agent/delegate`: the section, then the card's `data-setting`), never to a copy
  of the control. Leaving Settings gives the focus back to the link that opened it. A new
  setting goes in its section's
  `.settings-section` in ui/index.html as a box with `data-setting="<id>"`, an `h3` that
  names it and a `.setting-about` slot, plus an entry in `SETTINGS` (ui/settings.js) with
  its section, name, what it does in one plain sentence, words a search should find it by
  and how to read its current value. The page fills in what it does and its value, and
  search, deep links and the tests (tests/settings.test.cjs) then cover it. A new section
  needs an entry in `SETTINGS_SECTIONS`, a link in `#settings-nav` and a focusable `h2`
  (`tabindex="-1"`) that opening it focuses.
- The composer never hides its text box or its main button: long helper content
  (the plan explainer) is collapsed by default, remembers whether its owner opened
  it, and the composer scrolls inside itself rather than overflowing. Open, the plan
  explainer keeps its height (`flex: none`; past its maximum it scrolls in itself): a
  box that scrolls in itself is the first a flex column shrinks, so a short window
  would otherwise squeeze it to a sliver.
- Large editing (plans) gets a routed page of its own (`#plan/edit`), with its own
  address, a header that says what it edits, a **Back** and the browser's Back and
  Forward, and the tools for the job beside it, instead of a cramped text box or a
  full-size dialog. See [Forms](#forms), "Pick the container by the work".
- Dialogs are at most `100vw - 32px` wide and `100vh - 64px` tall; their body
  scrolls (`overscroll-behavior: contain`), their title and actions stay visible, pinned
  above and below it, even in a dialog with many fields (a handler's form, a repository's
  Inbox settings at 1366×768 and 390×844).
- Long values (host names, paths, ids) wrap anywhere (`overflow-wrap: anywhere`) so
  they never widen a pane. Buttons never break inside a word: `.btn` sets
  `overflow-wrap: normal`, so a label wraps between words at most. In a row that pairs
  wrapping text with an action (allowed web UI hosts, a shared folder's Task limit and
  Team plan), the action doesn't shrink (`flex: none`), the text takes the rest, and the
  row wraps (`flex-wrap: wrap`) to put the action under the text in a narrow pane.
- A card's title never shrinks below its text. A card head wraps: when its
  `.head-actions` don't fit beside the title they move onto a line below it, aligned to
  the end, and wrap between items; head buttons keep one-line labels (`white-space:
  nowrap`) and the count stays last. A plan card's head does the same.
- Names in running text (a step's, a peer's, `acme/app`) never wrap at their hyphen or
  slash: build such text with `wholeWords(text)` (ui/app/10-core.js), which puts each word
  with a hyphen or a slash in a `.whole-word` span that doesn't wrap. Task titles, what a
  step waits for, its progress, the conversation's notices and the line under the message
  box that says who sees a message do (#1395, #1676). So does each word of a command in
  running text (`pull-requests`, `--profile`, the profile's name), which still copies as
  typed: a renderer builds its `code` with `wholeWords`, and the Settings page's own commands
  in ui/index.html get theirs as the page loads (`settingsCommands` in ui/settings.js). In
  ui/index.html's own text, put such a word in a `.whole-word` span (`never-approve`); never
  write a non-breaking hyphen instead. Don't cut a name with an ellipsis: a step chip shows
  its whole name and peer, the peer on a line of its own under the name where the column is
  narrow.
- The top bar wraps: in a window too narrow for all of it, what doesn't fit goes on a
  second line, the theme switch at its end. Its buttons sit in the middle of their line, as
  the theme switch does, so they share its buttons' baseline (#1676).

## Design tokens

Use the CSS custom properties in `ui/app.css`; never hard-code colors.

| Token | Use |
| --- | --- |
| `--bg`, `--surface`, `--surface-2`, `--surface-3` | page, cards, insets, chips |
| `--text`, `--muted` | body text, secondary text (contrast at least 4.5:1 on its surface) |
| `--accent`, `--accent-soft` | primary actions, links, selection |
| `--success`, `--info`, `--warn`, `--danger` (and their `-soft`) | status only, always with a word or icon |
| `--radius`, `--radius-sm` | cards and dialogs, controls |
| `--font`, `--mono` | text; identifiers, commands, plan text |

Spacing follows a 4 px grid (4, 6, 8, 10, 12, 16, 20). Body text is 14 px,
secondary 12.5 px, headings 13 to 16 px; never below 12 px, badges and notice times too
(the UX check, #1395).

## Components

- **Buttons:** one primary button per form or dialog (the action it exists for),
  on the right; Cancel to its left. Labels are verbs with an object ("Import
  plugin", "Save changes"). `.danger` for destructive actions. While a request
  runs, the button is `aria-disabled="true"`, not `disabled`, and says so ("Importing…"):
  `busyButton()` in `ui/app/10-core.js` keeps its focus, ignores a repeated click, Enter or
  Space, and restores the button when the request ends, on success and on error. A caller whose
  request isn't one function uses `markBusy()`, and a button drawn again while it runs
  `drawnBusy()`; the page holds activation on any busy button before its handlers. It looks like
  a disabled button, with the focus ring still visible. A `disabled` button can't be focused or
  read, and loses the keyboard's place mid-action. `tests/ui.rs` lists the few controls the
  scripts still disable, each with why (checkboxes, options that don't apply).
- **Icons on buttons** (#1874): a `.btn` that does a common action shows its icon before its
  label: `data-icon="name"` in `ui/index.html`, `"data-icon": "name"` in `el()`. The stylesheet
  draws it (`.btn[data-icon]::before` in `ui/app.css`) as a mask in the text's color, so it
  follows the theme and the button's states, stays when code rewrites the label ("Saving…"),
  and adds no element; in forced colors it takes the system color of its button's text
  (`ButtonText`, `LinkText` on a link, `GrayText` when disabled). The label stays the button's
  name: the icon is decoration.
  - One meaning per icon, the same everywhere: `close` (Close), `fullscreen` (Full screen; its
    corners turn in while it is pressed), `external` (opens a new tab), `documents`, `start`
    (Get started), `reset` (back to the defaults), `refresh` (again: Reload, Try again, Check
    now), `back`, `next`, `copy`, `download` (and imports), `add` (Add, New, Create), `save`,
    `trash` (Remove, Delete, Discard, Clear), `run` (Run, Resume), `pause` (Pause, Hold),
    `stop`, `search`, `send`, `schedule`, `plans` (plans and their graphs), `edit`, `settings`,
    `sign-in`, `link` (Link, Connect), `sparkle` (a model drafts, reviews or improves),
    `invite`, `select`, `more`, `power` (Turn on or off), `book` (playbooks), `issue`, `idea`,
    `pull-request`, `chat` (Try a question), `approve`, `reject`, `upgrade`.
  - A button whose words flip (Pause and Resume) sets its icon with them.
  - Words only: Cancel, OK, Done and Skip, which answer a dialog rather than act, so the
    action beside them stands out; settings switches whose words state the setting;
    link-styled buttons (`.btn.link`); and the buttons the Plans view and the plan graph draw,
    which are sized from their words.
  - A new icon goes in `ui/app.css` with the others: a 24 × 24 SVG of `path`s only, stroked as
    the rest are. `tests/button_icons.test.cjs` fails on a name the stylesheet doesn't draw
    (which would show a filled square), on an icon nothing uses, and on an icon on a words-only
    button.
- **Status chips** (`.status`, drawn only by `statusNode()` in `ui/app/12-status.js`): each
  is an icon and its status's word, in its color. Text always, color second. Running means
  work happens for it now (a model or a check). A step that hasn't started says Waiting in
  gray. When a step is underway but only waits, the words beside its chip
  (`.status-detail`) say what it waits for: GitHub, the merge, a retry, another peer, or a
  free slot. The chip's tooltip keeps the details. A label that isn't a status (a check's
  result, a kind, an access level) is a `.tag`, never a `.status`.
  - **One closed vocabulary.** Keep what a part is doing (its lifecycle: Waiting, Running,
    Paused) apart from how it ended (its outcome: Done, Failed, Skipped, Cancelled), with one
    word, one icon and one color per state, the same on a card, the summary strip, the graph
    and the feed. A new word is a new state, never a synonym: two words make the owner wonder
    whether they are two states. The server gives each task, graph step and run summary its
    `state` in this set (`src/status.rs`), and a run's steps rolled up as `{worst, text}`;
    the page defines it once (`statusSet()` in `ui/app/12-status.js`), worst first:

    | State | Word | Icon | Color | It means |
    |---|---|---|---|---|
    | `failed` | Failed | ✕ | danger | It ended with an error of its own. |
    | `timed_out` | Timed out | ◔ | danger | Its `timeout=` stopped it. Never shown as Failed. |
    | `lost_contact` | Lost contact | ↯ | warn | Its peer went away (the connection dropped, or it stopped or went offline), and the work may be running still. Never shown as Failed. |
    | `needs_you` | Needs you | ! | warn | It waits for its owner: a sign-off, a person's look at its pull request, a merge left to them, held, or theirs to make, a question. |
    | `cancelling` | Cancelling… | ◌ | warn | A stop was asked for and the peers running its work haven't all confirmed it. |
    | `paused` | Paused | ‖ | warn | It doesn't run now and resumes: its owner paused it or its plan, or it waits for its peer to resume. |
    | `running` | Running | ▸ | accent | Work happens for it now (a model or a check). |
    | `waiting` | Waiting | ⋯ | gray | It hasn't started, or it is underway but only waits (GitHub, a slot, a peer). |
    | `resumed` | Resumed | ↻ | info | The page's own: a later run of its plan took the step up. |
    | `cancelled` | Cancelled | ⊘ | warn | A person or its plan stopped it. |
    | `skipped` | Skipped | » | gray | It won't run: a step it needed didn't succeed. |
    | `done` | Done | ✓ | success | It finished. |

    Paused (it resumes) and Skipped (it won't run) are two chips. Timed out and Lost contact
    are never Failed: lost contact means the work may be running still, and calling it failed
    invites a second run. The chip's tooltip keeps the details. In forced colors a chip keeps
    its icon, its word and a border: the text and the icon stay when the colors go. The
    status in Tasks, the feed, the Inbox and the step and plan cards is always this chip. The
    UX check's rule 7 (`e2e/ux/status-vocabulary.mjs`) gates: it fails a chip whose state
    isn't in the set, whose words aren't its state's word or whose icon isn't its state's, a
    word drawn in two colors or with two icons on one screen, and two words sharing an icon.
  - **Roll up to the worst child, in words, most severe first.** A plan's card says "1 failed
    · 2 need you · 5 done", not "Running" because one part is (`statusRollUp()` on the page,
    `roll_up()` in `src/status.rs` on the server). The parts are counted in the table's
    order, worst first. A count with no word, or only a color, says nothing to a screen reader
    or a colorblind owner.
  - **Failures first, recovery beside them.** A plan that finished or paused opens with its
    failed and needs-action steps expanded and the passed ones collapsed. Each failed step
    shows its error, one recovery button and a link to itself, so the owner can paste it to
    someone. Why: what went wrong is what the owner came back for.
  - **A log or step output pane** has **Pause** and **Follow**, a search scoped by what it
    covers ("in 3 open steps") and a **Clear** that asks first. A stream never traps the
    page's scrolling: the wheel scrolls the page once the pane is at its end. Why: a log that
    keeps moving can't be read, and one that keeps the wheel traps the page.
  - **Cancel, Hold and Re-run are staged.** Say what stops and what is kept, and offer the
    gentler option first (**Hold** before **Cancel**). A stop that has to reach several
    peers reads "Cancelling…" (its status chip) until each confirms, names those still
    stopping, and offers **Force stop** after a stated time. Resume says what it keeps:
    "Resume from step 4 · 3 finished steps kept". Why: a stop that says "Cancelled" while a
    peer still works invites a second run. *To follow:* naming the parts still stopping, and
    **Force stop**.
  - **An approval gate shows its policy, its reason, its consequence and its lifecycle
    before its buttons.** Name the buttons by their outcome ("Approve and merge"), show a
    deadline or "no deadline", and then say "Timed out" when it
    passes. "Auto-approved by policy (repo X)" never looks like a person's approval, and a
    Stand-in draft never counts as the owner's. A gate is where approval fatigue starts: the
    less a card makes the owner work out, the less they click through.
- **Badges** (`.badge`): short facts (access level, source, TSG state).
- **Lists:** each item has a title line, a meta line, then actions. Actions sit on
  the item, not hidden in menus, except the less used ones of a digital worker (its **More…**,
  #4328) and of a peer on the allowlist (#4448). A peer's title line is its name and what it
  is doing (its load badge); meta lines are muted, never link-colored, and a long description
  shows two lines with **More**.
  - **Cards or a compact list.** A list of work (Tasks) can offer both: cards for reading, a
    compact list for scanning many, the owner's choice remembered per browser. In a compact
    list, numbers are tabular (`font-variant-numeric: tabular-nums`) and right-aligned, so
    durations and counts line up. Why: reading one run and scanning fifty are different jobs.
- **Names** (#1890): where people read who did something or which peer it was, show the
  name they chose. The owner is their display name (**Your name**, `state.me.display_name`)
  in the header and on their own feed lines, else the profile's name; a peer's owner is the
  display name that peer sent (`display_name`), if any. A peer is its shown-as name
  (**Rename…**): name it with `peerNameNode()`, or `peerTargetParts()` and
  `peerTargetText()` for a target, never its bare `name`. A peer shown by another name keeps
  its real name in its tooltip and accessible description (`peerRealName()`: `title` and
  `aria-description`, *Real name: belton-devbox*), and shows its real name again once the
  shown-as name is cleared. Plan text, `@peer` targets, what a control sends the API and the
  CLI keep real names: the plan editor and **Move to…** accept either name and save the real
  one.
- **Avatars** (`avatar()` in `app.js`, `ui/avatars.js`): every agent, digital worker, squad
  and factory agent has one, drawn in the page from its key: a mirrored 5×5 pattern on a
  gradient of two near hues. An agent's key is its endpoint id, so its avatar is the same in
  every agent's web UI and a name can't copy it; a chat message's avatar is the key it came
  from. The shape says what it is: circles for agents, hexagons for digital workers and
  factory agents, rounded squares for squads. A corner badge marks the boss (a crown), another
  person's peer (a person), a digital worker (a robot), a custom agent (a spark) and a squad (a
  group); your own peers keep the plain circle. The kind comes only from what this agent knows
  (`agentMark()`, [docs/avatars.md](avatars.md)), never from a name a peer gives itself. The
  picture is decorative (`aria-hidden`): an avatar with a kind says it in words, its tooltip
  and a visually hidden text, and the name is always beside it; presence is also said in
  words. The badge takes the theme's colors and the system's in forced colors; the small
  avatar (18 px) leaves it out, keeping the words, and its presence dot stays inside its box.
  A machine's mark (`machineMark()`), a screen drawn from the machine id its agents report,
  sits after the name of each agent on that machine, except on the allowlist, whose groups
  name the machine. Never an image from a peer.
- **Menu buttons** (`menuButton()` in `ui/menu.js`): for a setting whose choices each need
  a line saying what they do (a peer's or digital worker's **Availability**). The button
  names the setting, not its value; the menu checks the current choice, disables the ones
  that don't apply, and opens above the page (it never clips in a scrolling panel). Arrow
  keys, Home and End move; Escape closes and focus goes back to the button. A list doesn't
  redraw under an open menu (`deferWhileMenuOpen`). Never for an item's actions, with two
  exceptions: **More…** on a digital worker (#4328) and on a peer of the allowlist (#4448),
  which holds what its row has no room for. An action there that doesn't apply is disabled and
  says why, and names its item to screen readers (an item's `name`). In a long list, give
  `items` as a function: the menu is then built as it opens.
- **Activity feed:** messages are bubbles; notices are left-aligned rows: a mark of their
  kind (warnings and errors tinted too), their words, then their time. A long notice shows
  its start, cut at a word, with **Show more**. Notices link only the GitHub issues and pull
  requests they name, in short (*acme/app#712*), and evidence runs, which open in the page;
  commits show their first 10 characters with the rest in the tooltip. **All**,
  **Messages** and **Activity** choose what it shows.
- **Tabs** (`role="tablist"`): for sibling sections of one dialog; arrow keys move
  between tabs.
- **Sections** (#1849): a long dialog, a dialog's tab or long help is a column of section
  cards, with one set of classes for all of them; see [Sections](#sections).
- **Switches of radios** (`role="radiogroup"`: the message box's Chat, Run task, Plan and
  Lead, Edit | Preview, a plan view's Graph, Timeline and Table): choosing one sets
  `aria-checked` and the one tab stop on the group's own radios only, never on whatever else
  carries the same data attribute: the message box keeps its mode in `data-mode` for its
  layout, and a form's role allows no `aria-checked` (#1676). In a form, New topic's source is
  the same switch made of native radios in a `<fieldset>` (`.radio-switch`), whose keys and
  names are the browser's (#4594).
- **Drop area** (`.file-drop`, New topic's file, #4594): a field that takes one file. Its
  button opens the picker, a file dropped on it is chosen the same way, and it shows the file's
  name and size with **Remove**. The browser's own file input stays hidden, so the button takes
  the field's hint, problem and focus. A file dropped beside it is refused, never opened.
- **Plan graph** (`planGraph.show()` in `ui/plan-graph.js`): a plan's steps as SVG, drawn
  from the plan view's layout (`ui/plan-layout.js`) at 100% and never shrunk (no text under
  12 px, nothing cut; a long plan scrolls, and zoom never goes below 100%). A focusable card
  (`role="button"` when it does something, else `role="img"`) per step, as tall as its lines,
  shows its status as an icon, a color stripe and words, its name, what it does (the first
  sentence of its task on two lines at most, ending with "…" when cut), its kind and who runs
  it, its checks, and its model and effort. A running plan's status line says where a step
  runs, its attempt, for how long and what it is doing now; how long it took; why it failed;
  or what it waits for. Hovering (after a moment) or focusing a card shows its whole task
  under it: the pointer can move onto it, and Escape hides it without closing the dialog; the
  card's `desc` says it to screen readers as its `aria-describedby` (the `desc` is
  `aria-hidden` and out of the card, in the drawing's `defs`, so it isn't part of what the
  card shows), so the tip is `aria-hidden`. A plan of
  several parts has a header per part, a `role="button"` with `aria-expanded` that folds it.
  Tab goes through each part's header and its steps in plan order, and the arrow keys follow
  the arrows across wrapped rows. Each card's accessible name says its lines as drawn (its
  name, what it does, its kind and who runs it, its status in words), then what only its
  arrows and links show; a part header's and a link's start with their lines too. A card's,
  a part header's and a link's SVG text elements have a space between them in the page, which
  SVG doesn't draw, so their lines read apart, as their names say them (#1676). Arrows
  carry no labels: the legend says what each line means. It
  always has a legend and a **Table** view of the same steps and links: the legend in short
  (the arrows and the statuses) on one line under the toolbar while it fits, and in full behind
  **How to read this**, a disclosure button of the toolbar (`aria-expanded`, `aria-controls`),
  closed at first, with what the view shows, what each card says and the keys. Those stay the
  drawing's description (its `aria-describedby` names them) while they are hidden. It keeps
  focus (on a step, a part's header or a link), the view and its zoom when it is drawn again (a
  part with the focus in it stays open), and sets SVG text with `textContent` only, its size
  and weight as attributes so it draws as the layout measured it. The table scrolls in its own
  box (a named `role="region"` with `tabindex="0"`),
  its header row and Step column sticky and opaque; its cells stay table cells (a row of links
  goes in a `div` inside its cell), names and other identifiers never break inside
  (`white-space: nowrap`), and a row's action is an icon button with an `aria-label`
  (docs/plan-table.md). It has no column that would say "—" on every row (Model, where no step
  has a model) and names in one column, Depends on, what a step runs after and the step whose
  work it applies, so a long plan's table fits a 1024 px window without scrolling sideways.
  Zoom works from the keyboard too (+, −, 0). Over a running plan's graph, its
  summary strip (`ui/plan-summary.js`) has a segment per step: a button at least 24 × 24 px in
  its status's color and with its status's icon, named with the step and its status in words,
  that goes to the step's card and opens its part. The segments are one `role="toolbar"` with
  a single Tab stop (the arrow keys, Home and End move along it), and an update changes them in
  place, keeping the focus. Under them, the counts by status in words, each with the same
  swatch. A running plan's graph also offers a **Timeline** (`ui/plan-timeline.js`) in the
  same `role="radiogroup"` as **Graph** and **Table**: a list of rows, a step's name then its
  words (its status, peer and how long it took, or what it waits for), with its bar, its
  stripes for waits and the line for now `aria-hidden`; bars are placed in percent through the
  CSSOM, never a style attribute. Its box scrolls in itself, a named `role="region"` with
  `tabindex="0"` as the table's is. **View graph** shows the plan view in a `dialog.tall` up to
  1400 px wide (`#graph-dialog`), where the box of the Timeline or the table fills the height
  the heading, strip and tools leave, never under 200 px: a window too short for it scrolls the
  dialog's body instead. The drawing's canvas is as tall as the drawing (and the tip under a
  card, while it shows), up to that height, where it scrolls: a one-row plan's canvas is no
  taller than its row, and its drawing ends at its lowest card or arrow and its margin (#1395).
  It is never under 200 px either, or under the drawing where that is less. The dialog opens
  before its graph is drawn, so the graph is laid out for the dialog's own width from its
  first drawing, at 100% (#1676). Nothing that
  explains the view shows over or under it until **How to read this** is opened, and the strip
  keeps its segments on one row and its counts and waits on one line where they fit, so the
  graph gets most of the dialog.
- **Plans view** (`plansView.show()` in `ui/plans-view.js`, from `plansGraph.of()` in
  `ui/plans-graph.js`): every plan here as one graph, drawn as the plan graph is, from the
  plan view's layout (`sideBySide`: plans no wait joins sit side by side) at 100% and never
  shrunk. A focusable card per plan (`role="button"`: it opens the plan's view, as **View
  graph** does), per peer and per wait no plan will meet (`role="img"`); a wait no plan will
  meet is flagged by an icon, a border and dashed arrows, never by color alone. Arrows carry
  no words of their own: each ends at the line of its card that says what the plan waits for,
  and is said in that card's name with where it comes from. A plan card's buttons (**Pause
  plan** or **Resume plan**, **Start now**) are `role="button"` groups in the drawing,
  targets at least 24 × 24 px under the card's lines, pressed by Enter, Space or a click. They
  send what the card's buttons in Tasks send and, while that runs, say so and are
  `aria-disabled`. **Start now** asks first with `confirmDialog()`, its `focusFallback`
  finding the button again (an SVG element is no `HTMLElement`). **Plans** in the Tasks header
  shows it in a `dialog.tall` up to 1400 px wide (`#plans-dialog`), drawn again from the
  page's state as it changes (it polls nothing), keeping the focus on its card, link or
  button, and changing in place what only says other words (#2332). A peer offline, on standby
  or a squad's member not connected, has its status's icon (a power sign) and a dashed outline
  beside its words; a full one (its machine at its task budget) its stripe in the warning color
  beside its words: never color alone.
- **Plan designer** (`planDesigner.mount()` in `ui/plan-designer.js`): the plan graph,
  editable, beside a side panel (an `aside`) with the chosen step's options. The plan's
  text stays the source of truth: an edit rewrites only its steps' lines, keeping comments.
  Every action has a keyboard path: Enter on a node edits it in the panel and focuses its
  first field, Escape in the panel goes back to the node (not out of the dialog), Delete
  deletes the focused step and moves focus to its neighbour, Ctrl+Z and Ctrl+Y (or
  Ctrl+Shift+Z) undo and redo. The panel's **Runs after** boxes draw and remove arrows;
  dragging from a node's handle (`aria-hidden`) is only a shortcut. The chosen node is
  marked with `aria-current` and a thicker border, not color alone. Toolbar buttons that
  can't act yet use `aria-disabled` so they stay focusable. Field changes apply on
  `change`; a refused one shows in its `.form-error` (`role="alert"`) under the field,
  keeping what was typed, and what an edit did is said in a polite live region. The panel
  is drawn again only when its step changed, and keeps the focused field.
- **Confirm dialog:** `confirmDialog()` in `app.js`, never `window.confirm`, and only for an
  unrecoverable action or one that leads to a merge: a recoverable one runs at once with an
  inline **Undo** (`offerUndo()`, see [Security-sensitive UX](#security-sensitive-ux)). It is
  an `alertdialog`. Every caller passes its own `title` and `confirm`: there is no "Are you
  sure?" or "OK" to fall back on, and a missing one throws. The title names the object;
  the body says what is lost and what stays; the confirm button says the verb and its
  object ("Delete schedule", "Release hold on #1190", "Start plan 668 now"). `danger`
  only makes the button red. An action that leads to a merge or can't be undone passes
  `irreversible`, so the first focus is on Cancel and a stray Enter does nothing; any
  other confirm starts on its action. A release that leads to a merge asks
  first too, and says when the merge happens: "Release the hold on #1190? The boss
  merges it as soon as it's ready: CI passed and sign-offs approved." (#1198). Such a
  button never takes the place of another (Hold merge next to Pause step): put it with
  what it releases, so a click meant for a neighbour, or one while the card is drawn
  again, can't land on it. The UX check's `dialogs` project fails a confirmation that breaks
  this, read from the scripts' text: a label with no object ("Turn off", "Undo it") fails.
  Its contract (an `alertdialog`, where focus starts, no generic words) is under
  [Dialogs](#dialogs).
- **Leaving a changed form dialog:** `guardDialog()` guards every dialog. If any form,
  including one in another tab, changed since opening or its last submission, or its
  submission failed (a `.form-error` says why), the dialog asks before Escape or its
  Cancel or ✕ Close button (`#<name>-cancel`, `#<name>-close`) throws the changes away:
  "Discard <what>?" (the dialog's `data-discard`, else "your changes"), with **Keep
  editing**, which has the focus and goes back to the field, and **Discard**. Unchanged,
  or sent and staying open to show the result, it closes at once. A backdrop click never
  closes it once something was typed. A dialog that only picks what an action runs on
  (Address now's worker picker) has `data-no-discard-guard` and never asks. The plan
  editor isn't a form dialog: closing it keeps its text in the composer. The UX check's
  `dialogs` project opens each form dialog and checks both ways.
- **Settings switches:** an on/off setting is a `<button role="switch">` with
  `aria-checked`, named by the setting, not the action ("Merge pull requests
  automatically", not "Turn off automatic merges"). Under it, a state line (`On`, `Off`,
  or what on means now: "On: held by you since 09:00 · 2 ready and waiting") and a plain
  description of what each choice does and costs, both in its `aria-describedby`. A
  switch that does nothing while another is off is disabled, and a line in its
  `aria-describedby` says why. Related switches share one card (Settings › Merging).
- **Section filters** (`paneFilterBar()` in `ui/pane-filter.js`): a section of a pane that
  can filter or sort its list uses this one toolbar, not its own. Its toggle chips are
  buttons with `aria-pressed` (a pressed one shows a check mark and a thicker border, not
  only color); chips of one kind show what any of them matches, chips of different kinds
  must all match. Beside them, a labelled **Sort** select, the "N of M" count and
  **Clear**, which is `aria-disabled` while there is nothing to clear, so it keeps its
  focus. A polite status line says "3 of 41 shown" once the list settles, and only when
  that changed. The section draws the toolbar once and its list from `bar.apply(items)`, so
  live updates keep the filters and focus stays on the control. Each section's state is
  kept per profile in the browser's storage and in the address (`#tasks?is=failed`, a
  prefix keeping each section's parameters apart), so a reload or a shared link keeps it.
  A section with many kinds of chips gives them in labelled groups (`spec.groups`), the
  rarer ones under a **More filters** disclosure that says how many are on; a group whose
  chips are values its items have (peers, repositories) finds them each time it draws.
  A section with no find bar over it (the allowlist in Settings) can have a labelled text
  filter in the toolbar (`spec.find`), an **All** chip that turns the others off (`all`),
  counts on its chips (`spec.counts`) and its own words for the count (`spec.countText`),
  which the status line says too, each time they change, also while nothing filters.
  A section that only sorts says so: its toolbar is named "Sort …", not "Filter and sort …".
  A section that may hold only a few items draws its toolbar into a hidden host and shows it
  only while `paneFilterWanted()` says so (more than five items, or filters or a sort that
  aren't the defaults) or while it has the focus, so a short list shows only the find bar
  (`paneSectionShow()` in `ui/pane-sections.js`). When the filters hide every item, the list
  says so in a placeholder, not an empty list.
- **Groups in a list** (`taskGroupsDraw()` in `ui/task-groups.js`): a list grouped by status,
  as Tasks is, gives each group a heading whose button (`aria-expanded`, `aria-controls`)
  collapses it and shows its count, "N of M" while filters or the find hide some. A group that
  mixes outcomes, as Ended before today does, counts each ("2 done, 1 failed"). What is
  collapsed is kept per profile in the browser's storage, and the toggle keeps its focus
  while the list is drawn again. Actions over the list (Select failed, Clear finished) act
  on the cards shown and say how many more are hidden.
- **Finding in a pane** (`paneFind()` in `ui/pane-find.js`): the Tasks pane has one find bar
  for all its sections, not one per section. A label above the field, the qualifiers in a
  hint below it, a wrong value in a `.form-error` (`role="alert"`) with `aria-invalid`, said
  once the typing settles. It hides the cards that don't match with the class
  `pane-find-miss`, never `hidden`, so a card a section hides itself stays hidden; a section
  gives its cards what qualifiers read with `paneFindTag(node, record)` as it draws them, and
  is found again each time it draws its list. Under the field, a link per section with its
  count ("Tasks 3 of 41") moves focus to the section's heading; a polite status line says the
  total. The query is kept like the section filters, as `q` in the same address.
- **Lists the server pages** (`panePages()` in `ui/pane-pages.js`): a section that can hold
  more than the page loads, as Evidence runs and the Audit log do, asks the server for what its
  toolbar (`server: true`) and the find ask, rather than hiding cards, and holds the newest
  page. Its count says how many it holds of how many match ("20 of 57"). A **Load older**
  button under the list adds the page before: disabled and saying "Loading…" while it loads,
  its error in a `.form-error` (`role="alert"`) under it with the list kept, what it loaded
  said in a polite status line. The focus stays on the button, or moves to the first card
  added once nothing older is left. A live update asks again for as many as the list holds,
  and an answer to an older request is dropped.
- **Toasts:** confirmation of something that happened ("Imported plugin x"). They
  never carry the only copy of an error that belongs to a form, and never cover the
  composer: they show at the bottom left on wide screens and at the top on phones.
  They never repeat what the page already says: a tab with no session loads nothing
  and says why in the feed, and one whose session ended says so once, in its banner.
  - **Persistence follows severity.** Errors, warnings and completions persist: a toast is
    only the echo of the owner's own, immediate action. A plan that finishes or fails while
    the owner is away gets its card's state and a feed or Inbox entry, never only a toast
    that was gone before they looked.
  - A toast stays at least 7 seconds, pauses while the pointer or focus is on it, and at most
    4 show at once (the rest wait). A toast that carries an action (**Undo**) stays until
    the action's time is up. Anything a person must read or act on is not a toast. Why: a toast
    gone before it was read is a message lost.

## Agent trust and autonomy

Proofkin's handlers and the Stand-in act in the owner's name. The risk is not that the owner
can't find a button but that they trust a draft too much, or too little, or click through
approvals until none is read. These rules keep the owner's trust matched to what an output
deserves. The policies are in [docs/inbox.md](inbox.md#policies) and the Stand-in's in
[docs/stand-in.md](stand-in.md).

- **Show autonomy as a dial, per action, defaulting to the lowest useful level.** Every Inbox
  item and Stand-in draft carries a text chip for the policy that governs it (`off`,
  `practice`, `ask`, `auto`), per repository and per action: "review: ask · approve: auto in
  contoso-labs/widgets". Why: a policy the owner can't see on the thing it governs is a policy
  they forget. A new repository or handler starts at `practice` or `ask`, and raising a level
  is a deliberate step (see [Settings](#settings)). `practice` is a dry run: its draft carries
  the ribbon "PRACTICE – nothing is sent" (see [8.9](#security-sensitive-ux)).
- **Every `auto` path has a stop and a log, and the stop reaches sub-work.** *To follow:* a
  **Stop all auto handlers** control in the Inbox's head and in Settings; Cancel and Hold
  that reach every peer and squad step; **What your handlers did**, a list of every
  autonomous action with **Undo** where its host allows (the audit log has them today). Why:
  an owner who is away can only trust `auto` if they can end it from wherever they are.
- **Preview the intent before a consequential action, with three exits:** **Proceed**,
  **Edit** and **Handle it myself**. Say each step as a plain action: "Merge #1190 into main
  after CI passes", not "Run merge step". Why: the owner approves what they understood, not
  what the model called it.
- **Explain *why* with recorded facts, next to the action.** Show the policy applied ("repo
  X: approving = auto"), the inputs (as links) and what it declined to do, and go deeper as
  the stakes rise. Build it from policy and evidence records, never from the model's prose,
  and keep citations apart from the body so they can't be mistaken for it. Why: a model's own
  account of its reasons can be wrong; the records can't.
- **Calibrate trust on the output itself.** Say its scope, its sources and its uncertainty in
  words: "Based on 3 sources; couldn't see the Teams thread", "Likely", "Unsure". No
  percentages: nobody measured them, and a number reads as fact. Why: people check what
  looks doubtful and wave through what looks fluent.
- **When unsure, scope down.** Ask one question, offer up to 3 labelled options with the most
  likely first, or queue it for the owner. Never guess a consequential action: a wrong guess
  acts in the owner's name.
- **Label AI authorship where it is read and where it is sent, and make a draft look unlike
  a sent item.** A draft says "Draft – nothing sent" and shows its audience; a practice draft
  says "PRACTICE – nothing is sent" and a live place "LIVE – posts as *name*". A posted item
  says "Posted by Stand-in for you, 09:41" with its AI label (the label
  [docs/inbox.md](inbox.md) promises on everything a handler posts). Words and an icon in an
  element of their own (`trustLabel` in `ui/app/10-core.js`), never only color or position
  and never part of the drafted text: the failure to prevent is a draft read as sent, or a
  sent message read as a draft.
- **Make correction cheap.** **Edit**, **Undo** and **Retry** sit next to generated content.
  Acknowledge feedback and say what it changes: a grade says "Counts toward triage accuracy;
  doesn't change triage". An error is repaired in plain words, not apologised for. Why: once
  correcting costs more than doing it by hand, the owner stops correcting.
- **Design review as a task, and expect over-trust.** A sign-off card inlines the diff
  summary, the check results and the source links, and marks what it couldn't verify. It
  shows what the approval is bound to (see [8.5](#security-sensitive-ux)). Why: a
  card that only asks "Approve?" gets approved unread. *To
  follow:* count how often an approval is given unchanged and untouched, and treat a rate
  near 100% as a warning, not a success.
- **Show the speed and cost trade-off where a model or an effort is picked.** Give relative
  speed and cost in words, a recommended default, and the run's real time afterwards, and
  announce when a default changes. When the boss got `--providers copilot`, plan drafting
  silently defaulted to max effort: a draft took about 1.4 minutes at high and about 7 on
  average at max, up to 54. Why: a default that silently got five times slower looks like a
  hang.

## States

Every list and panel defines three states:

- **Empty:** what this is for and the one action that fills it ("No plugins yet.
  Import one from a folder, a GitHub repository or a git URL.").
- **Loading:** keep the previous content, disable the triggering button and change
  its label; for longer waits say what is happening ("Fetching for review…").
- **Error:** inline, next to what failed (`.form-error` with `role="alert"`), in
  the server's words, with the input kept. A request no answer came back to says the
  page can't reach the agent, never the browser's "Failed to fetch".

**Live work:** work running on a peer says what it is doing now, in a line under
its status ("waiting for a free slot on worker (next in line)", "attempt 2 of 3:
…"), not only "Running". A repeated round says which it is ("CI fix 2 of 2 · attempt 1
of 2"). Under the status line, a model's activity shows only while a model works; while
the work waits, the line says since when. A group of work (a plan, a team run) is one card: a bar
of its parts' states, the parts in the order they can run, and one Cancel for the
whole group. A peer's load is a badge ("idle", "1/2 busy · 1 waiting") with the
details in its tooltip. Updates replace text in place: they never move focus or
the scroll position, and screen readers hear when a part finishes (a polite
status), not every update. Timers and counts change only their words, in place (`tickTimers()`
and `sayInPlace()` in app.js, and `planGraph.patch()` for the plan view and the Plans view, which
keeps every element of a drawing whose shape didn't change): a tick never draws its card or its
section again (#2332). A section the page draws again as its state changes isn't drawn while it is
hidden (a collapsed pane or card, another tab's pane on a phone, the page under Settings, a
view not chosen): it puts its drawing off with `deferWhileHidden()` and is drawn once, with the
latest, as it shows again, or at once (`drawPutOff(node, true)`) for a link that goes to one of
its cards. The counts it gives elsewhere (a pane's head and rail) change all the same. It waits
too while it is in a closed `<details>`, and while the page is in the background
(`document.hidden`), until the page shows again (#3184). A live update doesn't draw its pane at
once: it asks for it with `requestRedraw(pane)` (`ui/app/14-redraws.js`), and the pane is drawn
once at the next frame, from the state then, however many events asked meanwhile; a burst that
goes on frame after frame is drawn once it stops, at most about 130 ms later. Tests that check a
pane right after an event call `flushRedraws()`, the frame. For a long list, use the shared
helpers there: `reconcileList()` keeps each row's element by its key, its focus and the list's
scroll; `windowList()` draws a page of rows at a time with **Show N more**, and once it draws,
says how many show in a visually hidden status (a live update doesn't speak there);
`drawInChunks()` splits a big first draw into chunks of about 40 ms, a frame apart. To draw a
row again only once it changed, give `reconcileList()` the `create` and `update` of
`keyedRows(draw, says)`: `says(item)` is a string of everything the row shows and does,
including the day its times are said from (`stampDay()`), and a row is drawn again only once it
differs. The connected peers, Needs you and the stand-in's Messages draw so.

**An update never moves what the reader looks at** (#5173). Draw only the areas whose part of the
state changed, and only the cards that changed: `requestRedraw("tasks", { rows: true, ids })`.
Draw Tasks whole only for what every card may show; a card that then says the same stays the same
element. What a card says beyond its own tasks, such as its place in a peer's queue, goes in
`taskCardSetting()`, so a change of it draws that card. Whatever draws Tasks, or something above it
in its pane, runs in `keepTasksPlace()`: the first card in view stays at its height on the screen as
cards above it grow, go or come, and a focus whose control was drawn again goes to the like
control, else to the card's heading, with `preventScroll`, never to the page. A pane at its very
top stays at its top, so that what comes first shows, unless the focus or selected text is in a
card. An update says nothing aloud that it didn't before.

## Live data

Runs go on for minutes or hours on other machines, and the owner looks away. These rules keep
what the page shows true, still while someone reads it, and honest when it can't be.

- **Climb the wait ladder.** An action is acknowledged at once; past about 10 seconds, show
  honest progress: steps of the total, the current step, elapsed time and a way out ("Step 3
  of 7 · running 2:14 · Cancel"). Never an invented percentage or time left. A spinner is
  only for a fetch inside one card. Why: an invented number is read as a promise.
- **Acknowledge a click within 100 ms, and be optimistic only where it can be undone.**
  Marking something read can show at once; **Approve**, **Merge** and **Send** stay
  "Approving…", "Merging…" and "Sending…" until the server confirms, and carry an idempotency
  key so a second click or a retry can't act twice. Why: a click with no answer gets clicked
  again, and a merge shown as done before it failed has already been believed. A busy button
  is `aria-disabled`, keeping its focus, not `disabled` (see [Buttons](#components)); the key
  comes from `busyButton()` and stays the same across retries until one succeeds. The agent
  acts once for a key: a repeat with it gets the first answer, and one sent while the first
  still runs is refused with 409 (`src/ui/idempotency.rs`).
- **Needs you is a state of its own.** Its chip says **Needs you** wherever the work waits for
  the owner. The **Needs you** strip (`ui/app/27-needs-you.js`, #2619) pins it at the top of
  the tasks pane, above the approvals, the Inbox and Tasks, headed "N need you": approvals,
  merge holds, merges left to you or yours to make, steps that need a person, plans whose start
  waits on you, lessons pull requests whose repair waits for you to pick a worker (#3995), and
  Inbox requests, sign-offs and drafts to grade. Each row says what, where, why and since when
  (where that is known), with the Needs you chip
  (never Failed), and goes to it; sign-offs and merges first, then questions, then grading,
  each oldest first, and past five the rest fold under "N more". It has no dismiss and no
  collapse: a row goes once it is resolved. Tasks still groups such work under **Needs you**.
  Why: what waits for the owner is the one thing the page must not let them miss.
- **Layer background completion, quietly.** An in-page summary first; a count in the tab's
  title while the tab is hidden; a system notification only for **Needs you** and for work
  that finished, with permission asked from a click, never on load. Hidden tabs close the
  event stream (#2020), so refetch on return and say what changed ("Since you were away: 2
  plans finished, 1 needs you"). Once seen, a notice goes quiet. Why: a notification for every
  step teaches the owner to ignore them all.
- **Live data never moves under the pointer or under a decision.** While the pointer or
  focus is inside a card, or an approval dialog is open, hold the order and size of what
  is on screen and queue the changes behind "Show 3 updates". Reserve a fixed slot for a
  card's "now doing" line so a longer line doesn't shift the buttons. If the content of an
  approval changes while it is open, say "Updated 12:04 · Review changes" and don't swap it
  silently: a click on the old button must not approve the new content (the Inbox's sign-off
  already names the change's SHA-256 and refuses another).
- **A real pause for live updates.** The top bar's **Pause live updates** button
  (`aria-pressed`) holds what the event stream brings the feed, Tasks and the evidence runs,
  a reconnect's new state too, and stops the Tasks pane's running times; while it is pressed,
  the bar and each part read "Paused · 3 updates waiting". The owner's own message and the Ask
  conversation still show. Resume applies what waited in the order it came, with no toasts
  (WCAG 2.2.2: information that updates by itself for more than 5 seconds needs a way to
  pause it).
- **Announce transitions, not ticks.** A polite status says only that a part finished or
  failed, that something entered or left **Needs you**, or that the connection was lost or
  came back, and joins a burst ("4 steps finished"). A live region holds no elapsed time, no
  percentage and no button. A newest-first feed is `role="feed"`. Why: a screen reader that
  says every tick can't say anything else.
- **Stale data and a lost connection are visible states.** Show how fresh a view is: the
  feed, Tasks and Evidence runs each say "Live · updated just now", then the time (through
  `stamp()`), and a hidden tab shown again reads its state and says "updated just now". On a
  lost event stream keep the cards, mark them "Last seen 12:04" and show one banner, with the
  **Lost contact** status (never Failed) and "Reconnecting…", that clears itself once the page
  has the agent's state again (the header's connection pill announces the change; the banner
  isn't a second live region). Work out elapsed time from timestamps, not from a counter that
  stopped with the stream. Why: an old view that looks live is believed.
- **Reduce motion without freezing the "alive" signal.** Under `prefers-reduced-motion`, a
  running part shows a still icon and ticking elapsed text rather than nothing. Keep about
  3 animations running on a screen at most. Why: a still screen reads as a stuck run.

## Inbox and triage

The Inbox ([docs/inbox.md](inbox.md)) is a queue of what people ask the owner for, and the
risk is a queue that hides what matters or looks emptier than it is.

- **Queue by who must act.** Sections: **Needs you**, **Handlers working**, **Snoozed**,
  **Ignored**. Only **Needs you** drives badges and the tab title, and it is also in the "N
  need you" strip above the Inbox (see [Live data](#live-data)). Rank it by what it blocks:
  sign-offs and merges, then replies, then grading. A request done elsewhere has left
  **Needs you**: it shows an outcome chip with its reason ("Done elsewhere: merged") and
  counts in no badge or count. Why: a badge that counts everything stops meaning
  anything. *To follow:* **Handlers working**; today the Inbox has the requests' states
  (`waiting`, `new`, `triaged`, `done_elsewhere`, `ignored`), and **Snoozed** folds those
  snoozed apart.
- **Rows stay compact; a request reads in its pane**
  ([#2893](https://github.com/mcbelton/proofkin/issues/2893)). A row is one line or two: what
  it is about, a reason chip, where, when and how many messages, and its state or outcome chip.
  Selecting it opens one reading pane beside the list on a wide panel and under its row on a
  narrow one, with everything else, as the stand-in's Messages workspace does. The arrow keys
  move between rows only while a row has focus; Enter opens the pane and Escape goes back to
  the row. Why: a queue of full cards shows a handful of requests at a time, and the owner
  scans before they read.
- **Every row says why it is there and what became of it.** A reason chip ("Mentions you in
  #widgets", "Review requested") and an outcome chip ("practice draft", "auto – done
  09:41"), both words, both filterable. Why: the owner decides faster, and checks what a
  handler did without opening it. Today a request's row has its reason chip and, done
  elsewhere, its outcome ("Done elsewhere: merged"). *To follow:* a handler's outcome on the
  row, and filters by reason and outcome.
- **Fold like requests into a group, and fix the cause there.** Requests with the same reason,
  repository or place, state and triage outcome show as one row saying how many and why ("110
  review requests in widgets · no handler takes pull request reviews there"), newest first
  inside, folded while it holds more than three. It offers the fix of their cause where one
  exists, which opens the form filled in and saves nothing until the owner saves ("Add a
  pr-review handler for widgets…"), **Snooze all N…**, and **Ignore all N**, which asks first,
  naming the count, and leaves **Undo** where the group was. Why: a hundred alike rows hide the
  few that differ, and they share one cause the owner can fix once.
- **Snooze before Ignore, and let an ignored request return on a new direct ask.** A
  request the owner ignored comes back when someone asks them directly again (a new
  @mention, a new review request, a new 1:1 message about it or a new assignment), is
  triaged again, and says so ("Back: Bob asked you again, 09:41"); ordinary chatter doesn't
  bring it back ([docs/inbox.md](inbox.md#requests)). **Snooze** puts a request off until a
  time, or until there's new activity, and it comes back on its own
  ([#2621](https://github.com/mcbelton/proofkin/issues/2621),
  [docs/inbox.md](inbox.md#a-snoozed-request)). Either way, **Undo** stays inline on the row
  that was ignored or snoozed, not in a toast alone. Why: most of what the owner puts off they
  mean to come back to, and Ignore is for good.
- **Bulk actions act only on rows that are both selected and visible, and say how many.**
  "Ignore 4 requests"; "Triage 4 again"; "4 of 12 shown selected · 3 hidden by filters". A
  filter that hides a selected row deselects it. One call takes the IDs and answers for each,
  so the bar says what was acted on and what wasn't, and why. A bulk Ignore of more than one
  asks first, naming the count, as it settles requests the owner may not have opened, and
  leaves **Undo** inline in the bar. A list of rows with
  buttons in them is a list, not an ARIA listbox. Why: acting on rows the owner can't see is
  acting without their knowing.
- **A long list is paged, and live updates don't move it.** The list shows the first 50 rows
  or groups, then **Show 50 more**, which focuses the first new row. A live update shows "3 new – show"
  and never reorders or removes the rows under the pointer or the focus. Why: a row that moves
  as the owner clicks is the wrong row acted on.
- **Up and Down move between rows while focus is in the list.** **Enter** opens the reading
  pane and **Escape** goes back to its row. These keys are scoped to the list, as the next
  rule says.
- **Single-key shortcuts are scoped, or can be turned off, and are listed.** A key that
  types a character (WCAG 2.1.4, level A) only works while focus is in the control it
  belongs to, or can be turned off or remapped. List them in a "?" dialog and in
  `aria-keyshortcuts`. The Tasks find's **/** works anywhere on the page but a text field or
  a dialog, so it needs a switch that turns it off (*to follow*). Why: someone using speech
  input or a sticky key can fire a one-key shortcut by accident.
- **Distinguish loading, off, empty, nothing found, and a source that failed.**
  An error is never "inbox zero". "Nothing waits for you · checked 09:42 · Teams, GitHub OK"
  is not "Teams couldn't be read: Retry", and the second is an alert that names the source.
  Never call a source OK when the Inbox is off or its last check is stale. A filter that finds
  nothing says so and offers **Clear filters**. Why: an empty list after a failed read says
  all is well when nothing was checked. The Inbox shows each of these states
  ([docs/inbox.md](inbox.md#what-the-panel-says-when-it-lists-nothing)).

## Forms

- Labels above fields; hints below in `.muted.small`; examples in placeholders end
  with `…` ("e.g. nightly-learn…").
- Validate on submit, show errors inline, and focus the first field in error.
- Check a form on the client first, before any request: required fields and ranges, in the
  dialog's own words (a form with `novalidate` still checks what its inputs' `min`, `max` and
  `required` say), and a number with a range gets `min` and `max` so a value out of range is
  caught as it is typed, not after a round trip. An error the server still answers is mapped
  to its own field, never to the first or the nearest one: that field gets `aria-invalid`
  and focus, and its error (`.form-error`, `role="alert"`) is its `aria-describedby`; an
  error about a part with no field of its own, such as a list of choices, marks each of its
  choices. Write each error as a sentence that uses the UI's labels, with a capital and a
  final period ("Give Follows' looks a day as a whole number from 1 to 5000."), not the
  server's field names, the CLI's words or an escaped string; show a value as typed. What
  was typed stays.
- A screen's help is one line. The rest goes in a disclosure, closed by default, titled for
  what it explains ("How the Inbox works"), never a paragraph above the content that
  the screen is for.
- A control that fails says so next to itself and offers **Retry** beside the error, which
  tries the same thing again with what it had (a sign-off that failed keeps its change as it
  was).
- Use the right control: `type="time"` for times, toggles for days, `select` for
  closed sets, `type="password"` with `autocomplete="off"` for secrets,
  `spellcheck="false"` for identifiers and commands.
- A `select` holds short labels only: its open list is as wide as its longest option,
  can't be styled, and spills over the page. When each choice needs explaining (e.g.
  playbooks), use a picker: radio cards with a one-line description, and the details of
  the picked one beside them.
- Structured input first, free text as the advanced option (the schedule picker
  offers Repeat, time and days; "Custom" accepts the text form; the plan editor's
  Builder offers forms, its Text view the plan syntax, editing the same plan).
- A builder can't express what would be refused: choices come from what exists (peers,
  folders, checks, skills), options that don't apply yet are disabled with the reason,
  and renames and removals carry through. What a field still needs shows once you've
  been there, or on Run, which goes to the first.
- Insert buttons for a text syntax (the plan editor's palette) never paste raw text at
  the cursor: each part goes where the syntax expects it, into the line the cursor is on
  (or a new line), and a placeholder to type over is selected. Errors about that syntax
  show what a correct line looks like.
- A warning says what will happen and what to do, in plain words, on the thing it is
  about (a step, not just a claim id); when the fix is clear, a button makes it.
- Live previews for anything with consequences in time or scope (next runs, what a
  plugin contains, the plan check).
- A text box whose text is shown as Markdown gets an Edit / Preview switch
  (`mdPreview.attach` in `ui/md-preview.js`) whose preview renders through the same
  `markdownShown` function as the place that shows the text later, so the two never
  differ. The switch is **Edit | Preview** at the box's top left (in the footer for
  Chat and Lead), one radio group with
  the current option checked (`aria-checked`), never a lone button. Put it inside the
  field after its `<label for>`, never inside a wrapping
  `<label>` (the switch would take the label). Its Markdown shortcuts (Ctrl+B, Ctrl+I,
  Ctrl+K, a pasted address over a selection) come with it: edit through
  `document.execCommand` so the browser's undo takes them back, and list them in
  `aria-keyshortcuts`.
- A text box that does something as you type says so in a short `.muted.small` hint
  right under it (in **?** in the composer), tied to the box with `aria-describedby` next to its other
  descriptions: a Markdown box names the marks with an example of each, `@` and `#` only
  where they suggest (the chat composer, `mentions: true`), and Ctrl+Shift+P; a plan's
  box (Plan mode, the plan editor's Text view) says it is colored as you type, that
  Ctrl+Space suggests at the caret, and that `@`, `#` and `key=` suggest (`showPlanHint`
  in `ui/app.js`). The hint is shown only
  while it is true (not under a task prompt), in `--muted`, AA in both themes.
- Suggestions while typing (@ and #, a plan's option keys, header lines and step kinds)
  use `planSuggest.on` in `ui/plan-suggest.js`, one
  ARIA combobox for the plan editor and the chat (`{ prose: true }` reads what is typed
  with `planText.mentionAt`); don't build a second list. While it is open, its Enter,
  Tab and Esc are its own (a chat's Enter doesn't send). In a plan, Ctrl+Space opens it
  at the caret (named in `aria-keyshortcuts`), and each choice says what it means.
- What a plan's words mean is said once, in `planText.GRAMMAR.meanings` next to the
  parser's word lists (a test in `src/plan/parsing.rs` keeps them equal): the suggestions show it
  beside each choice and the plan's colors show it on hover and, in `.pc-meaning` under
  the box (named in its `aria-describedby`, not a live region), for the part at the caret.
  Don't write a meaning anywhere else.
- Chat messages link through `renderMarkdown`'s `refs` only (`chatRefs` in `ui/app.js`):
  a mention chip keeps the `@name` as text and is tinted in the peer's avatar color (a
  `.mention[data-hue]` rule in `ui/app.css` for each avatar hue, AA in both themes), so
  color never carries the meaning alone; `#N` links only to the linked tracker's issues.
  What a message links never changes who gets it.

### Forms: more rules

- **Validate on submit first.** After a failed submit, check again as the owner types and
  clear each error the moment its field passes. Check on blur only what is cheap and certain
  (a missing `@`, a malformed id). Why: an error shown while someone is still typing the
  answer is wrong at that moment.
- **On a failed submit, say what is wrong in two places.** For a form of several fields, a
  summary at the top ("There is a problem") whose links each focus their field and open the
  section that holds it, and an inline message under each field that repeats the field's
  label ("Repository: choose where this runs"). The sticky footer's note says how many. A
  server error lands on the field it names, not on the first one (#2564). The existing
  inline `.form-error` with `role="alert"` stays the home of a failed request's own message;
  field messages tie to their field with `aria-describedby` and aren't live regions, so
  several at once don't talk over each other. Why: on a long form the owner can't see which
  field failed. New topic (#4594), a short form that must fit its window, has no summary at the
  top: a problem takes its hint's place, under the label and so without repeating it, and with
  more than one the sticky footer says how many, in a polite status, and links each
  ("2 problems: Name, Who gets it").
- **Don't disable the primary action to say a form is incomplete.** It stays enabled, and
  pressing it lands on the error summary, or on the first field in error
  (`formReady()` in `ui/app/10-core.js`): each problem shows under its field and clears as
  soon as the field passes. Options that don't apply are `aria-disabled`, with their reason
  visible under them (`notApplicable()`), so they stay focusable and a click on one does
  nothing. This covers the forms that were disabled until complete (New from an idea's Start,
  the handler dialog, the plan editor's Run…). Why: a disabled button gives no hint what's
  missing, and can't be focused to read.
- **A preview step is "check your answers".** It lists the answers with a **Change *field***
  link each, and its one primary button names the action ("Start plan", "Save topics"), not
  "Next" or "Submit" (WCAG 3.3.4 for what has consequences). Why: the owner confirms what
  they read, so let them read it all in one place.
- **Pick the container by the work.** Sections are the default; steps only when later
  questions depend on earlier answers; a page of its own, with its own address and way back,
  when the work needs its own navigation. Why: steps hide what comes next, and a dialog with
  navigation of its own breaks the browser's Back. The full-size plan editor (Builder, Text,
  Describe and Graph) is such work: it is a routed page, `#plan/edit`, not a dialog (see
  [Layout](#layout)). Its address names the editor and its view, never the plan's text, and
  the text, the view and Describe's fields survive a reload, Back and Forward and a second
  tab. Leaving with unsaved changes asks first.
- **Pre-fill from context and never ask twice** (WCAG 3.3.7): the repository of the plan
  you are in, "Same as your last plan". A reference to something deleted (a squad) shows as
  "unavailable", never silently replaced by another. Why: typing it again is where mistakes
  come in.
- **On a phone** an input dialog is full-screen, in one column, with its footer pinned.
  Identifiers (names, repositories, branches) get `autocapitalize="off"` and
  `spellcheck="false"`; numbers get `inputmode="numeric"`. Why: a phone's keyboard
  capitalizes and corrects a repository's name into another one.
- **Mark the minority.** Mark the fields that are optional where most are required, and the
  other way round. Keep help visible under the field, not behind a tooltip. A placeholder is
  an example only, never the label or the only place a format rule is written: the rule
  goes in the hint, because a placeholder disappears when typing starts.

## Dialogs

- **Every dialog is guarded** (`guardDialog()` in `app.js`) and closes with Escape and with
  Cancel; its first focus is inside it and returns to its opener when it closes. At most
  `100vw - 32px` wide and `100vh - 64px` tall, with the body scrolling and the actions in
  view (see [Layout](#layout)).
- **The page behind a modal dialog stays where it is.** While a dialog opened with
  `showModal()` is open, neither the wheel, a finger nor a key scrolls the page, until the last
  one closes; then it is where it was. One rule in `ui/app.css`, `html:has(dialog:modal)`, does
  it for every dialog, so no dialog's script locks the page itself. The Documents reader is a
  page of its own, with the same rule in `ui/docs-reader.css`. Nothing moves sideways: where the
  page scrolls (1180 px wide or less, 640 px in the reader), its scrollbar's space is always
  kept (`scrollbar-gutter: stable`), even on a short page. Menus, popovers and dialogs that
  aren't modal leave the page free to scroll. A script that gives the focus back to a dialog's
  opener, or to the same button drawn again, does it with `focus({ preventScroll: true })`: a
  plain `focus()` scrolls the page to an opener partly out of view. Where the opener is gone and
  the focus goes elsewhere, such as to a heading, a plain `focus()` brings that into view.
- **A form dialog never discards edits silently.** Escape, Close or Cancel on a dialog whose form
  has **changed** asks "Discard …?" ("Discard this schedule?") with **Keep editing**
  focused, and **Discard** beside it. A dialog with **no changes** closes at once, with no
  question. `guardDialog()` does this for every dialog, so no dialog writes its own, except a
  long form that keeps what was typed when it closes (New from an idea's `askToClose`, see
  principle 4), which loses nothing. An action's picker (`data-no-discard-guard`) has no
  edits to lose, so it never asks. A
  backdrop click closes a dialog with no changes only, and never throws away typing. What
  counts as a change is what the owner typed or chose, not what the page filled in. Why: an
  Escape meant for a menu must not throw away a paragraph. The browser's `beforeunload`
  question is armed only while a form is changed, so a reload or a closed tab doesn't lose
  it either: the plan editor does so (`ui/app/47-plan-keep.js`), and keeps what it holds in
  the browser besides. *To follow:* the other forms.
- **The confirm dialog is an alert dialog, with a contract.** It is for the unrecoverable and
  for what leads to a merge; a recoverable action never opens it (see
  [Security-sensitive UX](#security-sensitive-ux)). `#confirm-dialog` has
  `role="alertdialog"`, named by its title and described by its body. Where focus starts
  depends on what the action does, not how it looks: on **Cancel** when the action is
  irreversible or leads to a merge (**Release hold…** is not red, and still lands on
  Cancel); on the confirm button otherwise. The caller says so with a flag; red styling
  (`danger`) decides only the color. Escape cancels. Why: a held Enter must not merge a pull
  request.
- **A typed name is for the rare irreversible action with a wide reach.** The dialog
  (`typed: "name"`) starts focus in the field, refuses a wrong name under it and cancels on
  Escape. Everything else confirms with a button. Why: typing a name every time is a ritual
  that gets typed without reading.
- **Every confirm names its verb and object.** The title names the object ("Release the hold
  on #1190?"), the confirm button repeats the verb and the object ("Release hold on #1190",
  "Delete schedule"), and the body says what is lost and what stays. Never "Are you sure?",
  "OK" or "Confirm": `confirmDialog()` has no such fallbacks, and each caller passes its
  own words. Why: "Are you sure?" says nothing about what happens, so it is answered without
  being read.
- **Escape closes what is on top**, one layer at a time: an open menu or suggestion list
  first, then the dialog.

## Settings

Settings (`#settings`, see [Layout](#layout)) are the place where one change can alter what
acts in the owner's name, so each says what it changes and how to take it back.

- **One save model per card:** controls that apply at once, or one explicit **Save**, never
  both on one card. A radio group or a select never writes on an arrow key or on focus: it
  writes when the owner chooses. Why: a card with both leaves the owner unsure what is saved.
- **Raising power isn't lowering it, and loss that can't be undone gets its own tier.**
  Raising (`ask` to `auto`, a wider allowlist, remote access on) confirms by naming the
  effect ("Reviews will approve pull requests in contoso-labs/widgets without asking you")
  and offers **Undo**; making things safer applies at once. Shortening a retention period
  says what it deletes ("Deletes 214 entries on Save") and offers **Export** first. Why: more
  power is where a slip costs most, and less costs nothing to apply.
- **Show where a value comes from.** Wherever a value can be overridden, say where it comes
  from: its default ("Default: ask"), **Set for this repository** (or peer, folder, handler,
  agent) with what Reset gives it and a **Modified** badge when it differs, or **Inherited
  from** the setting named. Each set value has its own **Reset**, and Settings search has a
  **Modified only** filter. They show on Where CI's checks run and each folder's (with a menu
  that sets that folder's own), on each allowlist entry's grants, and under each Inbox
  handler's facts, from the origins the API serves (#2622, `src/overrides.rs`): an Inbox
  handler's `policy_origins`, an allowlist entry's `origins` and each folder's in
  `GET /api/plans/checks`, each with its `source` (`default`, `set` or `inherited`),
  `fallback`, `modified` and `shown` words; and their Reset endpoints
  (`POST /api/inbox/actions/{kind}/reset`, `/api/trust/{id}/reset`,
  `/api/plans/checks/reset`). A Reset that lowers what is allowed applies at once; one that
  raises it (its default gives more than the value set) asks first, naming the effect. The
  filter applies when it is ticked or the search changes, not after a Reset, so the setting
  just reset keeps its place and the focus. Why: a value the owner didn't set and can't trace
  is one they can't trust. *Followed* (5.3, [#2622](https://github.com/mcbelton/proofkin/issues/2622)):
  each override says "Default: ask", "Set for this repository" or "Inherited from Merging",
  has its own **Reset**, and the Settings search has a **Modified** filter
  ([Settings](settings.md#inherited-modified-and-reset)).
- **State the precedence.** For a preference the most specific scope wins (a repository's
  over the handler's); for a safety limit the most restrictive wins (a forbidden approval
  beats a repository's `auto`: [docs/inbox.md](inbox.md#approvals)). Say what limits a
  value: "Limited by: the away rule". Why: when two rules disagree, the owner must not have to
  guess which one acts.
- **Search covers every section.** The Settings find (`ui/settings.js`) labels each hit with
  its section, opens a collapsed group to show one, finds synonyms ("delete old data" finds
  retention) and, with no hit, says so and offers **Clear**. Why: the settings people look
  for are the ones whose names they don't know.
- **Each description says its consequence and reach.** Verb first, what changes, whether it
  touches new items or existing ones too, and whether it can be undone: "Approves pull
  requests in contoso-labs/widgets while you are away. Applies to new requests only." Why: a
  name alone doesn't say what turning it on will do.
- **A readable history of changes.** Each change with who and where ("Changed by
  you yesterday, 09:00 · web UI") and **Restore previous value**, refused with why once the
  setting changed again since: Settings shows the last change on each Inbox handler, the
  stand-in, each repository's messages to code owners and each allowlisted peer, with
  **History…** to list and restore
  ([Settings history](web-ui.md#settings-history)).
  Why: "who turned this on?" is the first question after a surprise. *Followed* (5.7,
  #2622): the last 20 changes per setting are kept ([The change history](settings.md#the-change-history)).
- **Remote access is visible and revocable.** Settings › Remote access › **Signed-in
  devices** lists each device signed in, with how it signed in, when it was first and last
  seen, and **This device** marked; **Revoke** on a row and **Revoke all others** sign out at
  once on the agent, ask first as neither can be undone, and the list then shows what the
  agent says is left (#2622). *Followed in part* (5.8): the device list is described in
  [Remote access devices](settings.md#remote-access-devices); *to follow:* a step-up
  re-authentication to turn remote access on, and a banner that stays while it is exposed.
  Why: a forgotten device is an open door to everything that acts as the owner.

## Sections

One pattern, in `ui/app.css`, for long dialogs, a dialog's tabs and long help (#1849): a column
of section cards, each its heading, a line saying what it holds, then its fields. Every dialog
uses the same classes.

Its parts, and when to use each:

- **Section card** (`.form-section`, a `<section>` named by its heading with
  `aria-labelledby`): `.form-section-head` holds its heading and a one-line description
  (`.form-section-about`, muted, small); its fields come after them. Use one for each group of
  settings in a dialog or a tab, once there is more than one group. The heading is an `h3` on a
  dialog's tab, and an `h4` under a heading of the tab (a form with a heading of its own). A
  section that is one group or one field has its heading in that group's `<legend>` or that
  field's `<label>`, so its name shows once and stays the control's name. A section that
  people open only when they need it (the Stand-in dialog's Add a chat, team or channel) is a
  `<details class="form-section">` whose `<summary>` holds its heading.
- **Field grid** (`.form-grid`): a section's fields, in two columns where the section is about
  500 px wide or more, and one where it is narrower (a phone). Use it for short fields: a
  text field, a select, a number. A field that needs the row (radios, checkboxes, a long hint,
  a list, a text area) is `.form-grid-full`. Fields side by side have labels of one line, so
  their controls share a top (the UX check measures it).
- **Chips** (`.form-chips`, each a `.form-chip` with its value in `.form-chip-text`): for a
  list of short values that people add and remove one at a time (mention names, subjects the
  stand-in never answers). An item with settings of its own is a row or a card instead (a
  stand-in's places and topics). Each chip has a remove button (`.btn.form-chip-remove`, the
  `trash` icon, named "Remove *value*"). The field that adds one comes after the chips, with
  its button beside it (`.form-chip-add`). Removing a chip moves focus to the next chip's
  button, or to the field once none is left; a removal that asks first (a subject the
  stand-in never answers) gives focus to the field, as the list's Remove did before chips.
- **Footer** (`.form-footer`): ends a form in a dialog whose fields save together. It holds
  the form's error, Cancel and its primary button (**Save changes**), and stays in view at the
  bottom of what scrolls (`position: sticky`; in a tab's panel it covers the panel's bottom
  padding). Its `.form-footer-note`, a `role="status"` line, says in words when the form has
  unsaved changes ("Unsaved changes on this tab"), and is empty otherwise. A form that acts at
  once, such as a search or adding a chip, keeps its own button instead.
- **Help in sections**: help longer than a paragraph or two, such as the Lead pane's
  **About**, is a short summary, then a section card for each topic: its heading, then short
  bullets (`<ul>`) where a form has fields, with no description line. Its cards sit in a
  `.form-grid`, two side by side where there is room. A part of a section that shows on its
  own (a project's help, once the profile has a project) has an `h4`. Where a control's
  `aria-describedby` names the help, its id moves to the list, or the part, that holds it.

The care it asks, when a screen moves onto it:

- Every control keeps its id, its label and its `aria-describedby`. The keyboard order stays
  the reading order, section by section. The only new tab stops are the pattern's own
  controls: a chip's remove button, the button that adds one, and the summary of a section
  that folds, whose fields can't be reached until it is opened. Help in sections adds none.
- Headings go in order and never skip a level: the dialog's or pane's `h2`, then each
  section's `h3`, then each part's `h4`.
- A group of radios or checkboxes is a `<fieldset>` with a `<legend>`.
- Check it in the light and dark themes and in forced colors, where cards keep their borders
  and color says nothing on its own. Check it on a phone (390 px wide) and at 1024, 1440 and
  1920 px wide (the UX check's widths, with its axe pass): two columns where there is room,
  one on a phone, nothing cut off or overlapping, and no word broken across lines.

The Stand-in dialog is on it, every tab ([docs/stand-in.md](stand-in.md#the-stand-in-dialog)),
and so is the Lead pane's **About**. So is **New from an idea**
([docs/from-an-idea.md](from-an-idea.md)), whose title, intro and step stay at the top and whose
buttons stay at the bottom while only its section cards scroll. A repository's **Inbox
settings** ([docs/inbox.md](inbox.md#a-repositorys-inbox-settings)) pins its title and its
footer the same way, so **Save changes** stays in view at 1366 × 768 and on a phone while only
its fields scroll. **Ask code owners for approval**'s dialog, its **Confirm people…** and its
**Ask for approval…**
([docs/work-iq.md](work-iq.md#messages-to-code-owners)) do the same. The Inbox's handler
dialog ([docs/inbox.md](inbox.md#handlers)) keeps its
title, one-line intro and buttons in view the same way, and says what is wrong under each field.
So does the digital worker dialog, **New worker** and **Edit…**
([docs/accounts-and-profiles.md](accounts-and-profiles.md#digital-workers)), with its title and
its buttons.
Not yet on it: Settings'
sections, Plugins & tools, the Digital workers list and the peers' Machine limits dialog. A follow-up
moves them onto it.

## Microcopy

- Second person, active voice, sentence case. No jargon the owner didn't
  introduce; when a term is needed (MCP, claim, TSG), explain it once nearby.
- Say what will happen and what will not: "Importing runs nothing", "Values stay
  on this machine", "Its past runs stay under Evidence runs".
- Numbers with units; counts that agree ("1 step", "2 steps").

## Time and dates

- Format with `Intl` in the browser's locale: `toLocaleTimeString`,
  `toLocaleDateString`, and `Intl.RelativeTimeFormat` for "in 3 hours" or
  "5 minutes ago". Show the absolute time next to (or as the title of) a relative one.
- A time alone means today; anything older shows its day too ("Yesterday, 9:25 PM",
  "Nov 18, 9:25 PM"), so lists that span days read in order (`stamp()` in `app.js`).
- Schedules are in the agent's local time; say so once in the dialog.

## Accessibility (WCAG 2.2 AA)

- Every control is reachable and usable by keyboard, in a logical order; focus is
  visible (`:focus-visible` outline) and moves into a dialog when it opens and
  back to its opener when it closes. When the opener is gone (it removed its own
  row, or cleared the last item), focus goes to the next item of its list (the Inbox's
  next request after **Ignore**), else to the list's fold or its panel's main action or
  heading, never back to the page (WCAG 2.4.3). A field's error is cleared once the field
  is answered.
- Targets are at least 24 × 24 px (WCAG 2.5.8), including checkbox chips. On a phone, aim for
  44 px (our judgement, from Apple's guidance, not WCAG's number) for what is pressed often.
- A sticky head or footer never hides a control Tab moves to (WCAG 2.4.11): the box that
  scrolls under it sets `scroll-padding` at least as tall as it, as dialogs with a
  `.dialog-footer` and tab panels with a `.form-footer` do.
- Text and icons meet contrast (4.5:1 for text, 3:1 for large text and UI parts) in
  both themes.
- Errors and warnings say what they are in words ("Error: ", "Warning: " in a `strong`),
  never by their color alone. A submit that stops on a problem moves focus to the first
  field that has one, marked `aria-invalid`, its `aria-describedby` naming the error; a body
  that scrolls under a footer has a `scroll-padding-bottom` so the focused field stays clear
  of it.
- Live regions: the activity feed is `aria-live="polite"`; form errors use
  `role="alert"`; check results use `role="status"`.
- Icons are `aria-hidden`, with visible text or an `aria-label` on their button.
- A control's accessible name has its visible text in it, as shown, at its start with any
  detail after it (WCAG 2.5.3, axe's `label-content-name-mismatch`): **Move to…** is
  *Move to another peer or squad: step build*, not *Move step build to another peer or
  squad*. A name changes with its button's words (*Saving…*, *Stopping…*); else the button
  has no `aria-label`, and its detail goes in its `title`. Words of a control drawn apart (a
  chip's spans, a plan graph card's SVG lines) have a space between them in the page, so its
  name can say them as shown.
- Text in an inline SVG never inherits the icons' outline: the bare `svg` rule's stroke is
  for icon lines only, and `svg text` (and the plan graph's `.pg-svg text`) has
  `stroke: none`. An SVG that isn't an icon sets the strokes it wants on its own shapes.
- Respect `prefers-reduced-motion`; no information is conveyed by motion alone. A running part
  keeps a still "alive" signal (see [Live data](#live-data)).
- A change the agent makes for a button that can take long (a lead's approval, which closes an
  issue, say) isn't made in the button's request: the agent answers at once and makes it in a
  task of its own, so the page's wait never cuts it short and closing the tab doesn't stop it.
  Until it is made, its card says what is going on (*Approving…*) with its buttons
  `aria-disabled`;
  the page reads the result as the event stream says it changed, and a failure shows on the card
  as an alert with a button that tries it again (#2349).

WCAG 2.2 AA criteria this guide must name, and what each asks of Proofkin:

- **1.4.10 Reflow:** at 320 CSS px wide (400% zoom on a 1280 px window) the page needs no
  sideways scrolling, except where two dimensions are the point: the plan graph, a table, a
  log. Those scroll in their own named region (`role="region"`, `tabindex="0"`), never the
  page. Check at 320 px as well as 390.
- **2.1.4 Character key shortcuts (A):** a shortcut of one printable key (**/** for find,
  **+**, **−** and **0** on the plan graph, **Delete** on a designer step) only works while
  focus is on the control it belongs to, or can be turned off or remapped. Keep the graph's
  and the designer's on the focused graph or node. A shortcut that works
  anywhere on the page needs a switch (see [Inbox and triage](#inbox-and-triage)).
- **2.2.2 Pause, stop, hide (A):** what moves or updates by itself for more than 5 seconds
  (the feed, a running part's animation, live stats) can be paused, stopped or hidden: the
  top bar's **Pause live updates** (see [Live data](#live-data)); reduced motion is the floor,
  not the answer.
- **2.4.11 Focus not obscured (minimum):** a focused control is never entirely hidden by
  something sticky or floating: the form footer, a toast, the sticky header of the table, an
  open dialog. Give scrolling areas `scroll-padding` for what sticks over them, and test
  with the keyboard on a short window.
- **2.5.7 Dragging movements:** everything dragging does has a way without it: the resizing
  borders are focusable separators that the arrow keys move, and dragging a plan node's
  handle is only a shortcut for the **Runs after** boxes. A new drag brings its keyboard or
  click path with it.
- **3.2.6 Consistent help:** where help appears (**Documents**, the link to a setting's
  section, a contact), it is in the same place and order on every screen.
- **3.3.7 Redundant entry:** don't ask for what the owner already gave in the same flow:
  pre-fill or offer it ("Same as your last plan"), unless re-entry is the point (a
  confirmation of a secret).
- **3.3.8 Accessible authentication (minimum):** a step that proves who the owner is
  (signing in to the web UI, step-up before turning remote access on) never relies on
  remembering, transcribing or solving something. Allow paste and a password manager in
  those fields. The keys and tokens typed into Settings for other services stay
  `autocomplete="off"` (see [Forms](#forms)): they aren't the owner's own sign-in.
- The e2e UX check (`e2e/ux/`) checks what it can by machine. These rules gate: rule 5 (the
  pause for live updates) and rule 11 (stale and disconnected states, see
  [Live data](#live-data); `e2e/ux/live-data.mjs`), rule 7 (status vocabulary, see [Components](#components)),
  rule 12 (untrusted rendering, see [Security-sensitive UX](#security-sensitive-ux)), rule 13
  (AI, draft, practice and live labels; `e2e/ux/trust-labels.mjs`) and rule 14 (a stale
  approval refused; `e2e/ux/stale-approvals.mjs`), both under
  [Security-sensitive UX](#security-sensitive-ux). The rest
  is checked by hand against the definition of done below.

## Security and trust in the UI

- All peer-provided text is rendered with `textContent` (never `innerHTML`);
  Markdown goes through the escaping renderer.
- Prototypes and review packs open sandboxed in a new tab, detached from this page.
- Links that leave Proofkin (issues, boards and pull requests on GitHub) open in a new
  tab with `rel="noopener"`, and their accessible name says where they go and that a
  new tab opens.
- Show provenance next to anything a peer or a plugin provides (source, commit,
  "from plugin x"), and the access a peer's task needs.

## Security-sensitive UX

Proofkin's inputs are text from other people (a Teams message, an issue, a pull request) that
a model reads and that can steer what it proposes; its outputs can merge, approve and post as
the owner. These rules assume the text is hostile and the owner is hurried.

- **Friction follows recoverability.** Three tiers, by what the owner can still do after:
  - **A recoverable action** (ignore, snooze, hold, turn off, pause, clear…) skips the
    confirm and runs at once. It offers a timed, inline **Undo** for as long as undoing is
    still possible: on the row or card the action changed, never in a toast alone, and
    announced politely (`offerUndo()` in `ui/app/10-core.js`, `#undo-status`). Undo calls the
    server's restore path, shows the server's words next to it if it refuses, and goes away
    when the window ends, after which the action is final. An action is recoverable when the
    agent can restore it now, or with a short restore window that is simple to add (10
    minutes, like a deleted conversation). Where it lacks a restore path, add the window on the
    server, not a confirm. One exception: **Ignore all** on a group, and a bulk **Ignore** of
    more than one selected request, ask first, naming the count and opening on **Cancel**,
    because they settle requests the owner hasn't opened; their **Undo** still shows inline.
  - **An unrecoverable action, or one that leads to a merge,** keeps one in-page confirm
    that names the object and says what is lost and what stays, with the contract under
    [Dialogs](#dialogs). Releasing a hold is one.
  - **A typed name** is only for the rare irreversible action with a wide reach.

  Why: a confirm that appears for everything is clicked through for everything. The tier of
  every `confirmDialog()` caller is in the [audit](#audit-of-confirmdialog-callers) below.
- **The Rule of Two for `auto`.** An action may run alone (`auto`) only if its handler has at
  most two of these three: it reads input someone untrusted wrote, it reaches private data or
  systems, it changes state or speaks outside Proofkin. A handler that reads a Teams message,
  with Work IQ access, and posts in the owner's name has all three, so its `auto` asks
  instead, saying which leg to remove (see [docs/inbox.md](inbox.md#the-rule-of-two)). It
  covers the stand-in's live replies too: in a live place, an answer from a topic that offers
  MCP tools waits for the owner as a draft (see [docs/stand-in.md](stand-in.md#rule-of-two)).
  Settings › Stand-in shows the legs with the same chips and says how to drop one (see
  [docs/stand-in.md](stand-in.md#the-where-it-listens-tab)). Why: with all three, one message
  from a stranger can make Proofkin leak data or act in the owner's name.
- **8.5 An approval is bound to what the owner saw.** The sign-off, merge and send cards show
  what the approval is bound to: the head SHA, or the exact text, its destination and its
  audience. The card's data says so (`bound`), the page sends back the digest it showed, and
  the server refuses one that is missing or changed with `"reason": "changed"`. The page then
  says "Changed since you looked — review again", shows the card as changed, and offers no
  **Retry**: nothing is approved until the owner has looked again (see
  [docs/inbox.md](inbox.md#policies), [docs/trust.md](trust.md#showing-and-posting),
  [docs/work-iq.md](work-iq.md) and [docs/plans.md](plans.md)). The card says what its
  approval is bound to, in a label of its own next to the button, which the button's
  description names: "Approves exactly head `1a2b3c4`: a newer push needs a new look" on a
  sign-off or **Try the merge again**, "Approves exactly this text, to *where*, for *who*: any
  change needs a new look" on a send. The e2e UX check's rule 14 gates the refusal: on any
  screen where the agent refuses an approval as changed, an alert must say so, and the card
  must not offer to **Retry** it. Why: what is approved can change between reading it
  and clicking.
- **8.4 Standing approvals are narrow, shown and revocable.** A sign-off card may offer
  "Approve and always allow *action* in *repo* for 30 days". It is shown only where the server
  offers it, never pre-ticked, and it names its action, its repository and its end. Each time
  a standing approval is used, the server checks its action, its repository and its expiry;
  one that has expired, or that names another action or repository, is not used. None is ever
  offered, or accepted by the server, for merging to the default branch, for a new audience or
  for wider access. Settings › Inbox › Standing approvals lists each with its action,
  repository and end, and **Revoke**, which takes effect at once: its next use is refused
  (see [docs/inbox.md](inbox.md#standing-approvals)). Why: an approval nobody remembers giving
  can't be taken back.
- **8.7 Render untrusted request and peer text as inert.** Text from a request or a peer is
  third-party text that can carry prompt injection or exfiltration markup, such as a
  Markdown image that points at an attacker's server. It renders inert:
  - Remote images are blocked, and show as "image blocked: *host*", so a tracking pixel
    can't leak that the owner read it.
  - Every link shows its destination host next to its text, so link text can't hide where
    it goes.
  - Hidden and bidi characters (zero-width, direction-changing and variation selectors) are
    revealed with a marker and a count, not left invisible. Where the text is folded, the
    count shows on the fold, before it is opened.
  - The origin label ("from an outside sender") is its own element, never part of the body
    text, so the body can't imitate or hide it. It shows what Proofkin checked of the
    requester's standing: the same tenant (or the organization's mail domain), write access
    to the repository where a source reports it, or that nothing was checked. The name the
    sender gives shows as code, so a name that reads like a standing can't pass for one.
  - No approve, merge or sign-off control is ever built from request content: such
    controls come only from Proofkin's own code.
  - The server sends a Content-Security-Policy with `img-src 'self' data:`, so Markdown
    can't make the page fetch remote content even if the renderer fails.

  A name a peer reports about itself is untrusted too: show it as code, never as a link or
  a mention. The e2e UX check's rule 12 (untrusted rendering) gates this. It opens a seeded
  request that holds an `<img onerror>`, a remote Markdown image, zero-width and bidi
  characters, an HTML comment and a link whose text
  hides its host, and fails unless no request goes out, the marker for hidden characters
  shows, and the CSP header is present. Follow-up of
  [#2565](https://github.com/mcbelton/proofkin/issues/2565), tracked in
  [#2624](https://github.com/mcbelton/proofkin/issues/2624).
- **8.9 Practice and live look different.** A ribbon of words and an icon says which a card or
  handler is: "PRACTICE – nothing is sent" on a practice draft and a practice handler, "LIVE –
  posts as *account*" on a draft that posts once signed off, and "LIVE – posts to *where*" on a
  live handler. A practice draft has no sign-off, and the server never sends a practice draft,
  whatever the page shows. Taking a handler live asks first, naming where its real posts go and
  opening on **Cancel**; the page sends that destination back, and if the agent's has changed
  since, asks again with the new one. The e2e UX check's rule 13 gates the labels: words and an
  icon, outside the drafted text, on every card that waits on the owner, and no practice card's
  sign-off that can be pressed. Why: the same screen can do either, and the owner must know
  which before they press.
- **Raising a level is deliberate** (see [Settings](#settings)): no default, nested toggle
  or "apply to all" raises autonomy, and `approve=auto` for every repository stays refused.
  Why: autonomy raised by accident acts before anyone notices.

### Audit of `confirmDialog()` callers

Every caller of `confirmDialog()` in `ui/`, by what can be done after it (#2672). Recoverable
rows run at once with an inline **Undo**; the others keep their confirm. A new caller joins a
row here. "None" means no restore path exists, and a window wasn't judged simple to add.

**Tasks pane, plan cards and Merging**

| Action | Tier | Why |
| --- | --- | --- |
| Clear finished tasks; clear the tasks shown; clear selected | Recoverable | New 10-minute window: `POST /api/tasks/restore` puts them back (the window lives in memory, so a restart ends it early) |
| Stop step; pause step and stop its round | Unrecoverable | The step's work so far, or its uncommitted changes, is dropped |
| Restart attempt | Unrecoverable | What the attempt hasn't committed is dropped |
| Stop and open Resume | Unrecoverable | Stops the current run |
| Stop step (refuse to share a topic) | Unrecoverable | The step fails |
| Delete branch | Unrecoverable | The branch is gone |
| Start plan now (drops its waits) | Merge-leading | Steps can merge ahead of what they waited for |
| Resume a run another plan builds on | Merge-leading | The same work is redone and merged twice |
| Release all merges; release the hold on a pull request | Merge-leading | Merges as soon as it's ready |
| Approve or release a lessons pull request | Merge-leading | It merges |
| Merge anyway | Merge-leading | Merges while main is failing |
| Not this one (send no message for a pull request) | Unrecoverable | Opens on **Cancel**; no later message asks for its approval, and nothing takes that back |
| Don't remind (send no reminder for a pull request) | Unrecoverable | Opens on **Cancel**; no reminder follows in the channel or by mail, and nothing takes that back |
| Resume a release without its fix | Merge-leading | Opens on **Cancel**; the release goes on to its merge and tag once the failed check passes again |

**Settings**

| Action | Tier | Why |
| --- | --- | --- |
| Remove team plan, squad or project | Unrecoverable | The config is gone; a window would be simple to add |
| Delete schedule | Unrecoverable | A window would be simple to add |
| Remove playbook | Unrecoverable | A window would be simple to add |
| Let the boss release a protected repository | Unrecoverable | Opens on **Cancel**; it tags, publishes and deploys by itself, and a published release can't be taken back |
| Stop reviewing a repository | Unrecoverable | The offer's settings are lost |
| Stop approving | Unrecoverable | Waiting approval requests are declined |
| Approve automatically for other people's agents | Merge-leading | Approvals can meet a two-person review rule |
| Turn on messages to a repository's code owners; change their channel while they are on | Unrecoverable | Opens on **Cancel** and names the channel and who sees it, also people outside the organization; a posted message can't be taken back |
| Mention the whole channel in them | Unrecoverable | Opens on **Cancel**; Teams can notify everyone in the channel, which can't be taken back |
| Send them by mail too | Unrecoverable | Opens on **Cancel** and says who gets a mail; a mail can't be taken back |
| Save who a code owner is | Unrecoverable | Opens on **Cancel** and says whom the directory found; messages then mention them and mail can reach them, which can't be taken back |
| Remove who a code owner is | Unrecoverable | Opens on **Cancel**; their address is deleted, also from the change history |
| Discard what is typed about a code owner, for another one | Unrecoverable | What was typed is lost |
| Restore a change with which they reach more | Unrecoverable | As the change itself |
| Remove monitor | Unrecoverable | Its open incidents are closed |
| Delete lesson, decision or topic | Unrecoverable | Deleted |
| Replace topics with shared ones | Unrecoverable | The old text is lost |
| Replace a topic from New topic | Unrecoverable | The old text is lost |
| Reload a topic being edited | Unrecoverable | What was typed is lost |
| Add CI (opens a pull request) | Merge-leading | The pull request can merge |
| Stop sharing a repository | Unrecoverable | No restore path |
| Create repository | Unrecoverable | It is published |
| Sign out of Work IQ; put issues on the board; unlink the tracker | Unrecoverable | The token is removed, GitHub is written to, or the config is lost |
| Remove host | Unrecoverable | Tabs at that host stop working |
| Make a new token; stop connections | Unrecoverable | The old token is dead |
| Replace or remove the Dev Tunnel | Unrecoverable | The tunnel is deleted |
| Revoke a signed-in device; revoke all others | Unrecoverable | The device's session ends on the agent; it must sign in again |
| Remove plugin; stop offering a server; remove skill; remove agent | Unrecoverable | Files or config are deleted |
| Draft again; discard a draft; stop using; learn (a repository's skill) | Unrecoverable | Edits are lost, or the repository is read by the model |
| Remove peer from the allowlist | Unrecoverable | It disconnects, and needs a new ticket to come back |
| Revoke an invite | Unrecoverable | The join command stops working |
| Let another person's peer act as you | Unrecoverable | Its tasks act with your sign-ins, and what they do can't be taken back |
| Delete digital worker | Unrecoverable | Its profile goes: key, allowlist, shares and audit log |
| Retire an agent; cancel an evaluation | Unrecoverable | It can't be made active again; the runs still out stop |
| Delete a retired agent's releases, reports and builds 90 days from now | Unrecoverable | Opens on **Cancel**; nothing goes now, but the date can't be taken back |
| Roll an agent forward or back | Unrecoverable | Its deployments restart and plans use the new release; going back is another roll, not a restore |
| Accept a published report for an agent | Unrecoverable | It becomes active without an evaluation on your accounts |
| Upgrade a peer now; take a peer offline now | Unrecoverable | The tasks it runs for peers stop |

**The Inbox and the stand-in**

| Action | Tier | Why |
| --- | --- | --- |
| Remove handler | Recoverable | New 10-minute window: `POST /api/inbox/actions/{kind}/restore` puts it back where it was, after the same checks as adding one (a follow that stopped meanwhile stays stopped) |
| Ignore all N (a group's, or the selected requests) | Recoverable | Asks first, naming the count and opening on **Cancel**, as it settles requests the owner hasn't opened; inline **Undo** on the group or bar sends `unignore` for the same IDs through `POST /api/inbox/bulk` |
| Stop following; stop follow-through | Unrecoverable | No resume path |
| Take a handler live | Unrecoverable | Opens on **Cancel** and names where its real posts go; a post can't be taken back |
| Undo a handler's change | Unrecoverable | Undone once, never made again |
| Remove a never-answer subject; remove a topic; remove a source | Unrecoverable | No restore path |
| Replace a topic | Unrecoverable | The knowledge is lost |
| Reject a draft; discard the stand-in's answer | Unrecoverable | Deleted |

**The chat, the composer and the rest**

| Action | Tier | Why |
| --- | --- | --- |
| Save a retention that deletes conversations now | Recoverable | Existing Undo for 10 minutes: `POST /api/chat/conversations/{id}/undelete` |
| Delete a conversation while an answer is coming | Unrecoverable | The coming answer is stopped; undelete brings the conversation back, but not the answer |
| Remove claim; remove step (plan editor) | Recoverable | Editor text only; the editor's own Undo (Ctrl+Z) takes it back, so no server restore is needed |
| Replace the plan in the editor | Unrecoverable | The model writes a new plan in place of the text |
| Discard changes (closing a changed form dialog) | Unrecoverable | What was typed is lost; see principle 4 |
| Close New from an idea | Unrecoverable | What was typed is lost if the tab is reloaded or closed |
| Create repository and start (from an idea) | Unrecoverable | It is published |
| Use a Factory agent's release for a session's work | Unrecoverable | The choice is recorded for the session; no restore path |
| Reload Proofkin | Unrecoverable | Unsaved text in the tab is lost |

A forgotten memory item, a deleted conversation and a deleted factory agent that was never
released have no confirm: they already have their inline **Restore** and **Undo** (the agent's
in the list row it left, for 10 minutes: `POST /api/factory/drafts/{name}/restore`).

## Theming

- Light and dark themes come from the same tokens; System follows the OS. Set
  `color-scheme` and keep `<meta name="theme-color">` in step with the theme.
- Check every new component in both themes.

## Definition of done (UI changes)

- [ ] Works at 1440×900, 880×760, 390×844 and 320 px wide (WCAG 1.4.10) without clipped or
      overlapping controls and without sideways scrolling outside a graph, table or log; the
      composer's text box and main button are always visible.
- [ ] Every dropdown opened at 880 px wide stays within its panel (short option labels).
- [ ] Light and dark themes checked.
- [ ] Keyboard only: reach, use and leave every new control and dialog. A focused control is
      never hidden by a sticky footer, toast or dialog (2.4.11), a drag has a keyboard path
      (2.5.7), and a single-key shortcut is scoped or can be turned off (2.1.4).
- [ ] Targets are at least 24 × 24 px (2.5.8); help is where it is on every other screen
      (3.2.6); nothing already given is asked again (3.3.7); sign-in never needs a memory or
      transcription test (3.3.8).
- [ ] Empty, loading and error states present and worded per this guide; an error is never
      shown as "nothing here".
- [ ] A recoverable action runs at once with an inline, timed **Undo** on the row or card it
      changed (announced politely, never in a toast alone). Only an unrecoverable action, or
      one that leads to a merge, uses the in-page confirm dialog, which names its verb and
      object (never "Are you sure?", "OK" or "Confirm") and starts on Cancel when the action
      is irreversible or leads to a merge. A new caller is in the
      [audit](#audit-of-confirmdialog-callers).
- [ ] A button that waits on a request is `aria-disabled` and says so ("Saving…"), keeps its
      focus and ignores a repeated activation; an incomplete form's primary action stays
      enabled and lands on the errors.
- [ ] A form dialog asks "Discard …?" (Keep editing focused) when closed with changes, and
      closes at once without them.
- [ ] A failed submit keeps what was typed and shows its error where the field is, and in a
      summary for a form of several fields.
- [ ] What acts in the owner's name shows its policy as a chip; a draft says "Draft – nothing
      sent" (a practice draft "PRACTICE – nothing is sent", a live place "LIVE – posts as
      *name*"), and what was posted says by whom and when, with its AI label.
- [ ] Live data doesn't move under the pointer, focus or an open decision, and announces
      transitions, not ticks. Anything that updates itself for more than 5 seconds can be
      paused with **Pause live updates**, and keeps a still signal under reduced motion.
- [ ] Errors, warnings and completions are on the page, not only in a toast; a toast lasts at
      least 7 seconds and pauses on hover and focus.
- [ ] Text from a request, a message or a peer is rendered with `textContent` and shown as
      outside text; no new reach for `auto`, and no new standing approval, without the
      owner's explicit step.
- [ ] Secrets never appear in the page or its responses.
- [ ] No console errors; no `innerHTML` with peer or plugin text.
- [ ] A rule that is **proposed** or **to follow** isn't built or described as if it were
      decided or shipped.
