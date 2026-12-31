// Proofkin web UI. Plain JS, no build step. All peer-provided text is rendered
// with textContent (never innerHTML), so chat and task output can't inject markup.
"use strict";

function $(sel) {
  return document.querySelector(sel);
}

function el(tag, attrs = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") node.className = value;
    else if (key === "text") node.textContent = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

/** `text` for an element that wraps between words, as its parts: each word with a hyphen or
 * a slash (a step's or a peer's name, acme/app) in a .whole-word span, so a line never breaks
 * inside it (draft-login-form, not draft- / login-form; #1395), the words between them as one
 * string. A run longer than any line could hold (over 48 characters without a space, such as
 * a hash) stays text that may break. */
function wholeWords(text) {
  const parts = [];
  for (const part of String(text ?? "").split(/(\s+)/)) {
    if (/^\S{2,48}$/.test(part) && /\S[-/]\S/.test(part)) parts.push(el("span", { class: "whole-word", text: part }));
    else if (typeof parts.at(-1) === "string") parts[parts.length - 1] += part;
    else if (part !== "") parts.push(part);
  }
  return parts;
}

function icon(paths) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  for (const d of paths) {
    const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
    p.setAttribute("d", d);
    svg.append(p);
  }
  return svg;
}
const ICONS = {
  trash: ["M4 7h16", "M10 11v6M14 11v6", "M6 7l1 13h10l1-13", "M9 7V4h6v3"],
  copy: ["M9 9h11v11H9z", "M5 15V5a2 2 0 0 1 2-2h10"],
  stop: ["M6 6h12v12H6z"],
  peers: ["M8 11a3 3 0 1 0 0-6 3 3 0 0 0 0 6z", "M16 11a3 3 0 1 0 0-6", "M2 20a6 6 0 0 1 12 0", "M15 14a6 6 0 0 1 7 6"],
  expand: ["M15 3h6v6", "M9 21H3v-6", "M21 3l-7 7", "M3 21l7-7"],
  download: ["M12 4v12", "M7 11l5 5 5-5", "M5 20h14"],
};

/** A trust label (#2623, docs/ux-guidelines.md 8.5 and 8.9): whether a card only practices or
 * acts live, that it is a draft and who it goes to, that an AI wrote it, or what its approval
 * is bound to. Words and an icon in an element of its own, never color alone and never part of
 * the drafted text, so that text can't imitate or hide it. `kind` is practice, live, draft, ai
 * or bound; `parts` its words (text or nodes). */
function trustLabel(kind, parts, attrs = {}) {
  const paths = {
    practice: ["M21 12a9 9 0 1 1-18 0a9 9 0 1 1 18 0z", "M5.6 5.6l12.8 12.8"],
    live: ["M12 12h.01", "M8.5 8.5a5 5 0 0 0 0 7M15.5 8.5a5 5 0 0 1 0 7", "M5.6 5.6a9 9 0 0 0 0 12.8M18.4 5.6a9 9 0 0 1 0 12.8"],
    draft: ["M4 20h4L19 9l-4-4L4 16z", "M13 7l4 4"],
    ai: ["M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z", "M19 15v4M17 17h4"],
    bound: ["M6 11h12v9H6z", "M8 11V7a4 4 0 0 1 8 0v4"],
  }[kind] ?? [];
  return el("p", { class: `trust-label trust-${kind}`, "data-trust": kind, ...attrs }, icon(paths), el("span", {}, ...[parts].flat()));
}

/** What an approval is bound to (#2623), as its card's data says (`bound`), in a trust label:
 * the head SHA a sign-off or a merge approves, or that a send approves exactly its text, where
 * it goes and who gets it. A new push or any change to them refuses the approval. None
 * without a binding. */
function approvalBound(bound, attrs = {}) {
  if (!bound) return null;
  if (bound.kind === "head") {
    return trustLabel("bound", ["Approves exactly head ", el("code", { class: "mono", text: String(bound.head ?? "") }),
      ": a newer push needs a new look"], attrs);
  }
  const to = bound.destination ? [", to ", ...wholeWords(bound.destination)] : [];
  const who = bound.audience?.length ? [", for ", ...wholeWords(bound.audience.join(", "))] : [];
  return trustLabel("bound", ["Approves exactly this text", ...to, ...who, ": any change needs a new look"], attrs);
}

/** What the page says of a refused approval `err` (#2623): one the server refused as changed
 * since its card showed it (`"reason": "changed"`) says "Changed since you looked — review
 * again", with the server's own words after it; any other, the server's words. */
function approvalRefusal(err) {
  const changed = "Changed since you looked — review again";
  const why = String(err?.message ?? "");
  if (err?.body?.reason !== "changed" || why.startsWith(changed)) return why;
  return why ? `${changed}: ${why}` : changed;
}

// ---------- theme ----------
const THEME_KEY = "p2pagents-theme";
const media = window.matchMedia("(prefers-color-scheme: dark)");
function themeChoice() {
  const saved = localStorage.getItem(THEME_KEY);
  return ["light", "dark", "system"].includes(saved) ? saved : "system";
}
function applyTheme() {
  const choice = themeChoice();
  const effective = choice === "system" ? (media.matches ? "dark" : "light") : choice;
  document.documentElement.dataset.theme = effective;
  $("#theme-color")?.setAttribute("content", effective === "dark" ? "#0d1016" : "#f5f6f8");
  for (const btn of document.querySelectorAll("[data-theme-choice]")) {
    const on = btn.dataset.themeChoice === choice;
    btn.setAttribute("aria-checked", String(on));
    btn.tabIndex = on ? 0 : -1;
  }
}
media.addEventListener("change", applyTheme);

// ---------- dialogs ----------
/// Register the controls' setup without putting them on the page. The shell itself can
/// already be guarded and checked for .open.
function onDialogReady(selector, setup) {
  const body = $(selector).firstElementChild;
  if (body?.localName === "template") (body.initializers ??= []).push(setup);
  else setup();
}

/// Call before filling in a dialog or showing it. Move the template's contents once;
/// reopening keeps the same fields, their values and their listeners.
function prepareDialog(selector) {
  const dialog = $(selector);
  const body = dialog.firstElementChild;
  if (body?.localName === "template") {
    body.replaceWith(body.content);
    for (const setup of body.initializers ?? []) setup();
  }
  return dialog;
}

/// Asks before something is lost, in the page (never window.confirm). Resolves true when
/// confirmed. Only an action that is unrecoverable or leads to a merge asks (#2672): a
/// recoverable one runs at once and offers its Undo (offerUndo). Every caller names its own
/// `title` (the object: "Release the hold on #1190?") and `confirm`, its action's label with the
/// verb and the object ("Release hold on #1190"): there is no fallback, and a missing one throws.
/// `body` says what is lost and what stays. `danger` only colors the action red. `irreversible`,
/// for an action that merges or can't be undone, puts the first focus on Cancel (`cancel` names
/// it); any other starts on its action. `typed`, for the rare irreversible action with a wide
/// reach, is the name the owner types to confirm it: the first focus is on its field, and the
/// action, which stays enabled, refuses another name under it (#2670). Escape cancels.
function confirmDialog({ title, body, confirm, cancel = "Cancel", danger = false, irreversible = false, typed = "", focusFallback }) {
  if (!title || !confirm) {
    throw new TypeError(`confirmDialog needs its own title and action label (title: ${JSON.stringify(title)}, confirm: ${JSON.stringify(confirm)})`);
  }
  const dialog = prepareDialog("#confirm-dialog");
  const opener = document.activeElement;
  $("#confirm-h").textContent = title;
  $("#confirm-body").textContent = body;
  const ok = $("#confirm-ok");
  ok.textContent = confirm;
  ok.classList.toggle("danger-fill", danger);
  ok.classList.toggle("primary", !danger);
  const no = $("#confirm-cancel");
  no.textContent = cancel;
  const name = confirmTyped(typed);
  dialog.returnValue = "";
  return new Promise((resolve) => {
    dialog.addEventListener("close", () => {
      name?.stop();
      resolve(dialog.returnValue === "ok");
      if (opener instanceof HTMLElement && opener.isConnected) {
        opener.focus({ preventScroll: true });
        return;
      }
      // The same button drawn again, or in a drawing, leaves the page where it was too (#4551).
      const back = focusFallback?.();
      const same = back?.localName === opener?.localName && back?.textContent === opener?.textContent;
      back?.focus({ preventScroll: same });
    }, { once: true });
    dialog.showModal();
    (name?.field ?? (irreversible ? no : ok)).focus();
  });
}

/// The confirm dialog's field for the name `typed` the owner types to confirm (#2672): shown
/// with its label, empty, when there is one, hidden otherwise. Sending the dialog with another
/// name keeps it open, with the error under the field, which takes the focus; typing clears the
/// error. Typing isn't a change guardDialog asks to discard: Escape cancels at once. Returns {
/// field, stop } (stop ends its checks as the dialog closes), or null with no name to type.
function confirmTyped(typed) {
  const box = $("#confirm-typed");
  if (box) box.hidden = !typed;
  if (!typed) return null;
  const field = $("#confirm-typed-input");
  const error = $("#confirm-typed-error");
  const form = $("#confirm-form");
  $("#confirm-typed-label").textContent = `To confirm, type ${typed}`;
  field.value = "";
  field.removeAttribute("aria-invalid");
  error.textContent = "";
  const check = (e) => {
    if (field.value.trim() === typed) return;
    e.preventDefault();
    error.textContent = `Type ${typed} exactly as shown, or press Cancel.`;
    field.setAttribute("aria-invalid", "true");
    field.focus();
  };
  const typing = (e) => {
    e.stopPropagation();
    error.textContent = "";
    field.removeAttribute("aria-invalid");
  };
  form.addEventListener("submit", check);
  field.addEventListener("input", typing);
  return {
    field,
    stop() {
      form.removeEventListener("submit", check);
      field.removeEventListener("input", typing);
    },
  };
}

/// A dialog closes on a backdrop click only while nothing was typed in it, so a stray click
/// never discards input. Escape, and its Cancel or ✕ Close button (#<name>-cancel or
/// #<name>-close for #<name>-dialog, or Cancel among its .dialog-actions), close it at once
/// while nothing changed (not every browser closes a modal dialog on Escape by itself). If any
/// form in the dialog changed since it opened or was last sent, or its send failed (a
/// .form-error says why), it asks first: "Discard <what>?" (the dialog's data-discard,
/// else "your changes"), with Keep editing, which has the focus and goes back to the
/// field, and Discard. A dialog whose script sets
/// `dialog.askToClose` (a function resolving whether to close, as New from an idea's does) has
/// Escape, the browser's own close request and a backdrop click ask it instead, and its Cancel
/// and Close buttons close it as they say. A dialog that only picks what an action runs on, with
/// nothing to lose (data-no-discard-guard, as Address now's worker picker has), never asks.
function guardDialog(dialog) {
  // Forms in different tabs save independently. Keep them in order of last edit.
  const edits = new Map();
  let typed = false;
  let passing = null;
  let asking = false;
  const name = () => (dialog.id ?? "").replace(/-dialog$/, "");
  // A top-level form owns the whole dialog, including later stages and errors outside
  // the form (Connect a repository). Nested forms each own just their part.
  const scope = (target) => {
    const form = target.closest("form");
    if (form) return form.parentNode === dialog ? dialog : form;
    return [...dialog.children].some((child) => child.localName === "form") ? dialog : null;
  };
  // An error in a hidden tab still counts, but not one hidden within the form.
  const failed = (form) => [...form.querySelectorAll(".form-error")]
    .some((n) => !form.contains(n.closest("[hidden]")) && n.textContent.trim() !== "");
  function changed(only) {
    if (dialog.askToClose || dialog.id === "confirm-dialog" || dialog.hasAttribute("data-no-discard-guard")) return null;
    for (const [form, edit] of [...edits].reverse()) {
      if (!dialog.contains(form) || (only && form !== only)) continue;
      const unsaved = form.hasUnsavedChanges?.() ?? !edit.sent;
      if (!unsaved && !failed(form)) continue;
      if (form.contains(edit.field)) return edit.field;
      // A form can redraw its fields, for example after a validation error.
      const replacement = edit.field.id && document.getElementById(edit.field.id);
      if (replacement && form.contains(replacement)) return replacement;
      return form.querySelector('[aria-invalid="true"]') ?? form.closest('[role="tabpanel"]') ?? form;
    }
    // Removing a chip or a row can change a form without an input event.
    for (const form of only ? [only] : dialog.querySelectorAll("form")) {
      if (edits.has(form) || !form.hasUnsavedChanges?.()) continue;
      if (form.contains(document.activeElement)) return document.activeElement;
      return form.closest('[role="tabpanel"]') ?? form;
    }
    return null;
  }
  const dismisses = (button) => button.id === `${name()}-cancel` || button.id === `${name()}-close`
    || (button.textContent.trim() === "Cancel" && Boolean(button.closest(".dialog-actions")));
  async function askDiscard(discard, back) {
    if (asking) return;
    asking = true;
    let yes = false;
    try {
      yes = await confirmDialog({
        title: `Discard ${dialog.dataset.discard || "your changes"}?`,
        body: "What you changed here since it opened isn't saved, and is lost.",
        confirm: "Discard",
        cancel: "Keep editing",
        danger: true,
        irreversible: true,
      });
      // A live update may have closed this dialog and its next opening is unrelated.
      if (!asking || !dialog.open) return;
    } finally {
      asking = false;
    }
    if (yes) discard();
    else if (back.isConnected) {
      const panel = back.closest('[role="tabpanel"]');
      if (panel?.hidden) dialog.querySelector(`[role="tab"][aria-controls="${panel.id}"]`)?.click();
      const box = back.closest("[hidden]");
      if (box?.id) dialog.querySelector(`[role="radio"][aria-controls="${box.id}"]`)?.click();
      back.focus();
    }
  }
  const closeAsked = async () => {
    if (asking) return;
    asking = true;
    try {
      if ((await dialog.askToClose()) && dialog.open) dialog.close();
    } finally {
      asking = false;
    }
  };
  dialog.addEventListener("input", (e) => {
    typed = true;
    const form = scope(e.target);
    if (!form) return;
    edits.delete(form);
    edits.set(form, { field: e.target, sent: false });
  });
  // Sent, what was typed is no longer only here: a dialog that stays open to show the result
  // closes at once, unless its send failed and says so in a .form-error.
  dialog.addEventListener("submit", (e) => {
    const edit = edits.get(scope(e.target));
    if (edit) edit.sent = true;
  });
  dialog.addEventListener("close", () => {
    edits.clear();
    typed = false;
    asking = false;
  });
  // In the capture phase, so the button's own handler doesn't close the dialog first.
  dialog.addEventListener("click", (e) => {
    const button = e.target?.closest?.("button");
    if (!button || button === passing || !dialog.contains(button) || !dismisses(button)) return;
    const only = button.hasAttribute("data-discard-form") ? scope(button) : null;
    const field = changed(only);
    if (!field) return;
    e.preventDefault();
    e.stopPropagation();
    askDiscard(() => {
      // Some Cancel buttons reset just their own form and leave the dialog open.
      if (only) edits.delete(only);
      passing = button;
      try {
        button.click();
      } finally {
        passing = null;
      }
    }, field);
  }, { capture: true });
  dialog.addEventListener("click", (e) => {
    if (e.target !== dialog) return undefined;
    if (dialog.askToClose) return closeAsked();
    if (!typed && !changed()) dialog.close();
    return undefined;
  });
  const requestClose = (e) => {
    if (e.defaultPrevented) return undefined;
    e.preventDefault();
    if (dialog.askToClose) return closeAsked();
    const field = changed();
    if (field) {
      // In a single-form dialog Escape returns to the field the owner left.
      const from = e.target;
      const back = scope(from) === dialog && ["input", "select", "textarea"].includes(from.localName) ? from : field;
      askDiscard(() => dialog.close(), back);
    } else dialog.close();
    return undefined;
  };
  dialog.addEventListener("keydown", (e) => e.key === "Escape" ? requestClose(e) : undefined);
  // A file picker's cancel bubbles; it isn't a request to close the dialog.
  dialog.addEventListener("cancel", (e) => e.target === dialog ? requestClose(e) : undefined);
}

// Radio groups: click and arrow keys (WAI-ARIA radiogroup pattern).
function radioGroup(container, onSelect) {
  const buttons = () => [...container.querySelectorAll('[role="radio"]')];
  container.addEventListener("click", (e) => {
    const btn = e.target.closest('[role="radio"]');
    if (btn) onSelect(btn, false);
  });
  container.addEventListener("keydown", (e) => {
    const keys = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };
    if (!(e.key in keys)) return;
    e.preventDefault();
    const list = buttons();
    const i = list.indexOf(document.activeElement);
    const next = list[(i + keys[e.key] + list.length) % list.length];
    next.focus();
    onSelect(next, true);
  });
}

// ---------- busy buttons, incomplete forms and Undo (#2670, #2672) ----------
// A button whose request runs stays focusable and says so: aria-disabled, not disabled, which
// would drop the keyboard's focus and hide what it does. A form's primary action stays enabled
// while the form is incomplete, and lands on what is missing. A recoverable action runs at once,
// with a timed Undo where it acted; only an unrecoverable one, or one that leads to a merge,
// asks first (confirmDialog).

/** Stops a click, or an Enter or a Space, on a control marked aria-disabled by busyButton or
 * notApplicable, before its own handlers: aria-disabled, unlike disabled, doesn't stop them. */
function holdActivation(e) {
  if (e.type === "keydown" && e.key !== "Enter" && e.key !== " ") return;
  e.preventDefault();
  e.stopImmediatePropagation?.();
  e.stopPropagation();
}

/** A new idempotency key: 32 random hex digits. */
function newIdempotencyKey() {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/** Whether `button` is busy with its request (see busyButton). */
function buttonBusy(button) {
  return Boolean(button?.hasAttribute("data-busy"));
}

/** Makes every button marked busy under `root` (data-busy: drawnBusy, markBusy) ignore a click,
 * Enter or Space before its own handlers do (#2670), as aria-disabled doesn't stop them. */
function holdBusyActivation(root) {
  const hold = (e) => {
    if (e.target?.closest?.("[data-busy]")) holdActivation(e);
  };
  root.addEventListener("click", hold, true);
  root.addEventListener("keydown", hold, true);
}

/** Holds `buttons` while a request beside them runs (#2670): aria-disabled, so they keep their
 * focus, and a click, Enter or Space on them does nothing. Those already aria-disabled stay as
 * they are. Returns what lets them go. */
function holdButtons(buttons) {
  const held = buttons.filter((b) => b && b.getAttribute("aria-disabled") !== "true");
  for (const b of held) {
    b.setAttribute("aria-disabled", "true");
    b.addEventListener("click", holdActivation, true);
    b.addEventListener("keydown", holdActivation, true);
  }
  return () => {
    for (const b of held) {
      b.removeEventListener("click", holdActivation, true);
      b.removeEventListener("keydown", holdActivation, true);
      b.removeAttribute("aria-disabled");
    }
  };
}

/** Runs `action` with `button` busy (#2670): while it runs the button is aria-disabled="true",
 * says `busyLabel` ("Saving…"), keeps its focus and ignores another click, Enter or Space; once
 * it ends, well or not, the button is as it was (its words too, unless `action` changed them).
 * `action` gets the button's idempotency key, for a request that must not act twice (Approve,
 * Merge, Send): the same for every retry until one succeeds. Resolves with what `action`
 * resolves (undefined when the button was busy already: that activation does nothing), and
 * rejects with its error. */
async function busyButton(button, busyLabel, action) {
  if (buttonBusy(button)) return undefined;
  const key = button.getAttribute("data-idempotency-key") || newIdempotencyKey();
  button.setAttribute("data-idempotency-key", key);
  const restore = markBusy(button, busyLabel);
  try {
    const result = await action(key);
    button.removeAttribute("data-idempotency-key");
    return result;
  } finally {
    restore();
  }
}

/** Marks `button` busy while its request runs, as busyButton does (#2670), for a caller whose
 * request isn't one function: aria-disabled="true", never disabled, saying `busyLabel` (its
 * words stay without one), keeping its focus and ignoring another click, Enter or Space. A
 * form's submit handler checks buttonBusy, as Enter in a field still submits it. Returns what
 * restores it as it was, its words too unless they changed meanwhile; once only. */
function markBusy(button, busyLabel = null) {
  const label = [...button.childNodes];
  const unavailable = button.getAttribute("aria-disabled");
  button.setAttribute("data-busy", "");
  button.setAttribute("aria-disabled", "true");
  if (busyLabel != null) button.textContent = busyLabel;
  button.addEventListener("click", holdActivation, true);
  button.addEventListener("keydown", holdActivation, true);
  let restored = false;
  return () => {
    if (restored) return;
    restored = true;
    button.removeEventListener("click", holdActivation, true);
    button.removeEventListener("keydown", holdActivation, true);
    button.removeAttribute("data-busy");
    if (unavailable === null) button.removeAttribute("aria-disabled");
    else button.setAttribute("aria-disabled", unavailable);
    if (busyLabel != null && button.textContent === busyLabel) button.replaceChildren(...label);
  };
}

/** Marks `control`, an option that doesn't apply now (#2670), aria-disabled, with `reason`
 * shown under it and read as its description; clicks, Enter and Space on it do nothing. With
 * no reason, it applies again. The control has an id. */
function notApplicable(control, reason) {
  const id = `${control.id}-why`;
  const said = (control.getAttribute("aria-describedby") ?? "").split(/\s+/).filter((t) => t && t !== id);
  document.getElementById(id)?.remove();
  control.removeEventListener("click", holdActivation, true);
  control.removeEventListener("keydown", holdActivation, true);
  if (!reason) {
    control.removeAttribute("aria-disabled");
    if (said.length) control.setAttribute("aria-describedby", said.join(" "));
    else control.removeAttribute("aria-describedby");
    return;
  }
  control.setAttribute("aria-disabled", "true");
  control.setAttribute("aria-describedby", [...said, id].join(" "));
  control.addEventListener("click", holdActivation, true);
  control.addEventListener("keydown", holdActivation, true);
  control.after(el("p", { class: "muted small", id, text: reason }));
}

/** The words of the label of form field `field`: its <label for>, or the label it is in. */
function fieldLabelText(field) {
  const label = (field.id && document.querySelector(`label[for="${field.id}"]`)) || field.closest("label");
  return label?.textContent.trim().replace(/:$/, "") ?? "";
}

/** Shows, or clears (`text` empty), the problem of form field `field` (#2670): under it, naming
 * its label ("Repository: choose where this runs"), read as its description and not live, so
 * that several don't talk over each other, with the field aria-invalid. The field has an id. */
function fieldProblem(field, text) {
  const id = `${field.id}-problem`;
  let node = document.getElementById(id);
  const said = (field.getAttribute("aria-describedby") ?? "").split(/\s+/).filter((t) => t && t !== id);
  if (!text) {
    if (!node) return;
    node.remove();
    field.removeAttribute("aria-invalid");
    if (said.length) field.setAttribute("aria-describedby", said.join(" "));
    else field.removeAttribute("aria-describedby");
    return;
  }
  const label = fieldLabelText(field);
  if (!node) {
    node = el("p", { class: "field-problem small", id, "data-problem-for": field.id });
    // After the label a field is in, so that the label's words stay its own.
    (field.closest("label") ?? field).after(node);
  }
  node.textContent = label ? `${label}: ${text}` : text;
  field.setAttribute("aria-invalid", "true");
  field.setAttribute("aria-describedby", [...said, id].join(" "));
}

/** Form `form`'s problems as `problems` gives them now: [{ field, text }], each field an element
 * or its id, in the form's order. */
function formProblemList(form, problems) {
  return problems().map(({ field, text }) => ({
    field: typeof field === "string" ? document.getElementById(field) : field, text,
  })).filter(({ field, text }) => field && text);
}

/** Draws form `form`'s problems `list` ({ field, text }): each under its field, and in the
 * form's error summary (its .error-summary, if it has one), "There is a problem" with a link to
 * each field; the fields it shows no longer are cleared. */
function drawFormProblems(form, list) {
  for (const old of form.querySelectorAll("[data-problem-for]")) {
    const field = document.getElementById(old.getAttribute("data-problem-for"));
    if (field && !list.some((p) => p.field === field)) fieldProblem(field, "");
  }
  for (const { field, text } of list) fieldProblem(field, text);
  const summary = form.querySelector(".error-summary");
  if (!summary) return;
  summary.hidden = list.length === 0;
  summary.setAttribute("tabindex", "-1");
  const link = ({ field }) => el("li", {}, el("a", {
    href: `#${field.id}`,
    onclick: (e) => {
      e.preventDefault();
      field.focus();
    },
  }, document.getElementById(`${field.id}-problem`)?.textContent ?? ""));
  summary.replaceChildren(...(list.length
    ? [el("p", { class: "error-summary-title", text: "There is a problem" }), el("ul", {}, list.map(link))]
    : []));
}

/** Checks form `form` as its primary action is pressed (#2670), which stays enabled while the
 * form is incomplete: whether the form can be sent. `problems()` lists what is missing or
 * wrong now: [{ field, text }], each field an element or its id, in the form's order; none
 * when the form is complete. With some, each shows under its field and in the form's error
 * summary (an .error-summary in it), which takes the focus, else the first field in error
 * does. From then on each goes the moment its field passes, checked again as the owner types
 * or chooses; none is added before the action is pressed again. */
function formReady(form, problems) {
  const list = formProblemList(form, problems);
  drawFormProblems(form, list);
  form.formProblems = problems;
  if (!form.formProblemsWatched) {
    form.formProblemsWatched = true;
    const recheck = () => {
      const shown = new Set([...form.querySelectorAll("[data-problem-for]")].map((n) => n.getAttribute("data-problem-for")));
      if (!shown.size) return;
      drawFormProblems(form, formProblemList(form, form.formProblems).filter(({ field }) => shown.has(field.id)));
    };
    form.addEventListener("input", recheck);
    form.addEventListener("change", recheck);
  }
  if (!list.length) return true;
  const summary = form.querySelector(".error-summary");
  (summary ?? list[0].field).focus();
  return false;
}

/** Says `text` once, politely, to screen readers (#undo-status, a polite status). */
function announcePolitely(text) {
  let status = $("#undo-status");
  if (!status) {
    status = el("p", { class: "visually-hidden", id: "undo-status", role: "status" });
    document.body.append(status);
  }
  status.textContent = "";
  status.textContent = text;
}

/** How long an Undo lasts, `ms`, in words: "for 10 minutes", "for 30 seconds". */
function undoWindowWords(ms) {
  if (ms < 60_000) {
    const seconds = Math.max(1, Math.round(ms / 1000));
    return `for ${seconds} second${seconds === 1 ? "" : "s"}`;
  }
  const minutes = Math.round(ms / 60_000);
  return `for ${minutes} minute${minutes === 1 ? "" : "s"}`;
}

// The Undo each recoverable action offers now, by its key (see offerUndo).
const undoOffers = new Map();

/** Offers a timed Undo for a recoverable action that just ran (#2672), on the row or card it
 * changed, `host` (the list it left, for one it removed), never in a toast alone: "<what>: Undo
 * brings it back for 10 minutes." with Undo, said once in a polite status. `key` names the
 * action's object ("handler:review"): an offer for it replaces its last one, and a host drawn
 * again puts undoOffered(key) back in it. `ms` is how long the server's restore window lasts
 * (its undo_ms); then the Undo goes, the action final, and `gone()` runs. Undo, busy while it
 * runs (busyButton), calls `restore()`, the server's restore path: done, the Undo goes,
 * "<what>: undone" is said and `undone(result)` runs; refused, its error shows by the Undo, in
 * the server's words, and the Undo stays while the window lasts. Focus in the Undo as it goes
 * moves to `focusAfter()`, if given. Returns the offer: { key, node, end() }, end() taking it
 * back early. */
function offerUndo({ key, host, what, count = 1, ms, restore, undone, gone, focusAfter }) {
  undoOffers.get(key)?.end();
  const id = `undo-${newIdempotencyKey().slice(0, 12)}`;
  const line = el("span", { id, text: `${what}: Undo brings ${count === 1 ? "it" : "them"} back ${undoWindowWords(ms)}.` });
  const error = el("span", { class: "form-error", role: "alert" });
  const button = el("button", { type: "button", class: "btn small", "data-undo": key, "aria-describedby": id }, "Undo");
  const node = el("div", { class: "undo-inline" }, line, button, error);
  let timer = null;
  const offer = {
    key,
    node,
    end(timedOut = false) {
      if (undoOffers.get(key) !== offer) return;
      clearTimeout(timer);
      undoOffers.delete(key);
      const had = node.contains(document.activeElement);
      node.remove();
      if (had) focusAfter?.()?.focus();
      if (timedOut) gone?.();
    },
  };
  button.addEventListener("click", () => busyButton(button, "Undoing…", async () => {
    error.textContent = "";
    let result;
    try {
      result = await restore();
    } catch (err) {
      showRequestError(error, err);
      return;
    }
    offer.end();
    announcePolitely(`${what}: undone.`);
    undone?.(result);
  }));
  timer = setTimeout(() => offer.end(true), ms);
  undoOffers.set(key, offer);
  host.append(node);
  announcePolitely(line.textContent);
  return offer;
}

/** The Undo offered for `key` now (see offerUndo), for a host drawn again to put back: its
 * node, or null. */
function undoOffered(key) {
  return undoOffers.get(key)?.node ?? null;
}

// ---------- where a setting's value comes from (#2622) ----------
// An overridable setting (an Inbox handler's policy in a repository, an allowlist entry's grant,
// a folder's Where CI's checks run) comes with its origin, as the agent serves it
// (src/overrides.rs): { value, source: default | set | inherited, level, from, fallback,
// modified, shown }. Settings says it in words, marks it Modified, and gives it its own Reset.

/** A setting's value in words, as the agent's own words do: a text as it is, a list joined by
 * commas ("none" when empty), a switch on or off. */
function originValueWords(value) {
  if (value === null || value === undefined) return "none";
  if (typeof value === "boolean") return value ? "on" : "off";
  if (Array.isArray(value)) return value.length ? value.map(originValueWords).join(", ") : "none";
  return String(value);
}

/** Where `origin`'s value comes from, in words: "Default: ask", "Set for this repository" or
 * "Inherited from Where CI's checks run"; `say` puts a value in words. */
function originWords(origin, say = originValueWords) {
  if (!origin) return "";
  if (origin.source === "default") return `Default: ${say(origin.fallback)}`;
  if (origin.source === "set" && origin.level) return `Set for this ${origin.level}`;
  if (origin.source === "inherited" && origin.from) return `Inherited from ${origin.from}`;
  return origin.shown ?? "";
}

/** What `origin`, set at its own level, falls back to without it, which its Reset gives it, in
 * words: "default: practice", or "inherits from Where CI's checks run: left to CI". */
function originFallbackWords(origin, say = originValueWords) {
  return origin.from ? `inherits from ${origin.from}: ${say(origin.fallback)}` : `default: ${say(origin.fallback)}`;
}

/** The line that says where a setting's value comes from (`origin`, see above): its words, and,
 * when set at its own level, what Reset gives it, a "Modified" badge when that differs from its
 * value (in words, never by its color alone), and its own Reset. `name` names the setting for
 * Reset ("Reset tasks an hour for alice"); `reset(button)` runs on Reset; `id` is the line's,
 * and Reset is `data-reset`. Nothing without an origin (an older agent serves none). */
function originLine(origin, { id = null, name, say = originValueWords, reset = null } = {}) {
  if (!origin) return null;
  const set = origin.source === "set";
  const words = set ? `${originWords(origin, say)} · ${originFallbackWords(origin, say)}` : originWords(origin, say);
  return el("span", {
    class: "setting-origin small", id, "data-origin": origin.source, "data-modified": String(Boolean(origin.modified)),
  },
  origin.modified ? el("span", { class: "badge warn", text: "Modified" }) : null,
  el("span", { class: "setting-origin-words" }, ...wholeWords(words)),
  set && reset ? el("button", {
    type: "button", class: "btn small", "data-reset": "", "aria-label": `Reset ${name}`,
    title: `Takes away this setting of its own: ${originFallbackWords(origin, say)}`,
    onclick: (e) => reset(e.currentTarget),
  }, "Reset") : null);
}

/** How many of `origins` (a list, nulls skipped) are modified: they differ from what they
 * inherit, or from their default. */
function originsModified(origins) {
  return origins.filter((origin) => origin?.modified).length;
}

// ---------- sections drawn while they show (#2332) ----------
// A section the page draws again as its state changes (Tasks, the connected peers, the lists of
// Settings) isn't drawn while it is hidden: a collapsed pane or card, the other panes on a phone,
// the page under Settings or Get started, a Settings section not open. It is drawn once it shows
// again, from the state then, however often that changed meanwhile: a ResizeObserver sees it get
// a box. The counts it gives elsewhere (a pane's head and rail) change all the same, in place.
// It waits too while it is in a closed <details>, and while the page is in the background
// (document.hidden), until the page shows again (#3184).

/** Whether section `node` shows now: it is on the page, and neither it nor what holds it is
 * hidden (checkVisibility). A browser that can't tell shows every section, as before. */
function sectionShows(node) {
  if (!node?.isConnected) return false;
  return typeof node.checkVisibility !== "function" || node.checkVisibility();
}

/** Whether the page is in the background (#3184): another tab, or the window minimized. */
function pageHidden() {
  return typeof document === "object" && document?.hidden === true;
}

/** Whether `node` is in a closed <details>, which shows only its summary (#3184). */
function inClosedDetails(node) {
  for (let n = node; n?.parentNode; n = n.parentNode) {
    const p = n.parentNode;
    if (p.localName === "details" && !p.hasAttribute?.("open") && n.localName !== "summary") return true;
  }
  return false;
}

/** Whether section `node` may be drawn now (#3184): it shows (sectionShows), isn't in a closed
 * <details>, and the page isn't in the background. */
function paneShows(node) {
  return sectionShows(node) && !inClosedDetails(node) && !pageHidden();
}

/** The sections with a draw put off (deferWhileHidden), drawn as they show again. */
function putOffDraws() {
  putOffDraws.all ??= new Set();
  return putOffDraws.all;
}

/** Puts off `draw`, which draws section `node`, while the section doesn't show (`shows`, by
 * default paneShows): whether it did. Only the last draw put off runs, once the section shows
 * (drawPutOff): a ResizeObserver sees it get a box, the layout changing asks (readsShown), and so
 * does the page coming back from the background (#3184). A browser without ResizeObserver draws
 * it now, unless the page is in the background. */
function deferWhileHidden(node, draw, shows = paneShows) {
  if (!node || node.drawForced || shows(node) || (typeof ResizeObserver !== "function" && !pageHidden())) {
    if (node) {
      node.drawDue = null;
      putOffDraws().delete(node);
    }
    return false;
  }
  node.drawDue = draw;
  node.drawShows = shows;
  putOffDraws().add(node);
  watchPageShown();
  if (typeof ResizeObserver === "function") {
    node.drawWatch ??= new ResizeObserver(() => drawPutOff(node));
    node.drawWatch.observe(node);
  }
  return true;
}

/** Draws section `node` as deferWhileHidden put it off, once it shows; or now, hidden as it is
 * (`force`), for what needs its latest cards (Show in Tasks): whether it drew. */
function drawPutOff(node, force = false) {
  const draw = node?.drawDue;
  if (!draw || (!force && !(node.drawShows ?? paneShows)(node))) return false;
  node.drawDue = null;
  putOffDraws().delete(node);
  node.drawWatch?.unobserve(node);
  node.drawForced = force;
  try {
    draw();
  } finally {
    node.drawForced = false;
  }
  return true;
}

/** Draws each section put off that shows now (#3184): whether any drew. */
function drawsShown() {
  let drew = false;
  for (const node of [...putOffDraws()]) {
    if (!node.isConnected) putOffDraws().delete(node);
    else if (drawPutOff(node)) drew = true;
  }
  return drew;
}

/** Once the page comes back from the background (#3184), the redraws asked for meanwhile and
 * the sections put off are drawn: a ResizeObserver doesn't see a page shown again. Watches once. */
function watchPageShown() {
  if (watchPageShown.watching || typeof document !== "object" || typeof document?.addEventListener !== "function") return;
  watchPageShown.watching = true;
  document.addEventListener("visibilitychange", () => {
    if (pageHidden()) return;
    if (typeof flushRedraws === "function") flushRedraws();
    drawsShown();
  });
}

// ---------- lists read while they show (#3182) ----------
// A long list the page keeps (the Inbox, the evidence runs, the stand-in's messages, queue and
// digest) isn't read while what shows it is hidden: a collapsed pane, the other panes on a phone,
// the page under Settings, a Settings section not open, and for a card, while it is scrolled out
// of view. Its read waits, the last one asked for each list, and runs once the list shows: a
// ResizeObserver sees it get a box, an IntersectionObserver sees it scroll into view, and a change
// of the layout or of the Settings page asks (readsShown).

/** The reads put off while their list doesn't show, by key: { node, read, inView }. */
function listReads() {
  listReads.all ??= new Map();
  return listReads.all;
}

/** Whether list `node` shows now (#3182): sectionShows, and neither it nor what holds it is
 * hidden or a collapsed pane (which keeps only its head); with `inView`, also in view as an
 * IntersectionObserver last saw it, and not before one first said so. A page without the node
 * can't tell: its list reads as before. */
function listShows(node, inView = false) {
  if (!node) return true;
  if (!sectionShows(node)) return false;
  if (node.closest?.("[hidden]")) return false;
  // A phone shows one pane at a time, whole, whatever was collapsed on a wider screen.
  if (node.closest?.(".pane[data-collapsed]") && !phoneLayout()) return false;
  if (!inView || typeof IntersectionObserver !== "function") return true;
  return node.listInView === true;
}

/** Whether the page has a phone's layout (the width at most 760 px), which shows one pane at a
 * time and no collapsed pane (see ui/app.css). */
function phoneLayout() {
  return typeof matchMedia === "function" && matchMedia("(max-width: 760px)")?.matches === true;
}

/** Whether the list `key`, shown in `node`, may be read now (#3182): it shows (listShows, in
 * view too with `inView`). Else `read` waits, in place of any read of the list put off before,
 * and runs once it shows. */
function readWhenShown(key, node, read, inView = false) {
  if (listShows(node, inView)) {
    listReads().delete(key);
    return true;
  }
  listReads().set(key, { node, read, inView });
  listWatch(node, inView);
  return false;
}

/** Watches list `node` for showing (#3182): its box (ResizeObserver) and, with `inView`,
 * whether it is in view (IntersectionObserver), each change running the reads put off that it
 * lets run. */
function listWatch(node, inView = false) {
  if (!node) return;
  node.listWatch ??= new Map();
  const seen = (entries) => {
    for (const entry of entries ?? []) {
      if (entry?.target === node && typeof entry.isIntersecting === "boolean") node.listInView = entry.isIntersecting;
    }
    readsShown();
  };
  const watches = [["resize", globalThis.ResizeObserver]];
  if (inView) watches.push(["view", globalThis.IntersectionObserver]);
  for (const [kind, Watch] of watches) {
    if (typeof Watch !== "function" || node.listWatch.has(kind)) continue;
    const watch = new Watch(seen);
    watch.observe(node);
    node.listWatch.set(kind, watch);
  }
}

/** Runs each read put off whose list shows now (#3182), as a pane opened, a Settings section
 * shown or a card scrolled into view lets it: resolves once they are read. A read that fails
 * says so in a toast, as the page's refresh does. */
function readsShown() {
  // The sections put off while hidden that show now are drawn too (#3184).
  drawsShown();
  const due = [];
  for (const [key, { node, read, inView }] of [...listReads()]) {
    if (!listShows(node, inView)) continue;
    listReads().delete(key);
    due.push(Promise.resolve().then(read).catch((err) => {
      if (typeof toast === "function") toast(err.message, "error");
    }));
  }
  return Promise.all(due);
}

/** Reads list `key` with `read` now if `node` shows (readWhenShown, in view too with `inView`),
 * answering what `read` does; else null, and `read` runs once it shows (#3182). */
function readShown(key, node, read, inView = false) {
  return readWhenShown(key, node, read, inView) ? read() : null;
}

function settingsTemplate() {
  const template = globalThis.document?.getElementById?.("settings-template");
  return template?.content ? template : null;
}

/** Settings scripts can run before settings.js. Keep their wiring and just one draw per
 * renderer on the template until the first visit. Draws read the latest shared state. */
function deferUntilSettings(draw, key = draw) {
  const template = settingsTemplate();
  if (!template) return false;
  (template.pending ??= new Map()).set(key, draw);
  return true;
}

function whenSettingsReady(init, key = init) {
  if (!deferUntilSettings(init, key)) init();
}

/** A shared read may fail or recover before its inline error has a place on the page. */
function settingReadMessage(selector, text) {
  whenSettingsReady(() => { $(selector).textContent = text; }, selector);
}

/** Refresh a setting only where it's in use. An event for a hidden section invalidates
 * its visit's read, so returning to it will fetch the change. */
function settingRead(key, read, shown = false) {
  const tasks = (settingRead.tasks ??= new Map());
  const wanted = tasks.get(key) === "wanted";
  if (!shown && typeof settingsPage !== "undefined" && settingsPage.reads.has(key)) {
    if (wanted || !settingsDefer(key)) {
      settingsPage.reads.delete(key);
      return settingsRead(key);
    }
  }
  if (!wanted && (key === "plans" || key === "merge-freeze")) {
    // A task arriving later must not use a value from before a deferred change.
    if (shown) tasks.delete(key);
    else tasks.set(key, "stale");
  }
  if (!shown && !wanted) {
    if (!["standin", "reviews", "tunnel"].includes(key)) return null;
    // A page without Get started can't tell whether it shows: it reads (listShows).
    if (!readWhenShown(`setting:${key}`, $("#start"), () => settingRead(key, read))) return null;
  }
  listReads().delete(`setting:${key}`);
  return read();
}

/** A task card or the Schedules panel needs this setting even outside Settings. Follow its
 * events from now on, sharing the current visit's read if it already started (#3182). */
function settingWanted(key, read, value) {
  const tasks = (settingRead.tasks ??= new Map());
  const before = tasks.get(key);
  if (before === "wanted") return;
  tasks.set(key, "wanted");
  if (value !== undefined && before !== "stale") return;
  Promise.resolve().then(() => {
    if (typeof settingsPage !== "undefined" && settingsPage.reads.has(key)) return;
    return read();
  }).catch(() => {});
}

/** Makes `old`, an element that holds only its words (a count's badge), say what `fresh`, drawn
 * from the latest, says: its attributes and words change in place, the element stays. */
function sayInPlace(old, fresh) {
  for (const name of old.getAttributeNames()) if (!fresh.hasAttribute(name)) old.removeAttribute(name);
  for (const name of fresh.getAttributeNames()) {
    if (old.getAttribute(name) !== fresh.getAttribute(name)) old.setAttribute(name, fresh.getAttribute(name));
  }
  if (old.textContent !== fresh.textContent) old.textContent = fresh.textContent;
}

// Markdown rendering (renderMarkdown, inlineMd) lives in ui/markdown.js.

// ---------- API ----------
let token = sessionStorage.getItem(UI_SESSION_KEY) || "";
function takeHashToken() {
  const link = new URLSearchParams(location.hash.slice(1)).get("t");
  if (link) history.replaceState(null, "", location.pathname);
  return link;
}
// At an allowed host that isn't this computer, tabs sign in with GitHub (GET /api/sign-in):
// the agent's link opens nothing there.
let githubHere = false;
// The GitHub sign-in waiting for its code to be entered at GitHub: { flow, timer }, or null.
let githubFlow = null;
async function signInMethod() {
  if (location.hostname === "127.0.0.1" || location.hostname === "localhost") return { github: false };
  try {
    const res = await fetch("/api/sign-in", { redirect: "error" });
    return res.ok ? await res.json() : { github: false };
  } catch {
    return { github: false };
  }
}
// A link the page opened with (or an older page's, in its old storage key) is exchanged for a
// session at once. Calls made meanwhile wait for it (see api) instead of failing, and an expired
// link ends the session before they go on. At an allowed host where tabs sign in with GitHub a
// link opens nothing: a tab without a session shows the GitHub sign-in instead.
const signIn = (() => {
  const link = takeHashToken() || sessionStorage.getItem("p2pagents-token");
  sessionStorage.removeItem("p2pagents-token");
  return signInMethod().then((method) => {
    if (method.github) {
      showGithubSignIn(method.error);
      return null;
    }
    if (!link) return null;
    return exchangeLink(link).then((session) => {
      token = session;
      return null;
    }, (err) => {
      if (!token && err.status === 401) showAuthError();
      return err;
    });
  });
})();

// Opening a new link in this tab changes only the hash.
window.addEventListener("hashchange", async () => {
  const link = takeHashToken();
  if (!link) return;
  try {
    await exchangeLink(link);
    location.replace(location.pathname);
  } catch (err) {
    if (!token && err.status === 401) showAuthError();
    if (authLost) $("#session-error").textContent = err.message;
    else toast(err.message, "error");
  }
});

const SESSION_ENDED = "This tab is signed out";
// A request no answer came back to: the browser's own words ("Failed to fetch") don't say why.
const UNREACHABLE = "Can't reach this agent: it may have stopped or be restarting. Try again once it's running.";
let authLost = false;
// The page's timers: the health panel's refresh, and the running tasks' elapsed times.
let opsRefresh = null;
let elapsedTicker = null;
function showAuthError() {
  if (authLost) return;
  authLost = true;
  if (sessionStorage.getItem(UI_SESSION_KEY) === token) sessionStorage.removeItem(UI_SESSION_KEY);
  token = "";
  events?.close();
  clearTimeout(eventsRetry);
  clearTimeout(streamWatch);
  clearInterval(delayedRefresh);
  clearInterval(opsRefresh);
  clearInterval(elapsedTicker);
  clearTimeout(ghFlowTimer);
  endPrivateChat();
  const pill = $("#net-status");
  pill.dataset.state = "offline";
  pill.querySelector(".label").textContent = "Signed out";
  for (const c of document.querySelectorAll("#composer textarea, #composer button, #composer select, #composer fieldset, #add-peer-btn")) c.disabled = true;
  $("#update-banner").hidden = true;
  // Inert before the dialogs close, so their openers don't take the focus back.
  for (const part of document.querySelectorAll("body > :not(#session-banner):not(#github-signin-banner):not(dialog):not(#toasts)")) part.inert = true;
  for (const dialog of document.querySelectorAll("dialog[open]")) dialog.close();
  document.body.classList.add("session-ended");
  if (githubHere) {
    showGithubSignInBanner();
  } else {
    $("#session-banner").hidden = false;
  }
}

function showGithubSignInBanner() {
  $("#github-signin-banner").hidden = false;
  $("#github-signin-start").focus();
}

/** At an allowed host where tabs sign in with GitHub (not this computer), a tab without a
 * session shows the sign-in, with why nothing opens the web UI here yet if the agent says. */
function showGithubSignIn(error) {
  githubHere = true;
  $("#github-signin-error").textContent = error ?? "";
  if (!token) showAuthError();
}

/** The GitHub sign-in's button: the agent asks GitHub for a code, shown here with where to
 * enter it, and this tab asks the agent every 2 seconds whether it was entered. */
async function startGithubSignIn() {
  if (githubFlow) return;
  const start = $("#github-signin-start");
  if (buttonBusy(start)) return;
  // Busy (#2670), aria-disabled so that it keeps the focus, until the flow ends (endGithubSignIn).
  startGithubSignIn.restore = markBusy(start, "Starting…");
  $("#github-signin-error").textContent = "";
  let res;
  try {
    res = await limitedFetch("/api/sign-in/github", { method: "POST", redirect: "error" });
  } catch (err) {
    endGithubSignIn(err.message);
    return;
  }
  const body = await res.json().catch(() => ({}));
  const verify = typeof body.verification_uri === "string" && body.verification_uri.startsWith("https://");
  if (!res.ok || !body.flow || !body.user_code || !verify) {
    endGithubSignIn(body.error || `${res.status} ${res.statusText}`);
    return;
  }
  $("#github-signin-user-code").textContent = body.user_code;
  const link = $("#github-signin-verify");
  const where = body.verification_uri.replace(/^https:\/\//, "");
  link.href = body.verification_uri;
  link.textContent = where;
  link.setAttribute("aria-label", `${where} (opens GitHub in a new tab)`);
  const minutes = Math.max(1, Math.round((body.expires_in || 900) / 60));
  $("#github-signin-status").textContent = `Waiting for the code to be entered at GitHub (it works for ${minutes} minutes)…`;
  $("#github-signin-next").hidden = true;
  $("#github-signin-code").hidden = false;
  $("#github-signin-cancel").hidden = false;
  start.textContent = "Waiting for GitHub…";
  pollGithubSignIn(body.flow);
  // The start button is busy now: the next step is the link to GitHub.
  link.focus();
}

function pollGithubSignIn(flow) {
  const timer = setTimeout(async () => {
    if (githubFlow?.flow !== flow) return;
    const path = `/api/sign-in/github/${encodeURIComponent(flow)}`;
    let res;
    try {
      res = await fetch(path, { redirect: "error", cache: "no-store" });
    } catch {
      // The agent may be restarting: ask again.
      if (githubFlow?.flow === flow) pollGithubSignIn(flow);
      return;
    }
    const body = await res.json().catch(() => ({}));
    if (githubFlow?.flow !== flow) return;
    if (res.ok && body.state === "waiting") {
      pollGithubSignIn(flow);
      return;
    }
    githubFlow = null;
    if (res.ok && body.state === "signed-in" && /^[0-9a-f]{64}$/.test(body.session ?? "")) {
      sessionStorage.setItem(UI_SESSION_KEY, body.session);
      $("#github-signin-status").textContent = `Signed in as @${body.login}. Opening…`;
      location.replace(location.pathname);
      return;
    }
    endGithubSignIn(body.error || `${res.status} ${res.statusText}`);
  }, 2000);
  githubFlow = { flow, timer };
}

/** Cancel: the agent stops waiting for the code too. */
function cancelGithubSignIn() {
  const flow = githubFlow?.flow;
  if (!flow) return;
  clearTimeout(githubFlow.timer);
  githubFlow = null;
  fetch(`/api/sign-in/github/${encodeURIComponent(flow)}`, { method: "DELETE", redirect: "error" }).catch(() => {});
  endGithubSignIn("");
}

/** The sign-in stopped: its code goes, `error` (the agent's words) shows, and focus goes back
 * to the button that starts it again. */
function endGithubSignIn(error) {
  $("#github-signin-code").hidden = true;
  $("#github-signin-cancel").hidden = true;
  $("#github-signin-next").hidden = false;
  $("#github-signin-status").textContent = "";
  $("#github-signin-error").textContent = error;
  const start = $("#github-signin-start");
  startGithubSignIn.restore?.();
  startGithubSignIn.restore = null;
  start.textContent = "Sign in with GitHub";
  start.focus();
}

/** Private chat is for the owner alone: once the session has ended, the page forgets
 * it (history, drafts, picks and lookups) and shows the public feed as it last was. */
function endPrivateChat() {
  chat.history.clear();
  chat.drafts.clear();
  chat.unread.clear();
  chat.selected.clear();
  chat.active = "all";
  $("#chat-options").hidden = true;
  showChatContext();
  clearChatLookup();
  $("#chat-lookup-options").hidden = true;
  $("#private-feed").replaceChildren();
  $("#private-feed").hidden = true;
  chat.m365 = { account: null, agents: [] };
  resetAskConversation();
  forgetChatList();
  $("#ask-feed").hidden = true;
  $("#feed").hidden = false;
  $("#chat-input").value = "";
}

/** The banner's New link: its token opens the page again, as opening the link in this tab
 * does; a link for another agent, or text without a token, is refused under the field. */
async function openNewLink(e) {
  e.preventDefault();
  const input = $("#session-link");
  const link = linkToken(input.value, location.href);
  $("#session-error").textContent = link.error ?? "";
  if (link.error) {
    input.setAttribute("aria-invalid", "true");
    input.focus();
    return;
  }
  const open = $("#session-open");
  if (buttonBusy(open)) return;
  const restore = markBusy(open, "Opening…");
  try {
    await exchangeLink(link.token);
    location.replace(location.pathname);
  } catch (err) {
    $("#session-error").textContent = err.message;
    if (err.status === 401) input.setAttribute("aria-invalid", "true");
  } finally {
    restore();
  }
}

/** How long the page waits for the answer to a request to `path` that a button waits on before
 * it cancels the request (#2020): the browser keeps 6 connections to the agent for all its tabs,
 * and a request it holds back for a free one waits without a word, its button busy. 15 s, or 10
 * minutes for requests known to do slow work before they answer: a model drafts, checks or
 * answers; the agent reaches GitHub, Git, Microsoft 365, a tunnel or a peer, or waits up to 10 s
 * for its peers to reconnect and checks a plan, as resuming a run or saving a schedule does; or
 * the request uploads images, or gives a knowledge topic a file's or a link's text. Checks tried
 * once take as long as the checks, so they keep no limit; nor does drafting a plan (#4403), as
 * the agent bounds each of its tries, and Describe's Stop ends it. A request in
 * doubt is in the slow list: it then waits as long as it always did. Answering a request for
 * approval (#2349), under /api/develop/approvals/ or /api/approvals/, is too: a lead's approval
 * answers at once, its change made by the agent, but rejecting one, or answering a peer's,
 * reaches it. Cancelling a task or a plan's run, DELETE /api/tasks/{id}, is too: it answers once
 * the peers told to stop its work confirm it, up to 20 s (#2620). So is Try again now (#4431):
 * the boss answers within a few seconds, but the request may wait in the browser first. */
function requestLimit(path) {
  const route = path.split("?")[0];
  if (/^\/api\/(shares\/[^/]+\/checks\/try|checks\/run|plans\/draft)$/.test(route)) return 0;
  const slow = [
    /^\/api\/tasks\/\d+$/,
    /^\/api\/plans(\/improve|\/check|\/conventions)?$/, /^\/api\/plans\/[^/]+\/steps\/[^/]+\/images$/,
    /^\/api\/schedule-check$/, /^\/api\/schedules(\/[^/]+)?$/,
    /^\/api\/ideas(\/check|\/preview)?$/, /^\/api\/standin\/(try|chats|teams|setup)(\/|$)/,
    /^\/api\/standin\/queue\/[^/]+\/(answer|send|draft)$/, /^\/api\/chat\/(ask|context-preview)$/,
    /^\/api\/standin\/topics\/[^/]+\/sources(\/[^/]+\/refresh)?$/,
    /^\/api\/chat\/conversations\/[^/]+\/actions\//, /^\/api\/factory\//, /^\/api\/develop\/sessions(\/[^/]+\/messages)?$/,
    /^\/api\/(develop\/)?approvals\//,
    /^\/api\/(repos|new-repo|repo-connect|repo-accounts|tracker|github|sign-in|pr|plugins|plugin-preview|mcp|workiq|kb\/import|attachments|documents|previews|connect)(\/|$)/,
    /^\/api\/runs\/[^/]+\/(pull-request|perf\/issues|resume)$/, /^\/api\/start\/(repos|folder)$/,
    /^\/api\/runs\/[^/]+\/steps\/[^/]+\/retry-now$/,
    /^\/api\/kb\/[^/]+\/from$/, /^\/api\/shares\/[^/]+\/checks\/proposed$/, /^\/api\/workers(\/[^/]+\/(start|models))?$/, /^\/api\/peers\/upgrade$/,
  ];
  return slow.some((re) => re.test(route)) ? 10 * 60 * 1000 : 15000;
}

/** fetch can't tell a request still queued in the browser from one the agent is working on
 * (#3496). Report only what the page waited for and how long. */
function requestTimeoutMessage(path, limit) {
  const route = path.split("?")[0];
  const what = route === "/api/factory/drafts" ? "The draft"
    : /^\/api\/factory\/agents\/[^/]+\/evaluations$/.test(route) ? "The evaluation request"
      : /^\/api\/factory\/agents\/[^/]+\/improvements$/.test(route) ? "The improvement request"
        : "The request";
  const wait = limit % 60000 === 0 ? `${limit / 60000} minutes` : `${limit / 1000} seconds`;
  return `${what} took longer than ${wait}. Check the result before trying again.`;
}

/** fetch(path, options) for a request a button waits on (#2020): past `limit` (in ms; 0 for
 * none) it is cancelled, so the browser never sends it later, and reports what waited and for
 * how long. A factory job may already be running independently of the request, so the report
 * never blames a connection (#3496), and its error is marked `late`. One no answer came back to
 * fails with UNREACHABLE, marked `unanswered`, as the agent may have got it before the
 * connection dropped; and one the page cancelled (options.signal) stays cancelled. */
async function limitedFetch(path, options = {}, limit = requestLimit(path)) {
  const { signal, ...rest } = options;
  const controller = new AbortController();
  const cancel = () => controller.abort();
  signal?.addEventListener("abort", cancel, { once: true });
  if (signal?.aborted) cancel();
  let late = false;
  const timer = limit ? setTimeout(() => { late = true; controller.abort(); }, limit) : null;
  try {
    return await fetch(path, { ...rest, signal: controller.signal });
  } catch (err) {
    if (late) throw Object.assign(new Error(requestTimeoutMessage(path, limit)), { late: true });
    if (err?.name === "AbortError") throw err;
    throw Object.assign(new Error(UNREACHABLE), { unanswered: true });
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", cancel);
  }
}

/** The page's load under way, if any (#3182): from the first read of a load (startSession, or
 * the stream opening again with the page's state behind) until its state read settles. While it
 * lasts, the GETs that read the same path share one read (api, readKept), so each endpoint is
 * read once per load however many parts of the page ask for it. `reads` holds the reads begun,
 * by path. */
function currentLoad() {
  return currentLoad.load ?? null;
}

/** Begins a load (see currentLoad): the reads made from now on share theirs until endLoad. */
function beginLoad() {
  currentLoad.load = { reads: new Map() };
  return currentLoad.load;
}

/** Ends `load`, if it is still the load under way: later reads go out again. */
function endLoad(load) {
  if (currentLoad.load === load) currentLoad.load = null;
}

/** Something changed while a load is under way (the page sent a change, or an event said one
 * happened): reads from now on go out again rather than share one begun before it. */
function loadChanged() {
  if (currentLoad.load) currentLoad.load.reads = new Map();
}

/** The read of `key` in `load`: the one begun, else `start()`'s. A read that failed stays shared
 * too: the parts that ask for it in the same load get its error, and the next load reads again. */
function loadRead(load, key, start) {
  let read = load.reads.get(key);
  if (!read) {
    read = start();
    load.reads.set(key, read);
  }
  return read;
}

/** A copy of a shared answer, so no part of the page changes what another reads. */
function loadCopy(answer) {
  if (answer === null || typeof answer !== "object") return answer;
  return typeof structuredClone === "function" ? structuredClone(answer) : JSON.parse(JSON.stringify(answer));
}

/** What `read` resolves to, or {} once `limit` ms pass without it. */
async function readWithin(read, limit) {
  let timer = null;
  const stalled = new Promise((resolve) => { timer = setTimeout(() => resolve({}), limit); });
  try {
    return await Promise.race([read, stalled]);
  } finally {
    clearTimeout(timer);
  }
}

async function api(path, options = {}) {
  await signIn;
  // Once the session has ended nothing more goes out: the agent refuses the token.
  if (authLost) throw new Error(SESSION_ENDED);
  if (!token) throw new Error("Open the agent's link to sign in.");
  // `answered`, when given, gets the answer's status and ETag (#3181); a read sent with
  // If-None-Match that the agent answers 304, nothing changed, resolves null.
  // `bodyLimit`, when given, is how long (in ms) the answer's body may take once its status
  // came (#4431): one that stalls longer reads as empty, as one cut short does.
  const { answered, bodyLimit, ...sent } = options;
  // Only a change, which a button sends, has a limit (#2020). The page's own reads, such as
  // /api/state, wait as long as a busy agent takes to answer them, as they always did.
  const read = (sent.method ?? "GET").toUpperCase() === "GET";
  if (!read) loadChanged();
  // While the page loads, the parts that read the same path share one read (#3182): each gets
  // its own copy of the answer.
  const load = read && !answered && Object.keys(sent).every((key) => key === "cache") ? currentLoad() : null;
  if (load) return loadCopy(await loadRead(load, path, () => api(path, { ...sent, answered: {} })));
  // A form with a file (FormData) names its own type, with the boundary the browser gives it.
  const form = typeof FormData === "function" && sent.body instanceof FormData;
  const res = await limitedFetch(path, {
    ...sent,
    headers: {
      ...(form ? {} : { "Content-Type": "application/json" }), Authorization: `Bearer ${token}`, ...(sent.headers || {}),
    },
  }, read ? 0 : requestLimit(path));
  if (answered) {
    answered.status = res.status;
    answered.etag = res.headers?.get?.("ETag") ?? null;
  }
  if (res.status === 401) {
    showAuthError();
    throw new Error(SESSION_ENDED);
  }
  if (res.status === 304) return null;
  const reading = res.json().catch(() => ({}));
  const body = await (bodyLimit ? readWithin(reading, bodyLimit) : reading);
  if (!res.ok) {
    const err = new Error(body.error || `${res.status} ${res.statusText}`);
    err.body = body;
    err.status = res.status;
    throw err;
  }
  return body;
}

/** The collections the page keeps a copy of (#3181), by the path each is read from: what the
 * agent answered last (`answer`), its `version` and `etag`, the collection's `name` (null for
 * an answer that names none), and `reread`, which reads it again when the agent says it
 * changed. `wanted` is the newest version an event told of. */
function keptReads() {
  keptReads.all ??= new Map();
  return keptReads.all;
}

/** Whether GET `answer` is one the agent versions (#3181): it names its `collection` and its
 * `version`, a number that only grows. */
function keptVersioned(answer) {
  return typeof answer?.collection === "string" && Number.isSafeInteger(answer?.version);
}

/** A versioned `answer` without the fields every versioned answer has, so what is left is the
 * endpoint's own (its counts, say). */
function keptOwn(answer) {
  const own = { ...answer };
  for (const field of ["collection", "version", "since", "full", "items", "added", "changed", "removed"]) delete own[field];
  return own;
}

/** List `listed` with `delta`'s items merged in by id (#3181): its `removed` ids gone, each of
 * its `changed` and `added` items in place of the one with its id, or else at the end. Sorted
 * by `order`, if given. A new list: `listed` doesn't change. */
function keptMerge(listed, delta, order = null) {
  const items = (xs) => (Array.isArray(xs) ? xs : []);
  const byId = new Map(items(listed).map((item) => [item?.id, item]));
  for (const id of items(delta?.removed)) byId.delete(id !== null && typeof id === "object" ? id.id : id);
  for (const item of [...items(delta?.changed), ...items(delta?.added)]) byId.set(item?.id, item);
  const merged = [...byId.values()];
  return order ? merged.sort(order) : merged;
}

/** What a read of kept collection `entry` resolves: a copy of its answer, so the page's own
 * changes to it don't change the copy kept, made by `normalize` if given. */
function keptAnswer(entry, normalize) {
  const answer = entry.answer;
  const copy = answer && typeof answer === "object" && !Array.isArray(answer) ? { ...answer } : answer;
  return normalize ? normalize(copy) : copy;
}

/** Reads the collection at `path` (#3181), and keeps a copy so the next read asks only for what
 * changed: GET path?since=<version> once the agent versions it (its answer names its
 * `collection` and `version`) and it is a list (`list`, the field its items are in), and always
 * If-None-Match with the ETag of the answer kept. A 304 is nothing changed: it resolves the copy
 * kept. A delta ({ full: false, added, changed, removed }) is merged into the copy's list by id
 * (keptMerge, in `order` if given), as is each of the answer's other `lists` that comes as a
 * delta of its own ({ added, changed, removed }, the queue's reactions); a full answer
 * ({ full: true, items }) replaces it, made by `whole` if given, and one older than the copy is
 * left out, as is a delta from a version the copy is no longer at (two reads at once): then what
 * changed since the copy's is read. An answer with no version is kept as it is, and read whole
 * next time. `normalize`, if given, makes what resolves (the copy keeps the agent's), and
 * `reread` reads it again when a collection event says it changed (onCollectionEvent). `streamed`:
 * the stream's own events keep what it shows current, so rereadUnversioned leaves it out. */
async function readKept(path, options = {}) {
  const load = currentLoad();
  if (!load) return readKeptNow(path, options);
  // In a load (#3182), the parts that read the same collection share one read.
  await loadRead(load, `kept ${path}`, () => readKeptNow(path, options));
  const entry = keptReads().get(path);
  if (entry && options.reread) entry.reread = options.reread;
  return keptLatest(path, options.normalize ?? null);
}

/** readKept's read, which no load shares. */
async function readKeptNow(path, { list = null, order = null, lists = [], whole = null, normalize = null, reread = null, streamed = false, cache } = {}) {
  const all = keptReads();
  const entry = all.get(path) ?? { answer: null, version: null, etag: null, name: null, reread: null, wanted: null };
  if (reread) entry.reread = reread;
  entry.streamed = streamed;
  all.set(path, entry);
  const kept = entry.answer !== null;
  const since = kept && list && entry.version !== null;
  // The version the delta asked for is of: another read may move the copy on meanwhile.
  const asked = since ? entry.version : null;
  const ask = since ? `${path}${path.includes("?") ? "&" : "?"}since=${encodeURIComponent(entry.version)}` : path;
  const answered = {};
  const options = { answered };
  if (cache) options.cache = cache;
  // Set by the page, If-None-Match makes the browser leave its cache out: the 304 comes here.
  if (kept && entry.etag) Object.assign(options, { cache: "no-store", headers: { "If-None-Match": entry.etag } });
  let answer = await api(ask, options);
  if (answer === null || answered.status === 304) {
    if (kept) return keptAnswer(entry, normalize);
    answer = await api(path);
  }
  const etag = answered.status === 200 || answered.status === undefined ? answered.etag ?? null : null;
  if (!keptVersioned(answer)) {
    Object.assign(entry, { answer, version: null, etag, name: null });
    return keptAnswer(entry, normalize);
  }
  // An answer older than the copy (two reads at once, a copy kept or not when they began)
  // changes nothing.
  if (entry.version !== null && answer.version < entry.version) return keptCaughtUp(entry, normalize);
  if (!list) {
    Object.assign(entry, { answer, version: answer.version, etag, name: answer.collection });
    return keptCaughtUp(entry, normalize);
  }
  const own = keptOwn(answer);
  const delta = answer.full === false && kept && since;
  // A delta from a version the copy is no longer at (another read moved it on) can't be merged
  // into it: the copy is as new, or what changed since its version is read.
  if (delta && entry.version !== asked) {
    if (entry.version !== null && answer.version <= entry.version) return keptCaughtUp(entry, normalize);
    return readKeptNow(path, { list, order, lists, whole, normalize, reread, streamed, cache });
  }
  let merged;
  if (delta) {
    merged = { ...entry.answer, ...own, [list]: keptMerge(entry.answer[list], answer, order) };
    for (const field of lists) {
      const part = own[field];
      if (part && typeof part === "object" && !Array.isArray(part)) merged[field] = keptMerge(entry.answer[field], part);
    }
  } else {
    const items = Array.isArray(answer.items) ? answer.items : Array.isArray(own[list]) ? own[list] : [];
    merged = { ...own, [list]: [...items] };
    if (whole) merged = whole(merged);
  }
  Object.assign(entry, { answer: merged, version: answer.version, etag, name: answer.collection });
  return keptCaughtUp(entry, normalize);
}

/** What the page keeps of the collection read at `path` now, as a read of it resolves it, or
 * null before a read of it answered (#3181): a read that waited for others shows this, which a
 * read that ended meanwhile may have made newer than its own answer. */
function keptLatest(path, normalize = null) {
  const entry = keptReads().get(path);
  return entry && entry.answer !== null ? keptAnswer(entry, normalize) : null;
}

/** Adds `items`, a later page of the paged collection kept at `path` (#3182), to its copy's
 * `list` by id (keptMerge, in `order` if given), so the changes since its version, which are of
 * the whole list, keep applying to every page read: what the copy keeps now, or null when it
 * keeps none. */
function keptAppend(path, list, items, order = null) {
  const entry = keptReads().get(path);
  if (!entry || entry.answer === null) return null;
  entry.answer = { ...entry.answer, [list]: keptMerge(entry.answer[list], { added: items }, order) };
  return keptAnswer(entry);
}

/** Reads `ask`, a later page of the paged collection kept at `path` (#3182), for keptAppend:
 * a page older than the copy (its `version` below the copy's), read before a change the copy
 * already has, may hold rows changed or removed since, which no later change mends, so it is
 * read again, at most `tries` times in all. */
async function keptPage(path, ask, tries = 3) {
  for (let i = 1; ; i += 1) {
    // Read again, it isn't shared with a read begun before (api).
    const page = await api(ask, i > 1 ? { answered: {} } : {});
    const entry = keptReads().get(path);
    const stale = entry && entry.version !== null && Number.isFinite(page?.version) && page.version < entry.version;
    if (!stale) return page;
    if (i >= tries) throw new Error("the list kept changing while its next page was read; try again");
  }
}

/** Drops the copy kept of the collection at `path` (#3182): a page of a search or a filter no
 * longer shown, which no event reads again. */
function keptForget(path) {
  keptReads().delete(path);
}

/** The newest version an event told of, by collection (#3181), whether or not the page kept a
 * copy of it then. */
function keptHeard() {
  keptHeard.all ??= new Map();
  return keptHeard.all;
}

/** keptAnswer, once `entry` is read again if an event told of a newer version of its collection
 * than its read answered (#3181): an event that came while its first read ran, before the page
 * knew which collection the read was of, so onCollectionEvent couldn't match it. Once for each
 * version heard, so an agent whose versions went back isn't read again and again. */
function keptCaughtUp(entry, normalize) {
  const heard = keptHeard().get(entry.name);
  if (entry.reread && heard !== undefined && entry.version !== null && heard > entry.version && heard > (entry.chased ?? -Infinity)) {
    entry.chased = heard;
    entry.wanted = Math.max(entry.wanted ?? heard, heard);
    rereadKept(entry.reread);
  }
  return keptAnswer(entry, normalize);
}

/** A `collection` event (#3181), { collection, version, changes }: each kept copy of that
 * collection older than `version` is read again, with since, once at a time. */
function onCollectionEvent(msg) {
  if (typeof msg?.collection !== "string") return;
  const version = Number.isSafeInteger(msg.version) ? msg.version : null;
  // A read that runs now may answer from before it: keptCaughtUp reads that one again.
  if (version !== null) keptHeard().set(msg.collection, Math.max(keptHeard().get(msg.collection) ?? version, version));
  const due = new Set();
  for (const entry of keptReads().values()) {
    if (entry.name !== msg.collection || !entry.reread) continue;
    if (version !== null && entry.version !== null && version <= entry.version) continue;
    if (version !== null) entry.wanted = Math.max(entry.wanted ?? version, version);
    due.add(entry.reread);
  }
  for (const reread of due) rereadKept(reread);
}

/** Runs `reread`, one at a time (#3181): a call while it runs runs it once more afterwards, if
 * a copy it reads is still older than an event said, so a change made during a read isn't
 * missed. A read that fails, or that a loader caught the failure of, leaving a copy older than
 * an event said, is tried again a few times, each after twice as long, not again and again: then
 * the next event, or the stream's next open, reads it again. */
function rereadKept(reread) {
  // How often a read is tried again, and after how long at first and at most.
  const retries = 6;
  const retryMs = 1000;
  const retryMaxMs = 30000;
  rereadKept.running ??= new Map();
  const running = rereadKept.running.get(reread);
  if (running) {
    running.again = true;
    return running.done;
  }
  const behind = () => [...keptReads().values()].some((e) => e.reread === reread && e.wanted !== null && (e.version === null || e.version < e.wanted));
  const run = { again: false, done: null };
  rereadKept.running.set(reread, run);
  run.done = (async () => {
    try {
      for (let tries = 0; ; tries += 1) {
        do {
          run.again = false;
          try {
            await reread();
          } catch {
            // Tried again below while a copy it reads is behind.
          }
        } while (run.again && behind());
        // A read put off while its list is hidden (#3182) runs once the list shows: no retry.
        const putOff = [...listReads().values()].some((due) => due.read === reread);
        if (putOff || tries >= retries || !behind() || authLost) break;
        await new Promise((resolve) => setTimeout(resolve, Math.min(retryMs * 2 ** tries, retryMaxMs)));
      }
    } finally {
      rereadKept.running.delete(reread);
    }
  })();
  return run.done;
}

/** Reads again the kept copies whose answer named no collection (#3181): no event says when
 * those change, so the page's slow refresh reads them, as it reads slow panels. Not the page's
 * state (`streamed`), whose reread is a whole load. */
function rereadUnversioned() {
  const due = new Set();
  for (const entry of keptReads().values()) if (entry.reread && entry.name === null && !entry.streamed) due.add(entry.reread);
  return Promise.all([...due].map(rereadKept));
}

/** Whether `err` is the agent's refusal of new work while it restarts in a moment to finish
 * its upgrade (#1800): not a failure; it can be asked again once the agent is back. */
function isRestarting(err) {
  return err?.status === 503 && err.body?.restarting === true;
}

/** Shows `err` in form error `node`, in the agent's words: a refusal because the agent is
 * restarting (see isRestarting) shows as a notice, not as a failure. */
function showRequestError(node, err) {
  if (isRestarting(err)) node.replaceChildren(el("span", { class: "restarting-notice", text: err.message }));
  else node.textContent = err.message;
}

/// Sends a change with `send(confirm)`. If it would let another person's peer act with your
/// accounts, the agent answers 409 with what each would get (`confirm`): the page asks, in
/// those words, and sends it again confirmed. Resolves null when the owner says no.
async function confirmAsYou(send) {
  try {
    return await send(false);
  } catch (err) {
    const sentences = err.status === 409 && Array.isArray(err.body?.confirm) ? err.body.confirm : null;
    if (!sentences) throw err;
    const ok = await confirmDialog({
      title: "Let another person's peer act as you?",
      body: `${sentences.join(". ")}. Its tasks act with your sign-ins, which that person's own account might not reach. Each use is audited with their account.`,
      confirm: "Let it act as me",
      irreversible: true,
    });
    return ok ? send(true) : null;
  }
}

// ---------- state ----------
const state = { me: null, peers: [], trusted: [], ignored: [], feed: [], tasks: [], runs: [], mode: "chat", playbook: null, peerNames: {} };

/** The SVG element `tag`, with `attrs` and `children` (SVG lives in its own namespace). */
function svgNode(tag, attrs = {}, ...children) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, value);
  node.append(...children);
  return node;
}
/** Whether the agent with endpoint id `id` is a digital worker or not, as far as this page
 * knows: this agent, a connected peer, or one of this agent's own digital workers. */
function agentKind(id) {
  if (!id) return "agent";
  const workers = typeof workerState === "undefined" ? null : workerState;
  if (id === state.me?.id) return workers?.owner ? "worker" : "agent";
  const peer = state.peers?.find((p) => p.id === id);
  if (peer) return peer.owner ? "worker" : "agent";
  return workers?.list?.some((w) => w.id === id) ? "worker" : "agent";
}
/** The words of an avatar of `kind` (#1816), its tooltip and what screen readers read: none
 * for your own peers ("agent") and machines, which have no corner mark. */
function kindWords(kind) {
  return {
    boss: "boss", other: "another person's peer", worker: "digital worker", factory: "custom agent", squad: "squad",
  }[kind] ?? null;
}
/** What the agent with endpoint id `id` is, for its avatar (#1816): its `kind`, which gives its
 * shape and corner mark, and that kind in words (`text`). Only from what this agent knows,
 * never from a name a peer gives itself:
 * - the boss: this agent, when it isn't a digital worker and has digital workers of its own or
 *   a connected peer that lets it control or upgrade it; or a peer this agent names its boss:
 *   its owner's agent (a digital worker's), or one its allowlist lets control or upgrade it;
 * - another person's peer: one the allowlist marks so, or that isn't the owner's own by the one
 *   rule (#1325), named by the GitHub account it proved, else the one typed for it;
 * - a digital worker: this agent, as its own profile says; a connected peer that names its
 *   owner; or one of this agent's own;
 * - else one of your own: a plain circle, with no words. */
function agentMark(id) {
  const me = state.me;
  const workers = typeof workerState === "undefined" ? null : workerState;
  const plain = { kind: "agent", text: null };
  const boss = { kind: "boss", text: kindWords("boss") };
  const worker = (owner) => ({ kind: "worker", text: owner ? `digital worker of ${owner}` : kindWords("worker") });
  if (!id) return plain;
  if (id === me?.id) {
    if (me.boss || workers?.owner) return worker(workers?.owner ?? state.trusted?.find((t) => t.id === me.boss)?.name);
    const bossing = (workers?.list?.length ?? 0) > 0 || (state.peers ?? []).some((p) => p.can_control || p.can_upgrade);
    return bossing ? boss : plain;
  }
  const entry = state.trusted?.find((t) => t.id === id);
  if (id === me?.boss || entry?.can_control || entry?.can_upgrade) return boss;
  if (entry?.other_person || entry?.own_peer === false) {
    const typed = String(entry.github ?? "").trim().replace(/^@/, "").split("/").pop();
    const account = entry.proven?.login || typed;
    return { kind: "other", text: account ? `${account}'s peer` : kindWords("other") };
  }
  const peer = state.peers?.find((p) => p.id === id);
  if (peer) return peer.owner ? worker(peer.owner) : plain;
  return workers?.list?.some((w) => w.id === id) ? worker(workers.profile) : plain;
}
/** The picture of an agent (`id`, its endpoint id), or of a squad, factory agent or machine
 * (`key`): drawn from its key (ui/avatars.js), with its presence when `online` is given. Its
 * `kind` gives its shape: agents are circles, digital workers and factory agents hexagons,
 * squads rounded squares, machines screens. A corner badge marks the boss (a crown), another
 * person's peer (a person), a digital worker (a robot), a custom agent (a spark) and a squad (a
 * group); your own peers have none (#1816). Left out, the kind is agentMark's for `id`. The
 * picture is decorative: the kind's words (`text`) are its tooltip (`title` replaces it) and
 * what screen readers read, and the name is always beside it. */
function avatar({ id, key = id, kind, text, title }, online, size) {
  const mark = kind ? { kind, text: text === undefined ? kindWords(kind) : text } : agentMark(id);
  const design = avatars.design(key ?? "");
  // The 18 px small avatar leaves the badge out, where it wouldn't be legible: its words keep it.
  const badge = size === "small" ? null : avatars.marks[mark.kind];
  const node = el("span", {
    class: size ? `avatar ${size}` : "avatar", "data-kind": mark.kind,
    "aria-hidden": mark.text ? null : "true", title: title ?? mark.text,
  },
    el("span", { class: "avatar-face", "aria-hidden": mark.text ? "true" : null },
      svgNode("svg", { viewBox: "0 0 8 8" }, svgNode("path", { d: avatars.glyph(design.cells) }))),
    badge ? el("span", { class: "avatar-mark", "aria-hidden": "true" },
      svgNode("svg", { viewBox: "0 0 12 12" }, svgNode("path", { d: badge, "fill-rule": "evenodd" }))) : null,
    mark.text ? el("span", { class: "visually-hidden", text: mark.text }) : null,
    online === undefined ? null : el("span", { class: `presence${online ? " on" : ""}` }));
  // CSSOM, not a style attribute: the page's CSP forbids inline style attributes.
  for (const [n, [hue, light]] of [["1", design.from], ["2", design.to]]) {
    node.style.setProperty(`--h${n}`, String(hue));
    node.style.setProperty(`--l${n}`, `${light}%`);
  }
  return node;
}
/** The mark of the machine with id `id` (#1816), beside an agent's name: drawn from the id its
 * agent reports, as avatars are from keys, so the agents on one machine show the same mark and
 * no name changes it. Its tooltip names the machine, then `more`. Decorative where the words
 * beside it say who shares the machine; `spoken` where none do (the header), so screen readers
 * read its tooltip's words. None without an id. */
function machineMark(id, more, spoken = false) {
  if (typeof id !== "string" || !id) return null;
  const words = [`Machine ${id.slice(0, 8)}`, more].filter(Boolean).join(" · ");
  return avatar({ key: `machine:${id}`, kind: "machine", title: words, text: spoken ? words : null });
}
/** Who else reports machine `machine` (#1816) than the agent with endpoint id `id`: this agent,
 * by its own record, then the connected peers, each by the name the page shows it by (#1890), as
 * "same machine as boss (this agent), worker1"; null when none does. */
function sameMachineAs(machine, id) {
  if (!machine) return null;
  const names = (state.peers ?? []).filter((p) => p.id !== id && p.machine?.id === machine).map((p) => peerShown(p.name));
  if (state.me?.machine === machine && state.me.id !== id) names.unshift(`${state.me.name} (this agent)`);
  return names.length ? `same machine as ${names.join(", ")}` : null;
}
/** The name the page shows peer `name` (its real name, as the allowlist has it) by (#1890): the
 * shown-as name you gave it with Rename…, else its real name. Only this page shows it: plan
 * text, the allowlist and the peer itself keep the real name. */
function peerShown(name) {
  const names = typeof state === "object" && state ? state.peerNames : null;
  const shown = names?.[name];
  return typeof shown === "string" && shown ? shown : name;
}
/** What says peer `name`'s real name where the page shows it by its shown-as name (#1890): its
 * tooltip and its accessible description; none while it is shown by its real name. */
function peerRealName(name) {
  if (peerShown(name) === name) return {};
  const said = `Real name: ${name}`;
  return { title: said, "aria-description": said };
}
/** Peer `name` (its real name) as the page names it (#1890): its shown-as name, with its real
 * name in its tooltip and accessible description, or its real name. `attrs` are the span's own
 * (a `title` it has while shown by its real name). */
function peerNameNode(name, attrs = {}) {
  return el("span", { ...attrs, ...peerRealName(name), text: peerShown(name) });
}
/** Where a task or step goes (`peer:folder`, `@peer`, `#squad`) as the page names it (#1890),
 * between words `before` and `after`, as wholeWords parts: a peer shown by its shown-as name has
 * its real name as peerNameNode says it. */
function peerTargetParts(target, before = "", after = "") {
  const text = String(target ?? "");
  const [head, at, who, folder = ""] = /^(@?)([^:#@\s][^:\s]*)(:\S*)?/.exec(text) ?? [];
  if (!who || peerShown(who) === who) return wholeWords(`${before}${text}${after}`);
  return [...wholeWords(before), el("span", { class: "whole-word", ...peerRealName(who), text: `${at}${peerShown(who)}${folder}` }),
    ...wholeWords(`${text.slice(head.length)}${after}`)];
}
/** Where a task or step goes, `target`, as text naming its peer as the page does (#1890). */
function peerTargetText(target) {
  const text = String(target ?? "");
  const [head, at, who, folder = ""] = /^(@?)([^:#@\s][^:\s]*)(:\S*)?/.exec(text) ?? [];
  return who ? `${at}${peerShown(who)}${folder}${text.slice(head.length)}` : text;
}
let shownFavicon = null;
/** This agent's avatar beside its name with its machine's mark after it, and its avatar as the
 * tab's icon, with its kind's mark: tabs of different agents (a boss, its workers, a devbox)
 * stand apart. */
function renderMeAvatar() {
  const me = state.me;
  if (!me?.id) return;
  const mark = agentMark(me.id);
  $("#me-avatar").replaceChildren(avatar({ id: me.id, ...mark }));
  const machine = machineMark(me.machine, sameMachineAs(me.machine, me.id), true);
  $("#me-machine").replaceChildren(...(machine ? [machine] : []));
  $("#me-machine").hidden = !machine;
  if (shownFavicon === `${mark.kind} ${me.id}`) return;
  shownFavicon = `${mark.kind} ${me.id}`;
  const design = avatars.design(me.id);
  const color = ([hue, light]) => `hsl(${hue} 70% ${light}%)`;
  const glyph = avatars.marks[mark.kind];
  // The light theme's colors of the marks: an icon has no theme.
  const glyphColor = { boss: "#9a5b00", other: "#0e7490", worker: "#4f46e5", factory: "#4f46e5", squad: "#586070" };
  const icon = svgNode("svg", { xmlns: "http://www.w3.org/2000/svg", viewBox: "0 0 8 8" },
    svgNode("defs", {}, svgNode("linearGradient", { id: "g", x2: "1", y2: "1" },
      svgNode("stop", { offset: "0", "stop-color": color(design.from) }),
      svgNode("stop", { offset: "1", "stop-color": color(design.to) }))),
    mark.kind === "worker"
      ? svgNode("polygon", { points: "4,0 7.46,2 7.46,6 4,8 0.54,6 0.54,2", fill: "url(#g)" })
      : svgNode("circle", { cx: "4", cy: "4", r: "4", fill: "url(#g)" }),
    svgNode("path", { d: avatars.glyph(design.cells), fill: "#fff" }),
    // Its kind's mark in the corner, on white with a dark edge: legible on light and dark tab strips.
    ...(glyph ? [
      svgNode("circle", { cx: "5.85", cy: "2.15", r: "2", fill: "#fff", stroke: "#15181e", "stroke-width": "0.3" }),
      svgNode("svg", { x: "4.3", y: "0.6", width: "3.1", height: "3.1", viewBox: "0 0 12 12" },
        svgNode("path", { d: glyph, fill: glyphColor[mark.kind], "fill-rule": "evenodd" })),
    ] : []));
  $("#favicon").href = `data:image/svg+xml,${encodeURIComponent(new XMLSerializer().serializeToString(icon))}`;
}
function providerLabel(p) {
  return { copilot: "Copilot", claude: "Claude", codex: "Codex" }[p] || p;
}
function clock(ms) {
  const d = new Date(ms);
  // A time not known yet (a request's summary has no triage time) says so, as
  // toLocaleTimeString does, where the formatter throws.
  if (Number.isNaN(d.getTime())) return d.toLocaleTimeString();
  // One formatter for every time: making one per call costs more than drawing a card (#3184).
  clock.format ??= new Intl.DateTimeFormat([], { hour: "2-digit", minute: "2-digit" });
  return clock.format.format(d);
}
const dayWords = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" });
/** When something happened: its time, with its day unless it is today ("Yesterday, 9:25 PM",
 * "Nov 18, 9:25 PM"). Times to come use when(). */
function stamp(ms) {
  const d = new Date(ms);
  const now = new Date();
  const days = Math.round((new Date(now.getFullYear(), now.getMonth(), now.getDate())
    - new Date(d.getFullYear(), d.getMonth(), d.getDate())) / 86_400_000);
  if (days === 0) return clock(ms);
  if (Math.abs(days) === 1) {
    const word = dayWords.format(-days, "day");
    return `${word.charAt(0).toLocaleUpperCase()}${word.slice(1)}, ${clock(ms)}`;
  }
  const date = d.toLocaleDateString([], {
    month: "short", day: "numeric", ...(d.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  });
  return `${date}, ${clock(ms)}`;
}
/** The day stamp() says its times from: what a row kept as drawn depends on, as its times say
 * "Yesterday" once the day changes (#3184). */
function stampDay() {
  return new Date(Date.now()).toDateString();
}
function duration(ms) {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}
// "2 done, 1 failed": the counts that aren't zero, named.
function counts(pairs) {
  return pairs.filter(([n]) => n).map(([n, what]) => `${n} ${what}`).join(", ");
}

function toast(text, kind = "") {
  const node = el("div", { class: `toast ${kind}`, role: kind === "error" ? "alert" : "status", text });
  $("#toasts").append(node);
  setTimeout(() => node.remove(), kind === "error" ? 6000 : 2600);
}
async function copy(text, what) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`${what} copied`);
  } catch {
    toast(`Could not copy ${what.toLowerCase()}`, "error");
  }
}

// A UX prototype or a review pack opens in a new tab. The server sandboxes it
// (opaque origin, no network), and the tab is cut off from this page before it loads.
async function openPreview(body, button) {
  if (buttonBusy(button)) return;
  const tab = window.open("", "_blank");
  if (tab) tab.opener = null;
  const restore = button ? markBusy(button) : () => {};
  try {
    const { url } = await api("/api/previews", { method: "POST", body: JSON.stringify(body) });
    if (tab) tab.location.replace(url);
    else window.open(url, "_blank", "noopener");
  } catch (err) {
    tab?.close();
    toast(err.message, "error");
  } finally {
    restore();
  }
}

function previewLink(href, label = "Open prototype") {
  return el("a", { class: "btn small", href, target: "_blank", rel: "noopener noreferrer" }, label);
}

/// Button text for a preview: "prototype" or "review pack".
function previewText(label) {
  return label === "review pack" ? "Open review pack" : "Open prototype";
}

