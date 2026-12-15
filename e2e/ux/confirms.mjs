// The confirmations a page's scripts can ask (#2565, rule 8): every object literal that names
// both a `title` and a `confirm`, as `confirmDialog()` takes them, whether written in its call or
// built by a helper (a tunnel action's `confirmation`, peerReviewsConfirmation). Read from the
// scripts' text, so a confirmation the test agent never shows is checked too. Each is in its
// tier (#2672, tiers.mjs): a recoverable action doesn't confirm at all.
import { QUESTIONS, RECOVERABLE, listed } from "./tiers.mjs";

/** `src` with what isn't code (strings, template text, comments and regular expressions) blanked
 * out, so brackets and commas can be counted on it; and where each string or template is. */
export function maskCode(src) {
  const out = src.split("");
  const strings = [];
  const blank = (from, to) => {
    for (let i = from; i < to; i++) if (out[i] !== "\n") out[i] = " ";
  };
  // What each open brace started: code, or a template's ${ … } (whose close resumes its text).
  const braces = [];
  let last = "";
  let i = 0;
  const readTemplate = (start) => {
    // From just after a backtick, or a ${ … }'s close, to the template's end or its next ${.
    let j = start;
    while (j < src.length) {
      if (src[j] === "\\") j += 2;
      else if (src[j] === "`") return { end: j + 1, open: false };
      else if (src[j] === "$" && src[j + 1] === "{") return { end: j + 2, open: true };
      else j += 1;
    }
    return { end: src.length, open: false };
  };
  const regexAllowed = () => last === "" || /[(,=:[!&|?{};+\-*%<>~^]$/.test(last)
    || /(?:^|[^\w$])(?:return|typeof|case|of|in|void|delete|throw|yield|await)$/.test(last);
  while (i < src.length) {
    const c = src[i];
    const next = src[i + 1];
    if (c === "/" && next === "/") {
      const end = src.indexOf("\n", i);
      const to = end < 0 ? src.length : end;
      blank(i, to);
      i = to;
    } else if (c === "/" && next === "*") {
      const end = src.indexOf("*/", i + 2);
      const to = end < 0 ? src.length : end + 2;
      blank(i, to);
      i = to;
    } else if (c === '"' || c === "'") {
      let j = i + 1;
      while (j < src.length && src[j] !== c && src[j] !== "\n") j += src[j] === "\\" ? 2 : 1;
      strings.push({ from: i, to: j + 1 });
      blank(i + 1, j);
      i = j + 1;
      last = c;
    } else if (c === "`") {
      const { end, open } = readTemplate(i + 1);
      strings.push({ from: i, to: end, template: true });
      blank(i + 1, open ? end : end - 1);
      if (open) braces.push({ template: strings.length - 1 });
      i = end;
      last = open ? "{" : "`";
    } else if (c === "/" && regexAllowed()) {
      let j = i + 1;
      let inClass = false;
      while (j < src.length && src[j] !== "\n") {
        if (src[j] === "\\") j += 2;
        else if (src[j] === "[") { inClass = true; j += 1; }
        else if (src[j] === "]") { inClass = false; j += 1; }
        else if (src[j] === "/" && !inClass) break;
        else j += 1;
      }
      j += 1;
      while (/[a-z]/i.test(src[j] ?? "")) j += 1;
      blank(i, j);
      i = j;
      last = "/re";
    } else if (c === "{") {
      braces.push({});
      i += 1;
      last = c;
    } else if (c === "}") {
      const opened = braces.pop();
      if (opened?.template !== undefined) {
        const { end, open } = readTemplate(i + 1);
        strings[opened.template].to = end;
        blank(i, open ? end : end - 1);
        if (open) braces.push(opened);
        i = end;
        last = open ? "{" : "`";
      } else {
        i += 1;
        last = c;
      }
    } else {
      if (!/\s/.test(c)) {
        // The last word or sign, for telling a regular expression from a division.
        const word = /^[\w$]+/.exec(src.slice(i, i + 40));
        if (word) {
          last = word[0];
          i += word[0].length;
          continue;
        }
        last = c;
      }
      i += 1;
    }
  }
  return { code: out.join(""), strings };
}

const OPEN = { "(": ")", "[": "]", "{": "}" };

/** The index of the bracket that closes the one at `at` in masked `code`. */
function closing(code, at) {
  let depth = 0;
  for (let i = at; i < code.length; i++) {
    if (OPEN[code[i]]) depth += 1;
    else if (")]}".includes(code[i]) && --depth === 0) return i;
  }
  return -1;
}

/** The top-level `key: value` parts of the object literal between `from` and `to` (its braces):
 * { key, value (the source's text), at (where the value starts), shorthand }. */
function properties(src, code, from, to) {
  const parts = [];
  let depth = 0;
  let start = from + 1;
  for (let i = from + 1; i <= to; i++) {
    const c = code[i];
    if (i === to || (c === "," && depth === 0)) {
      if (code.slice(start, i).trim()) parts.push([start, i]);
      start = i + 1;
    } else if (OPEN[c]) depth += 1;
    else if (")]}".includes(c)) depth -= 1;
  }
  return parts.map(([a, b]) => {
    const text = code.slice(a, b);
    const key = /^\s*([\w$]+)\s*:/.exec(text);
    if (!key) return { key: /^\s*([\w$]+)/.exec(text)?.[1] ?? "", value: src.slice(a, b).trim(), at: a, shorthand: true };
    const raw = src.slice(a + key[0].length, b);
    const at = a + key[0].length + (raw.length - raw.trimStart().length);
    return { key: key[1], value: raw.trim(), at, shorthand: false };
  });
}

/** What `value` (a property's source text, starting at `at`) can read: each string it can be,
 * with a template's ${ … } as "{…}", when it is a string, a template, or a choice between them
 * (a ? "x" : "y", a || "x"); null when it is computed some other way. */
function readings(value, at, strings) {
  const inside = strings.filter((s) => s.from >= at && s.to <= at + value.length + 1);
  const outer = inside.filter((s) => !inside.some((o) => o !== s && o.from < s.from && o.to >= s.to));
  if (!outer.length) return null;
  // Only literals, and the words that choose between them, outside the strings.
  let rest = value;
  for (const s of [...outer].reverse()) rest = rest.slice(0, s.from - at) + rest.slice(s.to - at);
  if (outer.length > 1 || rest.trim()) {
    if (!/^[\s\w$.?:|&!()[\]]*$/.test(rest) || !/[?|&]/.test(rest)) return null;
  }
  return outer.map((s) => {
    const text = value.slice(s.from - at + 1, s.to - at - 1);
    return s.template ? templateText(text) : text.replace(/\\(.)/g, "$1");
  });
}

/** A template's text with each ${ … } as "{…}", or as "{?}" when it is a call with no arguments
 * (`${way()}`): a word chosen as it runs ("back", "forward"), which names no object. */
function templateText(text) {
  let out = "";
  for (let i = 0; i < text.length; i++) {
    if (text[i] === "\\") {
      out += text[i + 1] ?? "";
      i += 1;
    } else if (text[i] === "$" && text[i + 1] === "{") {
      const from = i + 2;
      let depth = 0;
      for (; i < text.length; i++) {
        if (text[i] === "{") depth += 1;
        else if (text[i] === "}" && --depth === 0) break;
      }
      out += /^\s*[\w$.]+\(\s*\)\s*$/.test(text.slice(from, i)) ? "{?}" : "{…}";
    } else out += text[i];
  }
  return out;
}

/** The value of `const|let|var name = …;` nearest before `before` in `src`, as `readings` reads
 * it, or null. */
function declared(src, code, strings, name, before) {
  const pattern = new RegExp(`(?:^|[^\\w$.])(?:const|let|var)\\s+${name.replace(/\$/g, "\\$")}\\s*=`, "g");
  let at = -1;
  for (const m of code.slice(0, before).matchAll(pattern)) at = m.index + m[0].length;
  if (at < 0) return null;
  let depth = 0;
  let end = at;
  for (; end < code.length; end++) {
    const c = code[end];
    if (OPEN[c]) depth += 1;
    else if (")]}".includes(c) && --depth < 0) break;
    else if (c === ";" && depth === 0) break;
  }
  const raw = src.slice(at, end);
  return readings(raw.trim(), at + (raw.length - raw.trimStart().length), strings);
}

/** Every confirmation `src` (a script's text, named `file`) can ask: { file, line, title,
 * confirm, cancel, body (each the strings it can read, or null when it is computed some other
 * way), irreversible, danger and typed (their source's text, or null when not given) }. A property
 * given by a variable (`confirm,` or `confirm: label`) reads the variable's declaration before
 * it. Object patterns (a parameter's defaults) aren't confirmations, and are left out. */
export function confirmationsIn(src, file) {
  const { code, strings } = maskCode(src);
  const found = [];
  for (let i = 0; i < code.length; i++) {
    if (code[i] !== "{") continue;
    const end = closing(code, i);
    if (end < 0) continue;
    const props = properties(src, code, i, end);
    const by = (key) => props.find((p) => p.key === key);
    if (!by("title") || !by("confirm")) continue;
    // A parameter's object pattern with defaults ({ title, confirm, cancel = "Cancel" }).
    if (props.some((p) => p.shorthand && /=/.test(p.value))) continue;
    const read = (p) => {
      if (p.shorthand) return declared(src, code, strings, p.key, i);
      if (/^[\w$]+$/.test(p.value)) return declared(src, code, strings, p.value, i);
      return readings(p.value, p.at, strings);
    };
    const flag = (key) => {
      const p = by(key);
      return p ? (p.shorthand ? p.key : p.value) : null;
    };
    found.push({
      file,
      line: src.slice(0, i).split("\n").length,
      title: read(by("title")),
      confirm: read(by("confirm")),
      cancel: by("cancel") ? read(by("cancel")) : ["Cancel"],
      body: by("body") ? read(by("body")) : null,
      irreversible: flag("irreversible"),
      danger: flag("danger"),
      typed: flag("typed"),
    });
  }
  return found;
}

/** Words that name no object after a confirm button's verb: articles, pronouns, prepositions,
 * conjunctions, and words that say how, when or which ("Clear finished", "Turn off", "Draft
 * again", "Undo it"). */
const NO_OBJECT = new Set(`a an the and or nor to of on in as at for from with by into onto about
  over through it its them their they this that these those me my you your us our now again anyway
  all both each automatically here there off out up down back forward away finished selected
  never`.split(/\s+/));

/** What rule 8 says no confirmation's title or button may read. */
export const VAGUE = ["Are you sure?", "OK", "Confirm"];
const plain = (text) => text.trim().toLowerCase().replace(/[\s?.!…]+$/, "");

/** Whether button label `label` (a reading, its ${ … } as "{…}" or "{?}") names a verb and its
 * object: a word to start ("Release"), then something it acts on ("hold on {…}", "Resume"),
 * which is neither in NO_OBJECT, nor the verb after "and" ("Import and accept"), nor the -ing
 * verb after Stop, Keep or Start ("Stop following"), nor a word chosen as it runs ("{?}"). */
export function namesVerbAndObject(label) {
  const words = label.trim().split(/\s+/).map((w) => w.replace(/^[“"'(]+|[”"'),.:;?!…]+$/g, ""));
  if (!/^\p{L}/u.test(words[0] ?? "")) return false;
  const rest = words.slice(1);
  return rest.some((word, i) => {
    const before = i === 0 ? words[0] : rest[i - 1];
    if (!word || word === "{?}" || NO_OBJECT.has(word.toLowerCase())) return false;
    if (["and", "or"].includes(before.toLowerCase())) return false;
    if (i === 0 && /^(stop|keep|start)$/i.test(words[0]) && /ing$/i.test(word)) return false;
    return true;
  });
}

/** Whether confirmation `c` leads to a merge: its title or button speaks of a merge, or it
 * releases or approves something its body says then merges. */
export function leadsToMerge(c) {
  const said = (list) => (list ?? []).join(" ");
  return /\bmerg/i.test(`${said(c.title)} ${said(c.confirm)}`)
    || (/^(release|approve)\b/i.test(said(c.confirm)) && /\bmerg/i.test(said(c.body)));
}

/** Whether `c` is guardDialog's own question before a changed form is closed (rule 9): "Discard
 * <what>?" with Keep editing and Discard, its object named in its title. */
export function isDiscardQuestion(c) {
  return (c.cancel ?? []).includes("Keep editing") && (c.confirm ?? []).every((l) => l === "Discard")
    && (c.title ?? []).every((t) => /^Discard \S/.test(t));
}

/** Whether `c` names a name to type (`typed`), its first focus in that field. */
export function asksForName(c) {
  return typeof c.typed === "string" && !/^(["'`])\1$|^(null|undefined|false)$/.test(c.typed.trim());
}

/** Confirmation `c`'s tier (#2672, tiers.mjs): { tier, why, restore }, its tier "recoverable",
 * "merge-leading" or "unrecoverable", or "question" for rule 9's questions before a changed
 * form closes. */
export function tierOf(c) {
  const recoverable = listed(RECOVERABLE, c);
  if (recoverable) return { tier: "recoverable", why: recoverable.why, restore: recoverable.restore };
  if (isDiscardQuestion(c) || listed(QUESTIONS, c)) return { tier: "question", why: "rule 9 asks it before a changed form closes" };
  if (leadsToMerge(c)) return { tier: "merge-leading", why: "it can end in a merge" };
  return { tier: "unrecoverable", why: "the audit lists no restore path for it" };
}

/** Rule 8's failures among confirmations `list` (confirmationsIn's), each { check, element,
 * measurement }: a recoverable action that confirms, where it should run at once with its Undo
 * (#2672); a title or label the check can't read; a title or button that reads "Are you sure?",
 * "OK" or "Confirm"; an action label that names no verb and object; and a merge-leading or
 * unrecoverable action whose first focus isn't safe: it passes neither `irreversible: true`
 * (Cancel first) nor a name to type (its field first). */
export function confirmFailures(list) {
  const failures = [];
  const fail = (c, measurement) => failures.push({ check: "confirm-dialog", element: `${c.file}:${c.line}`, measurement });
  for (const c of list) {
    const { tier, why, restore } = tierOf(c);
    if (tier === "recoverable") {
      fail(c, `it is recoverable (${why}; restore: ${restore}), so it runs at once with a timed inline Undo and doesn't confirm`);
    }
    for (const [key, what] of [["title", "title"], ["confirm", "action label"]]) {
      if (!c[key]?.length) fail(c, `its ${what} is computed where the check can't read it: give it as a string or template, or a const that holds one`);
    }
    for (const [key, what] of [["title", "title"], ["confirm", "action button"], ["cancel", "cancel button"]]) {
      for (const text of c[key] ?? []) {
        if (VAGUE.some((v) => plain(text) === plain(v)) || /are you sure/i.test(text)) fail(c, `its ${what} reads "${text}"`);
      }
    }
    if (!isDiscardQuestion(c)) {
      for (const label of c.confirm ?? []) {
        if (!namesVerbAndObject(label)) fail(c, `its action label "${label}" doesn't name a verb and its object`);
      }
    }
    if ((tier === "merge-leading" || tier === "unrecoverable") && c.irreversible !== "true" && !asksForName(c)) {
      const does = tier === "merge-leading" ? "leads to a merge" : "can't be undone";
      fail(c, `it ${does}, so it passes irreversible: true and opens on Cancel (irreversible: ${c.irreversible ?? "not given"})`);
    }
  }
  return failures;
}

