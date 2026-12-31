# The plan view's layout

The plan view (issue [#1399](https://github.com/mcbelton/proofkin/issues/1399)) shows a
plan's steps so that each one reads at full size, however many steps the plan has. The
[plan graph](plans.md#the-plan-graph) used to put every step in one row and shrink it to
fit: plan 698's 19 steps ended up at about 0.13×. It also drew every dependency a step lists.

The view's layout is in [ui/plan-layout.js](../ui/plan-layout.js), kept apart from any drawing.
It is plain JavaScript with no DOM. Given the plan's steps and the view's width, it works out
where every part header, card and arrow goes. The plan graph ([ui/plan-graph.js](../ui/plan-graph.js))
draws what it gives, and nothing else. The node tests in
[tests/plan_layout.test.cjs](../tests/plan_layout.test.cjs) cover it, those in
[tests/plan_graph.test.cjs](../tests/plan_graph.test.cjs) its drawing, and those in
[tests/plans_graph.test.cjs](../tests/plans_graph.test.cjs) the Plans view's, run by
`tests/ui.rs`.

## What it does

- **Parts.** Each pull request step and the steps that lead to it make a part. Parts are in
  plan order. The steps after the last pull request (a sign-off after the merge, for example)
  make a last part. A plan of one part has no part headers.
- **Arrows.** An arrow is drawn only for a dependency no other path already implies. These are
  the transitive reduction of the `after` and `apply=` links. An arrow is solid when the step
  builds on the other's work (`apply=`) and dotted when it only runs after it. A fan-in, a
  step that joins the work of several (`apply=a,b`), has a solid arrow from each of them.
  Implied links are counted ("15 implied arrows hidden") and listed, each with the path of
  arrows that implies it. A hovered or focused step lists its own; **Show every dependency**
  lists them all.
- **Layers and rows.** Inside a part, steps go in layers from left to right by the longest
  path to each step. Steps that can run at the same time are stacked in their layer. The layers
  wrap onto new rows like text, as many to a row as fit the width at 100%, and the cards share
  the width. An arrow within a row goes from a card's right side to the next card's left side.
  If layers lie between them, it goes under the row. An arrow to a later row leaves its card's
  bottom and enters the other card at the top. If rows or a part header lie between them, it
  runs down the drawing's left margin. Arrows only use the gaps between cards and never cross
  a card or a header.
- **Sizes.** The layout is never below 100%, and no text is under 12 px. Each card is as tall
  as its wrapped name and lines need, so nothing is cut. A long name breaks after a `-`, `_`,
  `.` or `/` where it can. Only a card's title can be held to a few lines, when the drawing
  asks with `titleLines`: its last line then ends with "…", and the drawing shows the whole
  elsewhere. A long plan grows downward to scroll. A view narrower than one card scrolls
  sideways.
- **Folds.** When a plan has several parts and is running, the part it is in is open. That is
  the first part that isn't finished, and any other part with a step under way. Finished parts
  and parts not reached yet fold to their header. A plan that isn't running, such as one open
  in the editor, has every part open. The user's own choice for a part always wins, and
  **Expand all** opens every other part.
- **Keys.** Tab goes to each part header and then to its steps in plan order. Right follows a
  drawn arrow out of a step, even onto a wrapped row or into the next open part. Left goes back
  along one. Up and Down move within a layer's stack.
- **Side by side.** The [Plans view](https://github.com/mcbelton/proofkin/issues/1499)
  ([ui/plans-view.js](../ui/plans-view.js)) lays out its plans and its peers with this layout
  too, asking for `sideBySide`: the steps of a part that no links join, directly or through
  other steps, then sit side by side rather than stacked in one layer. Each group of linked
  steps gets layers of its own, and the groups follow one another left to right in the order
  of their first step, wrapping onto rows like the layers of one group. Inside a group, steps
  that can run at the same time still stack in their layer. Its cards have no kind line, and
  room in them for a drawing of its own (a plan's progress strip).

## What it takes

`planLayout.layout(steps, { width, measure, status, open, expandAll, heading, titleLines, sideBySide })`

- `steps`: the plan's steps in plan order, each `{ id, title, kind, who, after, apply, pr,
  status, statusText, lines }`:
  - `id`: the step's name, shown first on its card in monospace.
  - `title`: what it does, shown under its name. Optional.
  - `kind`: `model`, `squad`, `approval`, `pr`, `team`, `availability` or `workiq`. Any other
    value counts as `model`, except the kinds of the Plans view's cards: `plan`, `wait` (a wait
    no plan will meet) and `peer`. Those cards have no kind line: their own lines say what
    they are.
  - `who`: who runs it (`@alice:app`, `#qa:app`), shown after its kind on the same line
    ("Model step · @alice:app"). Optional.
  - `after`: the names of the steps it runs after.
  - `apply`: the step whose work it builds on, or a list of them for a fan-in (`apply=a,b`),
    which has a solid arrow from each. Optional. A fan-in merges the others' work onto the
    first step's, and shares earlier work only in the version its steps were built on. Each
    done step keeps, with the run, the SHA-256 of each earlier patch it started from, so a
    boss restart, an upgrade or a resume decides as before; a run saved before it was kept
    merges that step's earlier work in full
    ([more](evidence-driven-development.md#fan-in-steps)).
  - `pr`: true for a pull request step. Kind `pr` counts too.
  - `status`: where a running step is: one of the [closed set](ux-guidelines.md#components)
    (`failed`, `timed_out`, `lost_contact`, `needs_you`, `cancelling`, `paused`, `running`,
    `waiting`, `resumed`, `cancelled`, `skipped` or `done`). Optional. Its line starts
    `SIZE.statusIcon` (18 px)
    further in than the card's other lines, leaving room for the drawing's status icon.
  - `statusText`: what the status line says, in place of the status's own word ("Running on
    w1 for 4 min · attempt 2 of 3"). Optional. It wraps like the rest, every line of it after
    the icon's room.
  - `lines`: more lines for its card, such as its checks or the plan check's problems.
    Optional. Each is a string, or `{ text, role, indent, space }` to tell the drawing what it
    is: the lines it gives keep that `role` (`line` for a string). With `indent` true, the line
    starts where the status line's words do, as what a running step is doing now does. With
    `space` (a number of pixels), the line holds no text: it is that much room on the card for
    the drawing's own, such as the Plans view's progress strip.
- `width`: the view's width in CSS pixels.
- `measure(text, font)`: the width of `text` in CSS pixels. `font` is `{ size, weight, mono }`.
  The page should measure with its real fonts, for example on a canvas whose font is the
  weight, the size in px and the page's font family (its monospace family when `mono` is
  true). Tests pass a fixed width per character.
- `status`: statuses by step name (a `Map` or an object), for steps that don't carry their own.
- `open`: the user's choices by part key (a `Map` or an object): `true` if they opened the
  part, `false` if they folded it. A part's key is its pull request step's name, or `"*"` for
  the steps after the last pull request (`planLayout.REST`).
- `expandAll`: true after **Expand all**. It opens every part the user hasn't folded. Clear
  `open` when **Expand all** is pressed so that it opens them all.
- `heading(part)`: the lines of a part's header in the drawing's own words, in place of the
  layout's. It gets `{ key, number, count, pr, members, after, state }` (`pr` and `members`
  are indexes into `steps`) and gives `[{ role, text }]`: the first line in the header's
  name font, the others under it in its smaller one. Empty lines are left out. Optional.
- `titleLines`: the most lines a card's title takes. A longer title ends with "…" on its last
  line, cut after a word where it can. Optional: by default a title takes all the lines it
  needs. The plan graph gives 2, and shows the whole task on hover or focus.
- `sideBySide`: true to put the steps no links join side by side (see **Side by side** above).
  Optional: by default the steps of a part that can run at once stack in one layer.

It throws a `TypeError` without `measure` or a positive `width`.

## What it gives

All sizes are CSS pixels at 100% (`scale` is always 1). Positions are from the canvas's top left.

- `width`, `height`: the canvas. It is as wide as the view, or wider when the view is narrower
  than one card. Its height leaves room under each row for arrows that go under it (the Plans
  view draws arrows of its own there); the plan graph ends its drawing at its lowest card,
  header or arrow and the margin under it.
- `columns`: how many layers a row holds. `cardWidth`: every card's width.
- `parts`: in plan order, each with:
  - `key`, `number` (from 1), `pr` (its pull request step's name, or `null` for the last
    part), `steps` (names, in plan order) and `layers` (the layers left to right, each its
    steps' names top to bottom).
  - `after`: the numbers of the parts it runs after.
  - `state`: `"done"`, `"active"`, `"waiting"`, or `null` when the plan isn't running.
  - `open`, and `chosen` (the user's choice: `true`, `false` or `null`).
  - `header`: `{ x, y, w, h, lines, label }`, or `null` in a plan of one part. Its text starts
    after a 36 px space on the left, room for the fold button's chevron. `label` is its
    accessible name, for example "Part 2 of 3 · pull request draw-pr: 6 steps · after part 1
    · 6 waiting".
  - `y`, `h`: the part's area, from its header to its last row.
- `cards`: the steps of open parts, in tab order, each with:
  - `id`, `index` (its place in the plan), `part`, `layer`, `stack` (its place in its
    layer), `row`, `slot` (its place in its row), `kind` and `status`.
  - `x`, `y`, `w`, `h`: its box. Leave a 6 px status bar at its left; text starts at 16 px.
  - `lines`: its text, each `{ text, role, x, top, y, maxWidth, size, weight, mono,
    lineHeight }`. `x` and `top` are from the card's corner, and `y` is the baseline. `role` is
    `name`, `title`, `kind`, `status`, or the role a line of `lines` was given (`line` for a
    string). A line given `space` has no words (`text` is `""`), `space: true`, and that room
    as its `lineHeight`, `maxWidth` wide.
  - `keys`: the step each arrow key goes to, `{ ArrowRight, ArrowLeft, ArrowDown, ArrowUp }`,
    or `null` when there is none.
  - `implied`: the implied links into and out of it, to list when it is hovered or focused.
- `arrows`: the needed links in plan order, each with:
  - `from`, `to`, `kind` (`"after"` or `"apply"`) and `style` (`"dotted"` or `"solid"`).
  - `cross`: true when it goes from one part to another. `wrap`: true when it goes to a later
    row of its part.
  - `points` (`[{ x, y }]`, straight lines across and down) and `d` (the same as an SVG path).
    Both are `null` when an end is in a folded part, because that arrow isn't drawn.
  - `leaves` (`"right"` or `"bottom"`) and `enters` (`"left"` or `"top"`): which sides of the
    cards the arrow uses. It ends on the card's edge, so put its arrowhead there.
- `implied`: every implied link, `{ from, to, kind, via, text }`. `via` is the steps on the
  path of arrows that implies it, and `text` says so, for example "s4 runs after s1: implied by
  s1 → s2 → s3 → s4". `impliedText` gives their count ("15 implied arrows hidden"), or is `""`
  when there are none.
- `impliedArrows`: the same links in the same order, routed as arrows are (`{ from, to, kind,
  points, d }`), to draw while their step is hovered or focused or every one is shown.
  `points` and `d` are `null` when an end is in a folded part.
- `back`: links that close a cycle, which the plan check refuses. They aren't drawn.
- `tabOrder`: `{ type: "part", key }` and `{ type: "step", id }` in the order Tab takes them.
  `first` and `last` are the steps Home and End go to.

`planLayout.SIZE` and `planLayout.FONTS` hold the sizes and fonts it uses, and
`planLayout.wrap(text, width, font, measure)` wraps text the way its cards and headers do.

## What a plan's card takes from it

A plan's card in Tasks shows its steps as chips in columns, which the page lays out itself. For
the lines between them (issue [#4825](https://github.com/mcbelton/proofkin/issues/4825)), the
layout has four functions of its own, with no DOM either. They read steps, cut cycles, leave
out implied links and make columns as the plan view does. The card draws them in
`ui/app/25-first-steps.js` (`planLinesDraw`), while it is in view.

`planLayout.cardGraph(steps)` takes the plan's steps in plan order, each `{ id, after, status }`,
and gives:

- `columns`: the steps' names, column by column from left to right, each top to bottom. A step is
  in the column after the longest way to it.
- `links`: `{ from, to, state }` for each `after` that no longer way implies. An `after` that
  names a step the card doesn't have is left out. `state` is that of the step the line leaves:
  `"done"` when it passed, `"running"` while it runs, else `"waiting"` (not started), also for a
  step that failed, was skipped or was cancelled.

`planLayout.cardLines(graph, boxes)` takes what `cardGraph` gave and each chip's box by step name
(a `Map` or an object): `{ left, top, width, height }` in CSS pixels, all measured from one
corner, such as the drawing's. A box is all that other steps' lines must not cross, so where a chip
has a **Move…** button beside or under it, give the box of both, with the chip's own box in it as
`chip`: the step's lines leave and enter the chip, and pass behind the button. It gives:

- `connections`: the links in the same order, each with its `points`, `[{ x, y, r }]`: straight
  lines across and down, `r` the radius of the corner there (0 at the ends). `points` is `null`
  when a chip has no size, or when the columns have no gap between them, as in a list.
- `paths`: `{ waiting, done, running }`, the data of one SVG path for each state, `""` for a state
  no line has. Draw them in that order, so that a running line is over the others where they
  share their way. A stretch that lines of one state share is in the path once, so dashes stay
  dashes.
- `top`, `bottom`: how far up and down the chips and lines go. A line over a column goes higher
  than its chips, so `top` can be less than 0.

A line leaves the right side of a chip and enters the left side of the next, and turns only in
the gaps between columns. Lines from one step or to one step share their way. Other lines that
would run into each other get lanes side by side in the gap, 8 px apart where it has room. Past a
column, a line takes the space between, over or under its chips that is least out of its way.
In a plan with many lines past each other, two of them can still touch for a few pixels where
they change places; no line crosses a chip.

`planLayout.cardLinesOf(lines, id)` takes what `cardLines` gave and a step's name. It gives the
`connections` into and out of that step, and `paths` of only those, to draw over the rest while
the step is pointed at or focused.

`planLayout.cardOthers(lines, id)` takes the same and gives the data of one SVG path of all the
other connections, whatever their state, to draw dimmed under those. What they share with the
step's own lines is left out of it, so that it doesn't show through a dotted line.
