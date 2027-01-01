// The words of a shell command, and which of them may lead to Proofkin's own profiles: the same
// rules as proofkin_word_refusal and profiles_word_refusal in src/llm/policy.rs.
import { PROFILES_DIR, REPOSITORY_DIR } from "./paths.mjs";

// What the short name Windows gives a `.proofkin` folder (PROOFK~1) starts with, in lowercase.
const SHORT_REPOSITORY_DIR = "proofk~";

/** The words of the shell command `text`, each `[at, word]` with where it starts. */
export function commandWords(text) {
  return [...text.matchAll(/[^\p{White_Space}'"`;|&()<>,={}]+/gu)].map((m) => [m.index, m[0]]);
}

/**
 * Whether a name in a word of a shell command ends where `rest`, the rest of the word, starts, as
 * Windows reads the name: at the word's end or a slash, after any dots (which Windows drops), or
 * at a `:` that starts a stream of it (as ends_name in src/llm/policy.rs).
 */
function endsName(rest) {
  const after = rest.replace(/^\.+/, "");
  return after === "" || /^[/\\:]/.test(after);
}

/**
 * The characters a `[` of a wildcard pattern allows, from `after` (the characters that follow
 * it), and how many of those its `]` ends after; null if no `]` closes it. A `]` right after the
 * `[` (or its `!` or `^`) is one of them (as bracket in src/llm/policy.rs).
 */
function bracket(after) {
  const not = after[0] === "!" || after[0] === "^";
  const first = not ? 1 : 0;
  const close = after.indexOf("]", first + 1);
  if (close === -1) return null;
  const listed = after.slice(first, close);
  const ranges = [];
  for (let k = 0; k < listed.length;) {
    if (k + 2 < listed.length && listed[k + 1] === "-") {
      ranges.push([listed[k], listed[k + 2]]);
      k += 3;
    } else {
      ranges.push([listed[k], listed[k]]);
      k += 1;
    }
  }
  return { one: { ranges, not }, used: close + 1 };
}

/**
 * Whether the wildcard pattern `pattern` matches all of `name`: `*` any run of characters, `?`
 * any one, `[...]` one it lists (`a-z` a range; after `[!` or `[^`, one it doesn't); a `[` that
 * no `]` closes is itself. In time linear in each (as wildcard_matches in src/llm/policy.rs).
 */
export function wildcardMatches(pattern, name) {
  const p = [...pattern];
  const n = [...name];
  // Whether the pattern so far matches the first j characters of the name, for each j.
  const matched = new Array(n.length + 1).fill(false);
  matched[0] = true;
  const allows = (one, c) => one.ranges.some(([low, high]) => low <= c && c <= high) !== one.not;
  for (let i = 0; i < p.length; i += 1) {
    if (p[i] === "*") {
      let any = false;
      for (let j = 0; j < matched.length; j += 1) {
        any ||= matched[j];
        matched[j] = any;
      }
      continue;
    }
    let one;
    if (p[i] === "?") {
      one = { ranges: [], not: true };
    } else if (p[i] === "[") {
      const found = bracket(p.slice(i + 1));
      one = found ? found.one : { ranges: [["[", "["]], not: false };
      i += found ? found.used : 0;
    } else {
      one = { ranges: [[p[i], p[i]]], not: false };
    }
    let before = matched[0];
    matched[0] = false;
    for (let j = 1; j < matched.length; j += 1) {
      const was = matched[j];
      matched[j] = before && allows(one, n[j - 1]);
      before = was;
    }
  }
  return matched[n.length];
}

/**
 * Whether `pattern`, a name in a word of a shell command in lowercase, has a wildcard (`*`, `?`,
 * `[`) and could match the name `name`, as Windows reads the pattern's name: without a stream
 * after a `:` or dots at its end (as could_be in src/llm/policy.rs).
 */
function couldBe(pattern, name) {
  const bare = pattern.split(":")[0].replace(/\.+$/, "");
  return /[*?[]/.test(bare) && wildcardMatches(bare, name);
}

/**
 * Whether the path `rest`, from a `.proofkin` folder, leads into its `profiles` folder once `.`
 * and `..` are resolved: its first name there as Windows reads a name or, if `wild`, a name with a
 * wildcard that could match it (as leads_into_profiles in src/llm/policy.rs).
 */
export function leadsIntoProfiles(rest, wild) {
  let depth = 0;
  for (const name of rest.split(/[/\\]/)) {
    if (name === "" || name === ".") continue;
    if (name === "..") {
      if (depth === 0) return false;
      depth -= 1;
    } else if (
      depth === 0
      && ((name.startsWith(PROFILES_DIR) && endsName(name.slice(PROFILES_DIR.length)))
        || (wild && couldBe(name, PROFILES_DIR)))
    ) {
      return true;
    } else {
      depth += 1;
    }
  }
  return false;
}

/**
 * Whether `text`, what comes before the first `:` of a word of a shell command, in lowercase,
 * reads as a Git revision (`head`, `origin/main`, `abc1234`, `head~1`), or is empty, as in the
 * index's `:<path>`: never a drive (`c:`), nor a path the shell builds or `..` leads out of (as
 * is_revision in src/llm/policy.rs).
 */
function isRevision(text) {
  return text === "" || (text.length > 1 && /^[a-z0-9][a-z0-9/._~^@-]*$/.test(text) && !text.includes(".."));
}

/**
 * Where the path of `lower`, a word of a shell command in lowercase, starts: after a leading `./`
 * or `.\`, or after a Git revision and its colon (`HEAD:`, `origin/main:`, or the index's `:`),
 * which names a file the repository holds; else at the word's start (as path_start in
 * src/llm/policy.rs).
 */
function pathStart(lower) {
  if (lower.startsWith("./") || lower.startsWith(".\\")) return 2;
  const colon = lower.indexOf(":");
  return colon !== -1 && isRevision(lower.slice(0, colon)) ? colon + 1 : 0;
}

/**
 * Where `lower`, a word of a shell command in lowercase, may name a `.proofkin` folder: for each
 * name in it, between slashes and colons, that is `.proofkin` or ends in it as Windows reads a
 * name or, if `wild`, has a wildcard and could match it, `[at, end, anyName]`: where the folder's
 * name starts and ends, and whether the name is one of only `*`s and dots (`*`, `*.*`), which
 * matches whole sets of names in any folder and so counts only where its path goes on into
 * `profiles` (as proofkin_names in src/llm/policy.rs).
 */
function proofkinNames(lower, wild) {
  const found = [];
  let at = 0;
  for (const name of lower.split(/[/\\]/)) {
    let partAt = at;
    for (const part of name.split(":")) {
      const bare = part.replace(/\.+$/, "");
      if (bare.endsWith(REPOSITORY_DIR)) {
        const end = partAt + bare.length;
        found.push([end - REPOSITORY_DIR.length, end, false]);
      } else if (wild && couldBe(bare, REPOSITORY_DIR)) {
        const anyName = /^[*.]+$/.test(bare);
        found.push([partAt, anyName ? at + name.length : partAt + bare.length, anyName]);
      }
      partAt += part.length + 1;
    }
    at += name.length + 1;
  }
  return found;
}

/**
 * Why `word`, a word of a shell command, is refused for the `.proofkin` folder it names, or null
 * (as proofkin_word_refusal in src/llm/policy.rs). The shell may build the path before the folder
 * (`%HOMEDRIVE%%HOMEPATH%\.proofkin`), and so reach Proofkin's own, whose profiles hold their
 * tokens: a word may name one only as its path's first name (after `./`, `.\` or a Git revision's
 * colon too), the workspace's own top-level `.proofkin/`, and never lead into
 * `.proofkin/profiles`. In any case, with either slash, as Windows reads a name, by its short name
 * (PROOFK~1), and as a name with a wildcard that could match it, where `wildcards` says those
 * count: the folder it could match is there, or no one can tell (Places.wildcards).
 */
export function proofkinWordRefusal(word, wildcards) {
  const lower = word.toLowerCase();
  const start = pathStart(lower);
  const named = proofkinNames(lower, wildcards.proofkin).some(([at, end, anyName]) => {
    const rest = lower.slice(end);
    const own = anyName || (at === start && (rest === "" || /^[/\\]/.test(rest)));
    return !own || leadsIntoProfiles(rest, wildcards.profiles);
  });
  if (!named && !lower.includes(SHORT_REPOSITORY_DIR)) return null;
  return `${word} may lead to Proofkin's profiles: a shell command may name a .proofkin folder `
    + "only at the start of a path (or after a Git revision's colon, HEAD:.proofkin/x), as the "
    + "workspace's own .proofkin/ (.proofkin/plan-conventions.md), and never .proofkin/profiles; "
    + "a name with a wildcard (*, ?, [) counts as each it could match";
}

/**
 * Why a shell command of `words` is refused for a word that leads into `profiles` (on a drive or
 * as a switch's value too) while another names a `.proofkin` folder, the workspace's own too, or
 * null: the command may go into that folder first (`cd .proofkin; type profiles\...`), and no
 * check of one word sees where the shell is. A name with a wildcard counts only as `wildcards`
 * says of its word (as profiles_word_refusal in src/llm/policy.rs).
 */
export function profilesWordRefusal(words, wildcards) {
  const lower = words.map((word) => word.toLowerCase());
  const folders = [];
  lower.forEach((word, i) => {
    const names = proofkinNames(word, wildcards[i].proofkin);
    if (word.includes(SHORT_REPOSITORY_DIR) || names.some(([, , anyName]) => !anyName)) folders.push(i);
  });
  const profiles = (word, wild) => leadsIntoProfiles(word, wild)
    || [...word.matchAll(/:/g)].some((m) => leadsIntoProfiles(word.slice(m.index + 1), wild));
  for (let j = 0; j < lower.length; j += 1) {
    if (!profiles(lower[j], wildcards[j].profiles)) continue;
    const i = folders.find((k) => k !== j);
    if (i !== undefined) {
      return `${words[j]} may lead to Proofkin's profiles: a shell command that names a .proofkin `
        + `folder (${words[i]}) may go into it first, so no other word of it may lead into profiles`;
    }
  }
  return null;
}

/** Whether `word`, of text that a command only writes, names Proofkin's profiles. */
export function namesProfiles(word) {
  const lower = word.toLowerCase();
  return lower.includes(SHORT_REPOSITORY_DIR)
    || proofkinNames(lower, false).some(([, end]) => leadsIntoProfiles(lower.slice(end), false));
}
