// Friction follows recoverability (#2672): the tier of each confirmation rule 8 reads
// (confirms.mjs), from the audit of every confirmDialog() caller in ui/ (docs/ux-guidelines.md).
//
//   recoverable    the agent can bring it back, now or within a short restore window: it runs at
//                  once, with a timed Undo on the row or card it changed, and never confirms
//   merge-leading  it can end in a merge: it confirms, opening on Cancel
//   unrecoverable  everything else: it confirms, opening on Cancel (or on its typed name)
//
// Only the recoverable actions are listed: the audit puts every other action in the last two.
// Rule 9's questions before a changed form closes aren't actions, and have no tier.

/** The audit's recoverable actions, each by its script (`file`, as confirmationsIn names it) and
 * its confirm button's label (`action`), with why it is recoverable and its restore path. */
export const RECOVERABLE = [
  {
    file: "ui/app/25-first-steps.js", action: /^Clear finished tasks$/,
    why: "cleared tasks can be brought back for 10 minutes", restore: "POST /api/tasks/restore",
  },
  {
    file: "ui/task-clear.js", action: /^Clear\b/,
    why: "cleared tasks can be brought back for 10 minutes", restore: "POST /api/tasks/restore",
  },
  {
    file: "ui/inbox.js", action: /^Remove handler$/,
    why: "a removed handler can be brought back for 10 minutes", restore: "POST /api/inbox/actions/{kind}/restore",
  },
  {
    file: "ui/app/20-chats.js", action: /^Save retention$/,
    why: "the conversations it deletes have their Undo already", restore: "POST /api/chat/conversations/{id}/undelete",
  },
  {
    file: "ui/plan-builder.js", action: /^Remove (claim|step)$/,
    why: "it changes only the editor's text", restore: "none needed",
  },
];

/** Rule 9's questions besides guardDialog's "Discard …?" (confirms.mjs, isDiscardQuestion): New
 * from an idea's own, which keeps what was typed as it closes. */
export const QUESTIONS = [
  { file: "ui/idea.js", action: /^Close New from an idea$/ },
];

/** The entry of `list` that confirmation `c` (confirmationsIn's) is, or null. */
export function listed(list, c) {
  return list.find((t) => t.file === c.file && (c.confirm ?? []).some((label) => t.action.test(label))) ?? null;
}
