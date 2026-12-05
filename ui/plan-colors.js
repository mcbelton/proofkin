// A plan's colors as it is typed (issue #884), in the composer's Plan mode and the plan
// editor's Text view. The text box stays the browser's own textarea, so undo, IME input,
// selection, spell check and screen readers work as ever; a layer behind it shows the same
// text with each part colored (ui/plan-text.js tokenize) and what is wrong underlined: an
// option key the parser doesn't take, a step name or claim id it refuses, and each problem
// the plan check reports, on its line. The layer copies the box's font, padding, borders and
// wrapping and follows its scrolling and size. The box's own text turns transparent only
// once the layer is drawn, so without this script, or if the layer fails, the plain text box
// shows. What is wrong at the caret is said under the box, and what the part at the caret
// means (issue #926, planText.partMeaning) under that; hovering shows both as a tooltip.
const planColors = (() => {
  // The parts with a color of their own (app.css .pc-layer .pc-<type>); text and values
  // keep the text's color.
  const COLORED = ["comment", "header", "claim", "claim-ref", "step", "step-ref", "keyword", "kind", "target", "option", "issue"];
  // What marks a part or a line (app.css): each is underlined, and says what is wrong.
  const MARKS = ["unknown", "invalid", "error", "warning"];
  const NAME_RULE = "use letters, digits, '-', '_' or '.'";
  // What the layer copies of the text box, so its text wraps and lines up the same.
  const COPIED = [
    "fontFamily", "fontSize", "fontWeight", "fontStyle", "fontVariant", "fontStretch", "fontKerning",
    "fontFeatureSettings", "lineHeight", "letterSpacing", "wordSpacing", "tabSize", "textIndent",
    "textTransform", "textRendering", "whiteSpace", "wordBreak", "overflowWrap", "direction",
    "paddingTop", "paddingLeft", "borderTopWidth", "borderRightWidth", "borderBottomWidth",
    "borderLeftWidth", "borderTopLeftRadius", "borderTopRightRadius", "borderBottomLeftRadius",
    "borderBottomRightRadius",
  ];

  /// What the parts the tokenizer marks say is wrong: an option key the parser doesn't
  /// take (with its value: the step's text starts there), and a step name or claim id it
  /// refuses. Each is {from, to, kind, level, message}.
  function partMarks(text, tokens) {
    const marks = [];
    tokens.forEach((t, i) => {
      const word = text.slice(t.from, t.to);
      if (t.type === "option" && t.unknown) {
        const value = tokens[i + 1];
        const to = value?.type === "value" && value.from === t.to ? value.to : t.to;
        marks.push({ from: t.from, to, kind: "unknown", level: "warning", message: `${t.key}= isn't an option a step takes, so the step's text (what to do) starts here` });
      } else if (t.type === "step" && t.invalid) {
        const message = planText.GRAMMAR.reserved.includes(word) ? `"${word}" is reserved: choose another step name`
          : `"${word}" can't be a step name: a step line starts with its name; ${NAME_RULE}`;
        marks.push({ from: t.from, to: t.to, kind: "invalid", level: "error", message });
      } else if (t.type === "claim" && t.invalid) {
        marks.push({ from: t.from, to: t.to, kind: "invalid", level: "error", message: `"${word}" can't be a claim id: ${NAME_RULE}` });
      }
    });
    return marks;
  }

  /// The problems the plan check reported on `checked` (the plan as it was checked), each
  /// on its line of `text` (the plan now, with its parts `tokens`): a parse error's line (line N: ..., followed to
  /// where that line is now), the line of the step or claim it is about, or of the header
  /// it names. Problems about no line (the plan has no steps) mark nothing. Each is
  /// {from, to, kind: "problem", level: "error" or "warning", message}, from the line's
  /// first character to its last.
  function problemMarks(text, problems, checked = text, tokens = planText.tokenize(text)) {
    const lines = text.split("\n");
    const before = checked.split("\n");
    const starts = [];
    let start = 0;
    for (const line of lines) {
      starts.push(start);
      start += line.length + 1;
    }
    const lineAt = (pos) => starts.findLastIndex((s) => s <= pos);
    const lineOf = (type, name) => {
      const t = tokens.find((t) => t.type === type && text.slice(t.from, t.to) === name);
      return t ? lineAt(t.from) : -1;
    };
    const header = (key) => {
      const t = tokens.find((t) => t.type === "header" && t.key === key);
      return t ? lineAt(t.from) : -1;
    };
    // Line n of the checked plan, where it is now: there, or the nearest same line.
    const followed = (n) => {
      const was = before[n];
      if (!was?.trim()) return -1;
      if (lines[n] === was) return n;
      const same = lines.map((l, i) => (l === was ? i : -1)).filter((i) => i >= 0);
      return same.sort((a, b) => Math.abs(a - n) - Math.abs(b - n))[0] ?? -1;
    };
    const marks = [];
    for (const p of problems ?? []) {
      const parsed = /^line \d+: /.test(p.message ?? "");
      for (const message of parsed ? p.message.split("\n") : [p.message ?? ""]) {
        const numbered = /^line (\d+): ([\s\S]*)$/.exec(message);
        const named = /\bsteps? '([^']+)'/.exec(message);
        const claimed = /\bclaim '([^']+)'/.exec(message);
        const headed = /^(\w+): /.exec(message);
        const candidates = numbered ? [() => followed(Number(numbered[1]) - 1)] : [
          () => (p.step ? lineOf("step", p.step) : -1),
          () => (p.claim ? lineOf("claim", p.claim) : -1),
          () => (named ? lineOf("step", named[1]) : -1),
          () => (claimed ? lineOf("claim", claimed[1]) : -1),
          () => (headed && planText.GRAMMAR.headers.includes(headed[1]) ? header(headed[1]) : -1),
        ];
        let at = -1;
        for (const find of candidates) if ((at = find()) >= 0) break;
        const line = lines[at];
        if (line === undefined) continue;
        const from = line.length - line.trimStart().length;
        const to = line.trimEnd().length;
        if (to <= from) continue;
        marks.push({
          from: starts[at] + from, to: starts[at] + to, kind: "problem",
          level: p.error ? "error" : "warning", message: numbered ? numbered[2] : message,
        });
      }
    }
    return marks;
  }

  /// The layer's pieces of `text`, in order, together all of it: {from, to, cls, notes,
  /// token}, with the classes of its part and of the marks over it, the marks that say
  /// what is wrong there, and its part if it has a color (else null).
  function segments(text, tokens, marks) {
    const cuts = new Set([0, text.length]);
    for (const p of [...tokens, ...marks]) cuts.add(p.from).add(p.to);
    const at = [...cuts].filter((c) => c >= 0 && c <= text.length).sort((a, b) => a - b);
    const out = [];
    let t = 0;
    for (let i = 0; i + 1 < at.length; i++) {
      const [from, to] = [at[i], at[i + 1]];
      while (tokens[t] && tokens[t].to <= from) t++;
      const token = tokens[t]?.from <= from ? tokens[t] : null;
      const part = token && COLORED.includes(token.type) ? token : null;
      const notes = marks.filter((m) => m.from <= from && to <= m.to);
      const classes = part ? [`pc-${part.type}`] : [];
      for (const m of notes) classes.push(`pc-${m.kind === "problem" ? m.level : m.kind}`);
      const cls = [...new Set(classes)].join(" ");
      const last = out.at(-1);
      if (last && last.cls === cls && last.token === part && last.notes.length === notes.length && last.notes.every((n, k) => n === notes[k])) last.to = to;
      else out.push({ from, to, cls, notes, token: part });
    }
    return out;
  }

  const say = (m) => `${m.level === "error" ? "Error" : "Warning"}: ${m.message}`;

  // ---------- the layer behind a text box ----------
  const boxes = new WeakMap();

  /// Turns the layer off: the text box shows its own text again.
  function off(c) {
    c.on = false;
    c.input.classList.remove("pc-input");
    c.input.parentNode?.classList.remove("pc-host");
    c.layer.hidden = true;
    c.note.hidden = true;
    c.note.replaceChildren();
    c.said = "";
    c.meaning.hidden = true;
    c.meaning.textContent = "";
    const describedBy = (c.input.getAttribute("aria-describedby") ?? "").split(/\s+/)
      .filter((id) => id && id !== c.note.id && id !== c.meaning.id);
    if (describedBy.length) c.input.setAttribute("aria-describedby", describedBy.join(" "));
    else c.input.removeAttribute("aria-describedby");
    title(c, "");
  }

  /// Runs `work` for box `c`; if it fails, the box stays plain from then on.
  function guard(c, work) {
    try {
      work();
    } catch (e) {
      c.failed = true;
      try {
        off(c);
      } catch {
        c.input.classList.remove("pc-input");
      }
      console.warn("The plan's colors are off for this text box:", e);
    }
  }

  /// The box's tooltip: what is wrong under the pointer, else its own title.
  function title(c, said) {
    if (said) c.input.setAttribute("title", said);
    else if (c.title != null) c.input.setAttribute("title", c.title);
    else c.input.removeAttribute("title");
  }

  /// Puts the layer where the text box is, the same size, with its font, padding, borders
  /// and wrapping, scrolled as it is; hidden while the box is.
  function place(c) {
    const { input, layer, note, meaning } = c;
    const shown = !input.hidden && input.getClientRects().length > 0;
    layer.hidden = !shown;
    note.hidden = !shown;
    meaning.hidden = !shown;
    if (!shown) return;
    const style = getComputedStyle(input);
    for (const p of COPIED) layer.style[p] = style[p];
    const px = (v) => parseFloat(v) || 0;
    // A scrollbar takes from the text's width (and height): the layer's text wraps the same.
    const barX = input.offsetWidth - input.clientWidth - px(style.borderLeftWidth) - px(style.borderRightWidth);
    const barY = input.offsetHeight - input.clientHeight - px(style.borderTopWidth) - px(style.borderBottomWidth);
    layer.style.paddingRight = `${px(style.paddingRight) + Math.max(0, barX)}px`;
    layer.style.paddingBottom = `${px(style.paddingBottom) + Math.max(0, barY)}px`;
    layer.style.left = `${input.offsetLeft}px`;
    layer.style.top = `${input.offsetTop}px`;
    layer.style.width = `${input.offsetWidth}px`;
    layer.style.height = `${input.offsetHeight}px`;
    follow(c);
  }

  function follow(c) {
    c.layer.scrollTop = c.input.scrollTop;
    c.layer.scrollLeft = c.input.scrollLeft;
  }

  /// Draws the box's text in the layer, then lets the layer show through the box.
  function draw(c) {
    if (!c.on) return;
    const { input, layer } = c;
    const text = input.value;
    const tokens = planText.tokenize(text);
    const marks = [...partMarks(text, tokens), ...problemMarks(text, c.problems, c.checked, tokens)];
    const nodes = [];
    c.marked = [];
    c.parts = [];
    for (const s of segments(text, tokens, marks)) {
      const piece = text.slice(s.from, s.to);
      if (!s.cls) {
        nodes.push(document.createTextNode(piece));
        continue;
      }
      const span = document.createElement("span");
      span.className = s.cls;
      span.textContent = piece;
      const part = { span, from: s.from, to: s.to, notes: s.notes, token: s.token };
      if (s.notes.length) c.marked.push(part);
      if (s.token) c.parts.push(part);
      nodes.push(span);
    }
    // A last line box, even after a last newline, so the layer is as tall as the text.
    layer.replaceChildren(...nodes, document.createTextNode(" "));
    c.drawn = text;
    input.parentNode.classList.add("pc-host");
    place(c);
    for (const id of [c.note.id, c.meaning.id]) {
      if (!(input.getAttribute("aria-describedby") ?? "").split(/\s+/).includes(id)) {
        input.setAttribute("aria-describedby", [input.getAttribute("aria-describedby"), id].filter(Boolean).join(" "));
      }
    }
    input.classList.add("pc-input");
    caret(c);
  }

  /// What colored part `part` (one of draw's) means, in one line, or "".
  function meaningOf(c, part) {
    if (!part?.token || typeof planText.partMeaning !== "function") return "";
    return planText.partMeaning(c.drawn, part.token) || "";
  }

  /// Says under the box what is wrong where the caret is, and what the part there means,
  /// while the box has the focus.
  function caret(c) {
    if (!c.on) return;
    const focused = document.activeElement === c.input;
    const pos = c.input.selectionStart;
    const notes = new Set();
    if (focused) for (const m of c.marked) if (m.from <= pos && pos <= m.to) m.notes.forEach((n) => notes.add(n));
    // The part the caret is in, else the one it ends ("fix|" is about fix).
    const part = focused ? c.parts.find((p) => p.from <= pos && pos < p.to) ?? c.parts.find((p) => p.to === pos) : null;
    const meant = meaningOf(c, part);
    if (c.meaning.textContent !== meant) c.meaning.textContent = meant;
    const said = [...notes].map(say);
    if (said.join("\n") === c.said) return;
    c.said = said.join("\n");
    c.note.replaceChildren(...said.map((line) => {
      const span = document.createElement("span");
      span.textContent = line;
      return span;
    }));
  }

  /// The tooltip says what the part under the pointer means and what is wrong there.
  function hover(c, e) {
    const meant = new Set();
    const notes = new Set();
    for (const p of new Set([...c.parts, ...c.marked])) {
      for (const r of p.span.getClientRects()) {
        if (e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom) {
          const m = meaningOf(c, p);
          if (m) meant.add(m);
          p.notes.forEach((n) => notes.add(n));
        }
      }
    }
    title(c, [...meant, ...[...notes].map(say)].join("\n"));
  }

  /// Calls `after` whenever the script sets the box's text too (input events come only
  /// from typing), so the layer never shows other text than the box holds.
  function watchValue(input, after) {
    let proto = Object.getPrototypeOf(input);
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

  function attach(input) {
    const layer = document.createElement("div");
    layer.className = "pc-layer";
    layer.setAttribute("aria-hidden", "true");
    layer.hidden = true;
    const note = document.createElement("p");
    note.className = "pc-note";
    note.id = `${input.id}-note`;
    note.setAttribute("role", "status");
    note.hidden = true;
    // What the part at the caret means: read with the box (aria-describedby), not announced
    // at each move as the note is.
    const meaning = document.createElement("p");
    meaning.className = "pc-meaning";
    meaning.id = `${input.id}-meaning`;
    meaning.hidden = true;
    const c = {
      input, layer, note, meaning, on: false, failed: false, problems: [], checked: "",
      drawn: null, marked: [], parts: [], said: "", title: input.getAttribute("title"),
    };
    boxes.set(input, c);
    guard(c, () => {
      input.before(layer);
      input.after(note);
      note.after(meaning);
      const redraw = () => guard(c, () => draw(c));
      watchValue(input, redraw);
      input.addEventListener("input", redraw);
      input.addEventListener("scroll", () => guard(c, () => c.on && follow(c)));
      for (const type of ["focus", "blur", "click", "keyup", "select"]) {
        input.addEventListener(type, () => guard(c, () => (c.drawn === input.value ? caret(c) : draw(c))));
      }
      input.addEventListener("mousemove", (e) => guard(c, () => c.on && hover(c, e)));
      input.addEventListener("mouseleave", () => guard(c, () => title(c, "")));
      if (typeof ResizeObserver === "function") {
        const resized = new ResizeObserver(() => guard(c, () => c.on && place(c)));
        resized.observe(input);
        resized.observe(input.parentNode);
      }
    });
    return c;
  }

  /// Colors plan text box `input` (on) or leaves it plain (off). Never throws: a box whose
  /// layer fails stays plain.
  function on(input, yes) {
    if (!input || typeof planText === "undefined") return;
    let c = boxes.get(input);
    if (!c && yes) {
      try {
        c = attach(input);
      } catch (e) {
        console.warn("The plan's colors are off for this text box:", e);
        return;
      }
    }
    if (!c || c.failed) return;
    if (!yes) {
      if (c.on) guard(c, () => off(c));
      return;
    }
    const was = c.on;
    c.on = true;
    guard(c, () => (was && c.drawn === input.value ? place(c) : draw(c)));
  }

  /// The plan check's `problems` with plan `text` (as it was checked), for box `input`.
  function checked(input, text, problems) {
    const c = input && boxes.get(input);
    if (!c || c.failed) return;
    c.problems = problems ?? [];
    c.checked = text;
    guard(c, () => draw(c));
  }

  return { on, checked, partMarks, problemMarks, segments, COLORED, MARKS };
})();
