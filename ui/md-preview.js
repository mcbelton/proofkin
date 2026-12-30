// Edit / Preview for the text boxes whose text is shown as Markdown (the chat composer, a
// sign-off's note, the skill and topic editors and the plan editor's Describe tab): Edit | Preview,
// two options at the box's top left (one radio group, the current one checked), shows its
// text as it will look, rendered by renderMarkdown (ui/markdown.js) the same way as where it
// is shown later, and back. Ctrl+Shift+P switches while the box, its preview or the switch
// has the focus; switching keeps the text, the cursor and the scroll position. A short hint
// under the box says what it takes: Markdown, @ and # where they suggest, Ctrl+Shift+P.
// The rest of the Markdown toolbar comes with it, as keys in the box: Ctrl+B and Ctrl+I wrap
// the selection in ** and * (or unwrap it), Ctrl+K makes it a link, and pasting a web
// address over selected text makes that text a link to it; each edit is the browser's own,
// so its undo takes it back.
// Loaded after markdown.js, before app.js.
"use strict";

/// How each kind of text is shown, one way for the page and the previews alike. `refs` is
/// what renderMarkdown takes with it.
const markdownShown = {
  // A chat message, in its bubble in the feed: what it links (`refs`, as renderMarkdown takes
  // them) is the page's, its peers' @names and its tracker's issues, and its line breaks show.
  chat: (text, refs) => mdEl("div", { class: "bubble" }, renderMarkdown(text, { ...refs, breaks: true })),
  // A sign-off's note, as the audit log shows it ("What the model said").
  note: (text, refs) => mdEl("div", { class: "md" }, renderMarkdown(text, refs)),
  // A skill, as View skill shows it: without its front matter.
  skill: (text, refs) => renderMarkdown(text.replace(/^---[\s\S]*?\n---\n/, ""), refs),
  // A knowledge topic, as Knowledge shows it: without the mark of where it came from.
  topic: (text, refs) => renderMarkdown(text.replace(/^<!--.*-->\n/, ""), refs),
  // A task's text, as its card shows it.
  task: (text, refs) => mdEl("div", { class: "task-prompt" }, renderMarkdown(text, refs)),
};

const mdPreview = (() => {
  const SHORTCUT = "Control+Shift+P";
  const EMPTY = "Nothing to preview yet: write something first.";
  const DIAGRAMS = "Mermaid diagrams show as code here.";
  // What a preview needs around it to look as its text does where it is shown: a message
  // in its bubble in the feed, as the peers it goes to see it.
  const FRAMES = {
    chat: (node) => mdEl("div", { class: "msg" }, mdEl("div", { class: "msg-body" }, node)),
  };
  const boxes = new WeakMap();
  let made = 0;

  const switchKey = (e) => e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey && !e.isComposing
    && (e.code === "KeyP" || String(e.key).toLowerCase() === "p");

  function draw(c) {
    const text = c.input.value;
    if (!text.trim()) {
      c.preview.replaceChildren(mdEl("p", { class: "muted small md-preview-empty", text: EMPTY }));
      return;
    }
    const frame = FRAMES[c.shown] ?? ((node) => node);
    // The renderer names each code block's language, so only a real Mermaid block gets the note.
    let diagrams = false;
    const fence = (lang) => {
      if (lang.toLowerCase() === "mermaid") diagrams = true;
      return null;
    };
    const shown = [frame(markdownShown[c.shown](text, { ...c.refs?.(), fence }))];
    if (diagrams) shown.unshift(mdEl("p", { class: "muted small md-preview-note", text: DIAGRAMS }));
    c.preview.replaceChildren(...shown);
  }

  /// Shows the preview (`on`) or the text box, in the same place and size. The text box
  /// gets back its selection and scroll position as they were; the preview opens as far
  /// down as the box was. `focus` moves the focus to the one shown.
  function show(c, on, focus) {
    if (on === c.on) return;
    const { input, preview } = c;
    if (on) {
      c.caret = [input.selectionStart, input.selectionEnd, input.selectionDirection];
      c.scroll = [input.scrollTop, input.scrollLeft];
      const room = input.scrollHeight - input.clientHeight;
      const share = room > 0 ? input.scrollTop / room : 0;
      const height = input.offsetHeight;
      draw(c);
      preview.style.height = height > 0 ? `${height}px` : "";
      input.hidden = true;
      preview.hidden = false;
      c.on = true;
      preview.scrollTop = Math.round(share * Math.max(0, preview.scrollHeight - preview.clientHeight));
      if (focus) preview.focus({ preventScroll: true });
    } else {
      preview.hidden = true;
      input.hidden = false;
      c.on = false;
      if (focus) c.focusBox.call(input, { preventScroll: true });
      const [start, end, direction] = c.caret;
      input.setSelectionRange(start, end, direction ?? "none");
      [input.scrollTop, input.scrollLeft] = c.scroll;
    }
    checked(c);
  }

  /// The switch says which one shows: that option checked, and the one Tab reaches.
  function checked(c) {
    for (const [option, on] of [[c.writeOption, !c.on], [c.previewOption, c.on]]) {
      option.setAttribute("aria-checked", String(on));
      option.setAttribute("tabindex", on ? "0" : "-1");
    }
  }

  /// Ties hint `id` to box `input` (`on`) or unties it, keeping the box's other descriptions.
  function describe(input, id, on) {
    const ids = (input.getAttribute("aria-describedby") ?? "").split(/\s+/).filter((d) => d && d !== id);
    if (on) ids.push(id);
    if (ids.length) input.setAttribute("aria-describedby", ids.join(" "));
    else input.removeAttribute("aria-describedby");
  }

  /// What a box takes, under it: Markdown with an example of each mark, then @ and # where
  /// they suggest (`mentions`), then the preview's key.
  function hintParts(mentions, people = false) {
    const code = (text) => mdEl("code", { text });
    return [
      "Markdown works: ", code("**bold**"), ", ", code("*italic*"), ", ", code("[link](https://…)"), ", ", code("`code`"),
      ...(mentions ? [" · ", code("@"), people ? " mentions a peer or adds a person's address · " : " mentions a peer · ",
        code("#"), " links an issue"] : []),
      " · Ctrl+Shift+P previews",
    ];
  }

  // The textarea stays plain text for editing, copying and undo. Keep the picked chips
  // beside it in both Edit and Preview, only while their addresses are in the draft.
  function people(input, enabled, picked) {
    const c = boxes.get(input);
    if (!c) return;
    if (enabled !== Boolean(c.peopleEnabled)) {
      c.peopleEnabled = enabled;
      c.hint.replaceChildren(...hintParts(true, enabled));
    }
    if (!picked.length && !c.chips) return;
    if (!c.chips) {
      c.chips = mdEl("div", { class: "md-people small" });
      c.box.append(c.chips);
    }
    c.chips.hidden = !picked.length;
    c.chips.replaceChildren(...picked.map(({ name, address }) =>
      mdEl("span", { class: "mention md-person", title: address }, name,
        mdEl("span", { class: "visually-hidden", text: ` <${address}>` }))));
  }

  // ---------- the Markdown shortcuts ----------
  const KEYS = "Control+B Control+I Control+K";
  // A web address alone: what renderMarkdown links (http and https only).
  const ADDRESS = /^https?:\/\/[^\s()<>"]+$/;

  /// The letter of a Markdown shortcut pressed (b, i or k), else null: with Ctrl (Cmd on a
  /// Mac), without Shift or Alt, not while an input method composes. The letter is the one
  /// the key types; one that types no Latin letter (another script) counts by its place.
  function shortcutOf(e) {
    if (!(e.ctrlKey || e.metaKey) || (e.ctrlKey && e.metaKey) || e.shiftKey || e.altKey || e.isComposing) return null;
    const key = String(e.key ?? "");
    const code = String(e.code ?? "");
    const letter = /^[a-z]$/i.test(key) ? key.toLowerCase() : /^Key[A-Z]$/.test(code) ? code.slice(3).toLowerCase() : null;
    return ["b", "i", "k"].includes(letter) ? letter : null;
  }

  /// Replaces [from, to) of the box's text with `text` as the browser's own edit (so its
  /// undo takes it back), then selects [start, end).
  function edit(input, from, to, text, start, end) {
    const before = input.value;
    const want = before.slice(0, from) + text + before.slice(to);
    input.setSelectionRange(from, to);
    const edited = typeof document.execCommand === "function"
      && document.execCommand(text ? "insertText" : "delete", false, text);
    if (!edited || input.value !== want) {
      // Without the browser's editing: the text all the same, and the page hears of it.
      input.value = want;
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }
    input.setSelectionRange(start, end);
  }

  /// The selection without the spaces at its ends (a double click takes the one after a word).
  function selected(input) {
    const { value } = input;
    let [a, b] = [input.selectionStart, input.selectionEnd];
    while (a < b && /\s/.test(value[a])) a++;
    while (b > a && /\s/.test(value[b - 1])) b--;
    return [a, b, value.slice(a, b)];
  }

  // Whether a run of `n` stars is emphasis of `mark`: 1 italic, 2 bold, 3 both.
  const marks = (n, mark) => (mark.length === 2 ? n === 2 || n === 3 : n === 1 || n === 3);

  /// Ctrl+B (`mark` **) and Ctrl+I (*): wraps the selection in `mark`, or unwraps it when it
  /// is wrapped so already (the marks around it or at its ends); the words stay selected, so
  /// pressing it again takes it back. With nothing selected, the marks, the caret between.
  function emphasize(input, mark) {
    const { value } = input;
    const [a, b, text] = selected(input);
    const n = mark.length;
    const around = Math.min(/\**$/.exec(value.slice(0, a))[0].length, /^\**/.exec(value.slice(b))[0].length);
    const ends = Math.min(/^\**/.exec(text)[0].length, /\**$/.exec(text)[0].length);
    if (marks(around, mark)) edit(input, a - n, b + n, text, a - n, b - n);
    else if (text.length > 2 * n && /[^*]/.test(text) && marks(ends, mark)) edit(input, a, b, text.slice(n, -n), a, b - 2 * n);
    else edit(input, a, b, mark + text + mark, a + n, b + n);
  }

  /// Ctrl+K: makes the selection a link, [text](url) with url selected to type the address
  /// over; a selected address becomes [](address) and nothing selected [](url), the caret
  /// where the link's text goes. Text a link's text can't hold (a line break, ]) stays.
  function link(input) {
    const [a, b, text] = selected(input);
    if (/[\n\]]/.test(text)) return;
    if (!text || ADDRESS.test(text)) edit(input, a, b, `[](${text || "url"})`, a + 1, a + 1);
    else edit(input, a, b, `[${text}](url)`, a + text.length + 3, a + text.length + 6);
  }

  /// Pasting a web address over selected text makes the text a link to it, the caret after
  /// it; true if it did. Over an address, where a link's address goes, or over text a link
  /// can't hold, the paste is the browser's own.
  function pasteLink(input, e) {
    const pasted = String(e.clipboardData?.getData("text/plain") ?? "").trim();
    if (input.selectionStart === input.selectionEnd || !ADDRESS.test(pasted)) return false;
    const [a, b, text] = selected(input);
    if (!text || ADDRESS.test(text) || /[\n\]]/.test(text) || input.value.slice(0, a).endsWith("](")) return false;
    e.preventDefault();
    const made = `[${text}](${pasted})`;
    edit(input, a, b, made, a + made.length, a + made.length);
    return true;
  }

  /// The Markdown shortcuts of box `input`.
  function shortcuts(input) {
    const named = input.getAttribute("aria-keyshortcuts");
    input.setAttribute("aria-keyshortcuts", named ? `${named} ${KEYS}` : KEYS);
    input.addEventListener("keydown", (e) => {
      const letter = shortcutOf(e);
      if (!letter || input.readOnly || input.disabled) return;
      // The browser's own (bookmarks, page info, its search box) don't run.
      e.preventDefault();
      if (letter === "k") link(input);
      else emphasize(input, letter === "b" ? "**" : "*");
    });
    input.addEventListener("paste", (e) => {
      if (!input.readOnly && !input.disabled) pasteLink(input, e);
    });
  }

  /// Calls `after` whenever a script sets the box's text (input events come only from
  /// typing), so the preview never shows other text than the box holds.
  function watchValue(input, after) {
    let proto = input;
    let value = null;
    while (proto && !(value = Object.getOwnPropertyDescriptor(proto, "value"))) proto = Object.getPrototypeOf(proto);
    if (!value?.set) return;
    Object.defineProperty(input, "value", {
      configurable: true,
      enumerable: value.enumerable,
      get() {
        return value.get.call(this);
      },
      set(v) {
        value.set.call(this, v);
        after();
      },
    });
  }

  /// Adds the switch to text box `input`, whose text is shown as `shown` (a key of
  /// markdownShown); `name` says what the text is ("your message"); `refs`, when given, says
  /// what the text links where it is shown, as the page has it when the preview is drawn;
  /// `mentions` says that @ and # suggest in the box, for its hint; `aside`, when given, is a
  /// paragraph for the right end of the hint's line (a topic's size). The switch, the box, its
  /// preview and its hint go in a wrapper, in the box's place when it has one; returns them.
  function attach(input, { name, shown, refs, mentions = false, aside = null }) {
    if (boxes.has(input)) return boxes.get(input);
    if (!markdownShown[shown]) throw new Error(`no way to show ${shown} text`);
    if (!input.id) input.id = `md-box-${++made}`;
    const option = (label, controls, title) => mdEl("button", {
      type: "button", role: "radio", class: "md-switch-option", "aria-checked": "false", tabindex: "-1",
      "aria-controls": controls, "aria-keyshortcuts": SHORTCUT, title,
    }, label);
    const writeOption = option("Edit", input.id, "Edit the text (Ctrl+Shift+P switches)");
    const previewOption = option("Preview", `${input.id}-preview`, "Show the text as it will look (Ctrl+Shift+P switches)");
    const choice = mdEl("div", {
      class: "md-switch", role: "radiogroup", "aria-label": `Edit or preview ${name}`,
    }, writeOption, previewOption);
    const preview = mdEl("div", {
      id: `${input.id}-preview`, class: "md-preview", tabindex: "0", role: "region", "aria-label": `Preview of ${name}`,
    });
    preview.hidden = true;
    const hint = mdEl("p", { id: `${input.id}-md-hint`, class: "muted small md-hint" }, hintParts(mentions));
    const box = mdEl("div", { class: "md-box" });
    if (input.parentNode) input.replaceWith(box);
    box.append(mdEl("div", { class: "md-switch-bar" }, choice), input, preview,
      aside ? mdEl("div", { class: "md-foot" }, hint, aside) : hint);
    describe(input, hint.id, true);
    const c = {
      input, preview, writeOption, previewOption, box, shown, refs, on: false, caret: [0, 0, "none"], scroll: [0, 0],
      focusBox: input.focus,
    };
    checked(c);
    const onKey = (e) => {
      if (!switchKey(e)) return;
      e.preventDefault();
      show(c, !c.on, true);
    };
    // A radio group: a click or an arrow key checks an option, and its view shows.
    for (const [opt, other, on] of [[writeOption, previewOption, false], [previewOption, writeOption, true]]) {
      opt.addEventListener("click", () => show(c, on, false));
      opt.addEventListener("keydown", (e) => {
        if (["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(e.key) && !e.altKey && !e.ctrlKey && !e.metaKey) {
          e.preventDefault();
          show(c, !on, false);
          other.focus();
        } else {
          onKey(e);
        }
      });
    }
    input.addEventListener("keydown", onKey);
    preview.addEventListener("keydown", onKey);
    shortcuts(input);
    input.addEventListener("input", () => { if (c.on) draw(c); });
    watchValue(input, () => {
      controls.onValue?.();
      if (!c.on) return;
      // Emptied (sent or saved): back to writing the next one.
      if (!input.value) show(c, false, document.activeElement === preview);
      else draw(c);
    });
    // A script focusing the box wants it written in: back from the preview first.
    input.focus = function focus(options) {
      show(c, false, false);
      return c.focusBox.call(this, options);
    };
    const controls = {
      box, choice, writeOption, previewOption, preview, hint,
      previewing: () => c.on,
      show: (on, focus = false) => show(c, on, focus),
    };
    boxes.set(input, controls);
    return controls;
  }

  /// The wrapper of a box with the switch (to hide or place it), else the box itself.
  const boxOf = (input) => boxes.get(input)?.box ?? input;

  return { attach, boxOf, describe, people, SHORTCUT, KEYS };
})();
