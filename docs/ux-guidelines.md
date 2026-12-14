# UX design guidelines

The web UI (`proofkin --ui`) is where owners run agents, review evidence and
configure what peers may use. These guidelines keep it calm, predictable and
accessible. Every UI change follows them, and the checklist at the end is part of
its definition of done.

## Principles

1. **Clear before clever.** Say what a control does in plain words ("Offer
   server", not "Submit"). Prefer one obvious path over several shortcuts.
2. **Show the consequence first.** Before anything is kept, run or shared, show
   what will happen: a plugin is reviewed before import, a schedule shows its next
   runs, a plan is checked before it runs.
3. **Safe by default.** Defaults pick the least power (read-only access for peers,
   the most restrictive minimum access for MCP servers). Destructive actions ask
   first, in the page, naming what is lost and what stays.
4. **Never lose work.** Typed input survives mode switches, dialog backdrop
   clicks and failed requests. Errors leave the form filled in. A long form whose
   script sets `dialog.askToClose` (New from an idea's) has `guardDialog` ask before
   Escape, the browser's close request or a backdrop click closes it with input in it.
5. **Secrets stay hidden.** Keys and tokens are typed into password fields, are
   never sent back to the page and show as `***` in listings.
6. **Same thing, same look.** A status, an access level or a time looks the same
   everywhere (see the components below).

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
  up GitHub</a>`), never to a copy of the control. A new setting goes in its section's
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
- Large editing (plans) gets a dedicated full-size editor dialog with the tools for
  the job beside it, instead of a cramped text box.
- Dialogs are at most `100vw - 32px` wide and `100vh - 64px` tall; their body
  scrolls (`overscroll-behavior: contain`), their actions stay visible.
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
  runs, the button is disabled and says so ("Importing…").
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
- **Status chips** (`.status`): Running, Waiting, Done or Passed, Failed, Paused or
  Skipped, Cancelled. Text always, color second. Running means work happens for it now
  (a model or a check). A step that hasn't started says Waiting in gray. When a step
  is underway but only waits, its badge and the chip's accessible name say what it waits
  for: teal for GitHub, the merge, a retry, another peer, or a free slot; amber for a
  person or a sign-off. The badge's tooltip keeps the details.
- **Badges** (`.badge`): short facts (access level, source, TSG state).
- **Lists:** each item has a title line, a meta line, then actions. Actions sit on
  the item, not hidden in menus. A peer's title line is its name and what it is doing (its
  load badge); meta lines are muted, never link-colored, and a long description shows two
  lines with **More**.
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
  sits after the name of each agent on that machine. Never an image from a peer.
- **Menu buttons** (`menuButton()` in `ui/menu.js`): for a setting whose choices each need
  a line saying what they do (a peer's or digital worker's **Availability**). The button
  names the setting, not its value; the menu checks the current choice, disables the ones
  that don't apply, and opens above the page (it never clips in a scrolling panel). Arrow
  keys, Home and End move; Escape closes and focus goes back to the button. A list doesn't
  redraw under an open menu (`deferWhileMenuOpen`). Never for an item's actions.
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
  Lead, Write | Preview, a plan view's Graph, Timeline and Table): choosing one sets
  `aria-checked` and the one tab stop on the group's own radios only, never on whatever else
  carries the same data attribute: the message box keeps its mode in `data-mode` for its
  layout, and a form's role allows no `aria-checked` (#1676).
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
- **Confirm dialog:** `confirmDialog()` in `app.js`, never `window.confirm`. The
  title names the object; the body says what is lost and what stays; the confirm
  button repeats the verb ("Delete schedule"). A release that leads to a merge asks
  first too, and says when the merge happens: "Release the hold on #1190? The boss
  merges it as soon as it's ready: CI passed and sign-offs approved." (#1198). Such a
  button never takes the place of another (Hold merge next to Pause step): put it with
  what it releases, so a click meant for a neighbour, or one while the card is drawn
  again, can't land on it.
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
  A section that only sorts says so: its toolbar is named "Sort …", not "Filter and sort …".
  A section that may hold only a few items draws its toolbar into a hidden host and shows it
  only while `paneFilterWanted()` says so (more than five items, or filters or a sort that
  aren't the defaults) or while it has the focus, so a short list shows only the find bar
  (`paneSectionShow()` in `ui/pane-sections.js`). When the filters hide every item, the list
  says so in a placeholder, not an empty list.
- **Groups in a list** (`taskGroupsDraw()` in `ui/task-groups.js`): a list grouped by status,
  as Tasks is, gives each group a heading whose button (`aria-expanded`, `aria-controls`)
  collapses it and shows its count, "N of M" while filters or the find hide some. What is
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
its cards. The counts it gives elsewhere (a pane's head and rail) change all the same.

## Forms

- Labels above fields; hints below in `.muted.small`; examples in placeholders end
  with `…` ("e.g. nightly-learn…").
- Validate on submit, show errors inline, and focus the first field in error.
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
- A text box whose text is shown as Markdown gets a Write / Preview switch
  (`mdPreview.attach` in `ui/md-preview.js`) whose preview renders through the same
  `markdownShown` function as the place that shows the text later, so the two never
  differ. The switch is **Write | Preview** at the box's top left, one radio group with
  the current option checked (`aria-checked`), never a lone button. Put it inside the
  field after its `<label for>`, never inside a wrapping
  `<label>` (the switch would take the label). Its Markdown shortcuts (Ctrl+B, Ctrl+I,
  Ctrl+K, a pasted address over a selection) come with it: edit through
  `document.execCommand` so the browser's undo takes them back, and list them in
  `aria-keyshortcuts`.
- A text box that does something as you type says so in a short `.muted.small` hint
  right under it, tied to the box with `aria-describedby` next to its other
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
  and color says nothing on its own. Check it at 1024, 1440 and 1920 px wide (the UX check's
  widths, with its axe pass) and on a phone (390 px wide): two columns where there is room,
  one on a phone, nothing cut off or overlapping, and no word broken across lines.

The Stand-in dialog is on it, every tab ([docs/stand-in.md](stand-in.md#the-stand-in-dialog)),
and so is the Lead pane's **About**. So is **New from an idea**
([docs/from-an-idea.md](from-an-idea.md)), whose title, intro and step stay at the top and whose
buttons stay at the bottom while only its section cards scroll. Not yet on it: Settings'
sections, Plugins & tools, Digital workers and the peers' Machine limits dialog. A follow-up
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
  row, or cleared the last item), focus goes to its panel's main action or heading,
  never back to the page.
- Targets are at least 24 × 24 px (WCAG 2.5.8), including checkbox chips.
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
- Respect `prefers-reduced-motion`; no information is conveyed by motion alone.
- A change the agent makes for a button that can take long (a lead's approval, which closes an
  issue, say) isn't made in the button's request: the agent answers at once and makes it in a
  task of its own, so the page's wait never cuts it short and closing the tab doesn't stop it.
  Until it is made, its card says what is going on (*Approving…*) with its buttons disabled;
  the page reads the result as the event stream says it changed, and a failure shows on the card
  as an alert with a button that tries it again (#2349).

## Security and trust in the UI

- All peer-provided text is rendered with `textContent` (never `innerHTML`);
  Markdown goes through the escaping renderer.
- Prototypes and review packs open sandboxed in a new tab, detached from this page.
- Links that leave Proofkin (issues, boards and pull requests on GitHub) open in a new
  tab with `rel="noopener"`, and their accessible name says where they go and that a
  new tab opens.
- Show provenance next to anything a peer or a plugin provides (source, commit,
  "from plugin x"), and the access a peer's task needs.

## Theming

- Light and dark themes come from the same tokens; System follows the OS. Set
  `color-scheme` and keep `<meta name="theme-color">` in step with the theme.
- Check every new component in both themes.

## Definition of done (UI changes)

- [ ] Works at 1440×900, 880×760 and 390×844 without clipped or overlapping
      controls; the composer's text box and main button are always visible.
- [ ] Every dropdown opened at 880 px wide stays within its panel (short option labels).
- [ ] Light and dark themes checked.
- [ ] Keyboard only: reach, use and leave every new control and dialog.
- [ ] Empty, loading and error states present and worded per this guide.
- [ ] Destructive actions, and releases that lead to a merge, use the in-page confirm dialog.
- [ ] Secrets never appear in the page or its responses.
- [ ] No console errors; no `innerHTML` with peer or plugin text.
