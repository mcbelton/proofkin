// Bridge between proofkin (Rust) and the official Claude Agent SDK and OpenAI Codex SDK.
//
// Protocol: one JSON object per line.
//   stdin : {"id":1,"provider":"claude"|"codex","prompt":"...","cwd":"...","access":"read-only"|"workspace-write"|"full","model":null,
//            "effort":"minimal"|"low"|"medium"|"high"|"xhigh"|"max" (optional),
//            "context":"max"|"default" (optional: the context window, see claudeLarger),
//            "mcp":{"name":{"type":"stdio","command":"...","args":[],"env":{},"tools":[],"argRules":[]}}}  (mcp optional;
//            argRules: the owner's rules on tool arguments, checked before each call, see argRefusal)
//            "images":["<absolute path>", ...] (optional: the task's images in its temp folder; Claude may
//            read them, their paths being in its prompt, and Codex gets each with --image)
//            "changes":["<path from the folder's top>", ...] (optional: the files the task's plan step
//            names as files it changes; of a repository's .proofkin/, Claude may change only these)
//            "record_refusals":true (optional: the reply lists the writes and commands Claude was denied)
//   stdout: {"id":1,"ok":true,"text":"...","model":"...","effort":"...","usage":{...},"context_window":1000000,
//            "timing":{"calls":[{"kind":"shell"|"read"|"edit"|"mcp"|"other","command":"<first 200 chars>","at":0,"ms":0}],
//                      "turns":[{"at":0,"ms":0,"retries":0,"rate_limit_wait_ms":0}]}}
//           or {"id":1,"ok":false,"error":"...","timing":{...}}
//           (either also has "refused_writes":["<path>"] and "refused_commands":["<command>"], what the
//            permission hook denied, when record_refusals asked for them and there are some)
//           (model: the model that answered, when the SDK says; effort: the effort it was given;
//            usage: input_tokens (cached ones included), cached_input_tokens, output_tokens,
//            cost_usd and context_window, each only when the SDK reports it; context_window: the
//            window the model ran on, in tokens, and context_tier its name, when the SDK says;
//            timing: what the run spent its time on, see Timing: the agent classes a shell call's
//            command by its first words and keeps only the class)
//   stdin : {"id":2,"features":true} asks what this bridge can do: {"id":2,"ok":true,"text":"<FEATURES, space-separated>"}
//           (a bridge from before the question answers ok:false, "unknown provider")
// stdout is reserved for protocol lines; all logging goes to stderr.
import { spawn } from "node:child_process";
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { open, readFile, readdir } from "node:fs/promises";
import { createRequire } from "node:module";
import { homedir } from "node:os";
import { basename, dirname, extname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

console.log = console.info = console.debug = (...args) => console.error(...args);

/** What this bridge can do beyond running tasks; proofkin asks before relying on it. */
export const FEATURES = ["mcp-arg-rules", "mcp-arg-deny", "images", "write-refusals"];

const READ = ["Read", "Glob", "Grep"];
const WRITE = ["Edit", "Write", "NotebookEdit"];
export const CLAUDE_TOOLS = {
  "read-only": READ,
  "workspace-write": [...READ, ...WRITE],
  full: [...READ, ...WRITE, "Bash"],
};
// Codex runs commands in its own sandbox; "full" never means danger-full-access.
const CODEX_SANDBOX = {
  "read-only": "read-only",
  "workspace-write": "workspace-write",
  full: "workspace-write",
};

// Same rules as src/llm/policy.rs.
const SENSITIVE_DIRS = [".ssh", ".gnupg", ".aws", ".azure", ".kube", ".docker", ".p2pagents", ".copilot"];
const SENSITIVE_FILES = [
  ".env", ".envrc", ".npmrc", ".yarnrc.yml", ".pypirc", ".netrc", "_netrc", ".pgpass",
  ".git-credentials", ".htpasswd", "credentials", "credentials.json", "secrets.json",
  "secrets.yaml", "secrets.yml", "secrets.toml",
];
const SENSITIVE_EXTENSIONS = ["pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "ppk", "gpg", "asc"];
const PROTECTED_DIRS = [".git", ".vscode", ".idea", ".claude", ".codex", ".copilot", ".cursor"];
const PROTECTED_FILES = [".mcp.json", ".gitmodules"];
const TEMPLATE_SUFFIXES = [".example", ".sample", ".template", ".dist"];
// A repository's folder for Proofkin's plan conventions and skills: readable, but a task changes
// a file there only when its step names it.
const REPOSITORY_DIR = ".proofkin";
// What the short name Windows gives a `.proofkin` folder (PROOFK~1) starts with, in lowercase.
const SHORT_REPOSITORY_DIR = "proofk~";
// The folder of Proofkin's home that holds its profiles.
const PROFILES_DIR = "profiles";

/** Resolves symlinks on the existing part of `path`. */
function real(path) {
  const missing = [];
  let current = path;
  for (;;) {
    try {
      return resolve(realpathSync.native(current), ...missing.reverse());
    } catch {
      const parent = resolve(current, "..");
      if (parent === current) return path;
      missing.push(basename(current));
      current = parent;
    }
  }
}

function sensitive(parts) {
  const names = parts.map((p) => p.toLowerCase());
  if (names.some((n) => SENSITIVE_DIRS.includes(n) || n.startsWith("id_rsa"))) return true;
  const file = names.at(-1) ?? "";
  if (SENSITIVE_FILES.includes(file)) return true;
  if (file.startsWith(".env.") && !TEMPLATE_SUFFIXES.some((s) => file.endsWith(s))) return true;
  if (["id_dsa", "id_ecdsa", "id_ed25519"].some((k) => file.startsWith(k))) return true;
  return SENSITIVE_EXTENSIONS.includes(extname(file).slice(1));
}

function protectedPath(parts) {
  const names = parts.map((p) => p.toLowerCase());
  return names.some((n) => PROTECTED_DIRS.includes(n))
    || PROTECTED_FILES.includes(names.at(-1) ?? "")
    || (names[0] === ".github" && names[1] === "hooks");
}

/**
 * The folders of Proofkin's profiles, which hold their tokens and keys, refused by their own
 * paths (as profile_folders in src/llm/policy.rs): `~/.proofkin`, and `PROOFKIN_HOME` and the
 * profiles folder wherever they are.
 */
function profileFolders() {
  const current = join(homedir(), ".proofkin");
  const legacy = join(homedir(), ".p2pagents");
  const set = process.env.PROOFKIN_HOME || process.env.P2PAGENTS_HOME;
  const root = resolve(set || (!existsSync(current) && existsSync(legacy) ? legacy : current));
  return [current, root, join(root, "profiles")];
}

/** Whether `path` is `folder` or lies in it, regardless of case. */
function within(path, folder) {
  const rel = relative(folder.toLowerCase(), path.toLowerCase());
  return !(rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel));
}

/**
 * Whether `target`, a resolved path in workspace `root`, is in one of Proofkin's profile folders
 * that the workspace itself isn't in (a worktree in a PROOFKIN_HOME of its own works on its files),
 * or among the long outputs of Copilot sessions.
 */
function inProfile(root, target) {
  if (target.toLowerCase().split(sep).includes(PRIVATE_OUTPUTS)) return true;
  return profileFolders().some((folder) => {
    const resolved = real(folder);
    return within(target, resolved) && !within(root, resolved);
  });
}

/**
 * `path` from a repository's top, `/` or `\` between its names, with `/` between them and
 * without `.` and `..`; null if it is absolute, leaves the repository or names nothing in it.
 */
function repositoryPath(path) {
  if (typeof path !== "string") return null;
  const text = path.trim();
  if (/^[/\\~]/.test(text) || text[1] === ":") return null;
  const names = [];
  for (const name of text.split(/[/\\]/)) {
    if (name === "" || name === ".") continue;
    if (name === "..") {
      if (names.pop() === undefined) return null;
    } else {
      names.push(name);
    }
  }
  return names.length > 0 ? names.join("/") : null;
}

/**
 * Why writing `path` (`parts` in the workspace) is refused when it is in a repository's
 * `.proofkin/` and isn't among `changes`, the files the task's step names as files it changes.
 */
function unnamedChange(path, parts, changes) {
  if (!parts.some((p) => p.toLowerCase() === REPOSITORY_DIR)) return null;
  const fold = ["win32", "darwin"].includes(process.platform) ? (s) => s.toLowerCase() : (s) => s;
  const file = fold(parts.join("/"));
  const named = (Array.isArray(changes) ? changes : []).map(repositoryPath);
  if (named.some((p) => p !== null && fold(p) === file)) return null;
  return `${path} is in .proofkin/, whose plan conventions and skills every later step follows: `
    + "a task may change it only when its step names the file as one it changes";
}

/**
 * `path` with a first name of `~` read as the home folder, as Claude's file tools read it
 * (as resolve in src/llm/policy.rs).
 */
function fromHome(path) {
  return /^~(?:[/\\]|$)/.test(path) ? join(homedir(), path.slice(1)) : path;
}

/**
 * Why `path` may not be read (or written) in workspace `cwd`, or null. `changes`: the files the
 * task's step names as files it changes, of which those in `.proofkin/` it may write.
 */
export function pathRefusal(cwd, path, write = false, changes = []) {
  if (typeof path !== "string" || !path) return "missing path";
  const root = real(resolve(cwd));
  const target = real(resolve(root, fromHome(path)));
  const rel = relative(root, target);
  if (rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel)) {
    return `${path} is outside the workspace ${root}`;
  }
  const parts = rel === "" ? [] : rel.split(sep);
  if (sensitive(parts) || inProfile(root, target)) return `${path} may contain credentials`;
  if (!write) return null;
  if (protectedPath(parts)) return `${path} is tool configuration that could run code; edit it yourself`;
  return unnamedChange(path, parts, changes);
}

const HOME_REFS = [
  "$home", "${home}", "$env:home", "$env:appdata", "$env:localappdata",
  "%appdata%", "%localappdata%", "%homedrive%", "%homepath%",
  // Anywhere: $env:USERPROFILE, %USERPROFILE%, and as PowerShell and .NET build the path,
  // [Environment]::GetFolderPath('UserProfile') and GetEnvironmentVariable('USERPROFILE').
  "userprofile", "getfolderpath",
  "~/", "~\\",
];
const NULL_DEVICES = ["/dev/null", "/dev/stdout", "/dev/stderr", "nul"];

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
function wildcardMatches(pattern, name) {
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
 * and `..` are resolved: its first name there as Windows reads a name, or a name with a wildcard
 * that could match it (as leads_into_profiles in src/llm/policy.rs).
 */
function leadsIntoProfiles(rest) {
  let depth = 0;
  for (const name of rest.split(/[/\\]/)) {
    if (name === "" || name === ".") continue;
    if (name === "..") {
      if (depth === 0) return false;
      depth -= 1;
    } else if (
      depth === 0
      && ((name.startsWith(PROFILES_DIR) && endsName(name.slice(PROFILES_DIR.length))) || couldBe(name, PROFILES_DIR))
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
 * name, or has a wildcard and could match it, `[at, end, anyName]`: where the folder's name starts
 * and ends, and whether the name is one of only `*`s and dots (`*`, `*.*`), which matches whole
 * sets of names in any folder and so counts only where its path goes on into `profiles` (as
 * proofkin_names in src/llm/policy.rs).
 */
function proofkinNames(lower) {
  const found = [];
  let at = 0;
  for (const name of lower.split(/[/\\]/)) {
    let partAt = at;
    for (const part of name.split(":")) {
      const bare = part.replace(/\.+$/, "");
      if (bare.endsWith(REPOSITORY_DIR)) {
        const end = partAt + bare.length;
        found.push([end - REPOSITORY_DIR.length, end, false]);
      } else if (couldBe(bare, REPOSITORY_DIR)) {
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
 * (PROOFK~1), and as a name with a wildcard that could match it.
 */
function proofkinWordRefusal(word) {
  const lower = word.toLowerCase();
  const start = pathStart(lower);
  const named = proofkinNames(lower).some(([at, end, anyName]) => {
    const rest = lower.slice(end);
    const own = anyName || (at === start && (rest === "" || /^[/\\]/.test(rest)));
    return !own || leadsIntoProfiles(rest);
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
 * check of one word sees where the shell is (as profiles_word_refusal in src/llm/policy.rs).
 */
function profilesWordRefusal(words) {
  const lower = words.map((word) => word.toLowerCase());
  const folders = [];
  lower.forEach((word, i) => {
    if (word.includes(SHORT_REPOSITORY_DIR) || proofkinNames(word).some(([, , anyName]) => !anyName)) folders.push(i);
  });
  const profiles = (word) => leadsIntoProfiles(word)
    || [...word.matchAll(/:/g)].some((m) => leadsIntoProfiles(word.slice(m.index + 1)));
  for (let j = 0; j < lower.length; j += 1) {
    if (!profiles(lower[j])) continue;
    const i = folders.find((k) => k !== j);
    if (i !== undefined) {
      return `${words[j]} may lead to Proofkin's profiles: a shell command that names a .proofkin `
        + `folder (${words[i]}) may go into it first, so no other word of it may lead into profiles`;
    }
  }
  return null;
}

/** Whether no character in a command could start another one (one_command in src/llm/policy.rs). */
const oneCommand = (command) => !/[;|&`$()<>\n\r]/.test(command);

/** What `proofkin repo notify` does beside showing the settings. */
const NOTIFY_ACTIONS = ["on", "set", "off", "reset", "test"];

/** `lower`, a command in lower case, without each repository, project or profile it names that is
 * called as one of NOTIFY_ACTIONS (`--repo on`), so that the name isn't taken for the action: only
 * in one command with no escaped space or tab and no `:::` (as without_named in
 * src/llm/policy.rs, which says why). */
function withoutNamed(lower) {
  if (!oneCommand(lower) || /\^|\\[ \t]|:::/.test(lower)) return lower;
  const options = ["--repo", "--project", "--profile"];
  const named = (value) => NOTIFY_ACTIONS.includes(value.replace(/^(["'])(.*)\1$/, "$2"));
  const kept = [];
  // Whether the last word is an option still without its value.
  let open = false;
  for (const word of lower.split(/[ \t\f]+/)) {
    const at = word.indexOf("=");
    const given = at > 0 && options.includes(word.slice(0, at)) && named(word.slice(at + 1));
    if ((open && named(word)) || given) {
      open = false;
      continue;
    }
    open = options.includes(word);
    kept.push(word);
  }
  return kept.join(" ");
}

/** Why a command (in lower case) is refused that only the profile's owner may run, or null: one that
 * allows releases of a protected repository or sets or clears a release's notes (#4742), changes
 * or tests the messages to code owners, or posts in a Teams channel to check it (#4783), as
 * owners_command in src/llm/policy.rs finds it. */
function ownersCommand(lower) {
  // One search or one commit only names a command in its words (only_quotes there).
  const quotes = /^\s*(?:(?:rg|grep)(?:\.exe)?|git(?:\.exe)?\s+commit)\s/.test(lower);
  if (quotes && oneCommand(lower)) return null;
  const unquoted = (text) => text.replace(/['"`^\\]/g, "");
  const split = (text) => text.split(/[\s;|&()<>,={}]+/);
  const said = unquoted(lower);
  const words = split(said);
  const word = (wanted) => words.includes(wanted);
  const program = (name) => words.some((one) => one.replace(/\.exe$/, "").endsWith(name));
  if (!program("proofkin") && !(program("cargo") && word("run"))) return null;
  if (said.includes("allow-protected") && word("release") && word("auto")) {
    return "only a boss's owner may allow releases of a protected repository, not a model";
  }
  const editsNotes = words.some((word, i) => word === "notes" && /^(?:set|clear)$/.test(words[i + 1]));
  if (word("release") && editsNotes) {
    return "only a boss's owner may set or clear a release's notes, not a model";
  }
  if (word("repo") && word("notify")
    && split(unquoted(withoutNamed(lower))).some((one) => NOTIFY_ACTIONS.includes(one))) {
    return "only the profile's owner may change or test messages to code owners, not a model";
  }
  if (word("check-writes") && word("--channel")) {
    return "only the profile's owner may post in a Teams channel to check it, not a model";
  }
  return null;
}

/** Best-effort scan of a shell command (same rules as Workspace::check_command); not a sandbox. */
export function commandRefusal(cwd, text) {
  if (typeof text !== "string" || !text) return "missing command";
  const lower = text.toLowerCase();
  if (lower.includes("://")) return "shell commands may not access URLs";
  const owners = ownersCommand(lower);
  if (owners) return owners;
  const tokens = text.split(/[\s'"`;|&()<>,={}]+/).filter(Boolean);
  // Every word as written, options and switches too: the shell may build what comes before a
  // `.proofkin` in it. Before the home folder's names, so that a command that names both is
  // refused for the profiles it may lead to.
  for (const token of tokens) {
    const reason = proofkinWordRefusal(token);
    if (reason) return reason;
  }
  const profiles = profilesWordRefusal(tokens);
  if (profiles) return profiles;
  if (HOME_REFS.some((r) => lower.includes(r))) return "shell commands may not reference the home folder";
  for (const token of tokens) {
    if (token.startsWith("-") || NULL_DEVICES.includes(token)) continue;
    if (process.platform === "win32" && token.startsWith("/")) continue;
    if (token === "~") return "shell commands may not reference the home folder";
    const reason = pathRefusal(cwd, token);
    if (reason) return reason;
  }
  return null;
}

/** Whether `path` (in workspace `cwd`) is one of the task's `images`. */
function isImage(cwd, images, path) {
  if (typeof path !== "string" || !path || !Array.isArray(images)) return false;
  const target = real(resolve(cwd, path));
  return images.some((image) => typeof image === "string" && real(resolve(image)) === target);
}

/**
 * Why Claude may not run `tool` with `input` at `access`, or null. `mcp`: the task's MCP servers;
 * `images`: the paths of its images, which even a chat question may read; `changes`: the files
 * its step names as files it changes (see pathRefusal).
 */
export function toolRefusal(cwd, access, tool, input = {}, mcp = {}, questionOnly = false, images = [], changes = []) {
  if (typeof tool === "string" && tool.startsWith("mcp__")) return mcpRefusal(mcp, tool, input);
  if (questionOnly) {
    if (tool === "Read" && isImage(cwd, images, input.file_path)) return null;
    return "Built-in tools are disabled for chat questions.";
  }
  if (!CLAUDE_TOOLS[access]?.includes(tool)) return `${tool} is not allowed with ${access} access`;
  switch (tool) {
    case "Read":
      return pathRefusal(cwd, input.file_path);
    case "Glob":
    case "Grep": {
      const pattern = tool === "Glob" ? input.pattern : input.glob;
      if (typeof pattern === "string" && (isAbsolute(pattern) || pattern.split(/[\\/]/).includes(".."))) {
        return "search patterns must stay inside the workspace";
      }
      return input.path ? pathRefusal(cwd, input.path) : null;
    }
    case "Edit":
    case "Write":
      return pathRefusal(cwd, input.file_path, true, changes);
    case "NotebookEdit":
      return pathRefusal(cwd, input.notebook_path, true, changes);
    case "Bash":
      return commandRefusal(cwd, input.command);
    default:
      return null;
  }
}

// Same list as HOME_SECRETS in src/llm/policy.rs.
const HOME_SECRETS = [
  ".ssh", ".aws", ".azure", ".gnupg", ".kube", ".docker", ".proofkin", ".p2pagents", ".copilot",
  ".config/gh", ".git-credentials", ".netrc", ".npmrc", ".pypirc",
];

// The folder of Copilot sessions' long tool outputs, as in src/llm/policy.rs: no Claude session's.
const PRIVATE_OUTPUTS = ".proofkin-outputs";

/** How Claude names MCP servers and tools in `mcp__<server>__<tool>`. */
const mcpName = (name) => String(name).replace(/[^a-zA-Z0-9_-]/g, "_");

/**
 * The server and tool of Claude tool name `mcp__<server>__<tool>`. Proofkin's server
 * names have no `__` and don't start or end with `_`, so the first `__` after
 * `mcp__` ends the server's name.
 */
function mcpParts(tool) {
  if (typeof tool !== "string" || !tool.startsWith("mcp__")) return null;
  const rest = tool.slice(5);
  const end = rest.indexOf("__");
  if (end <= 0) return null;
  return { server: rest.slice(0, end), tool: rest.slice(end + 2) };
}

/** Why Claude may not call MCP tool `tool` (`mcp__<server>__<tool>`) with `input`, or null. */
export function mcpRefusal(mcp, tool, input = {}) {
  const parts = mcpParts(tool);
  const entry = parts && Object.entries(mcp ?? {}).find(([name]) => mcpName(name) === parts.server);
  if (!entry) return `${tool} is not from an MCP server this task may use`;
  const [name, server] = entry;
  const allowed = server.tools ?? [];
  if (allowed.length > 0 && !allowed.some((t) => mcpName(t) === parts.tool)) {
    return `${tool} is not one of the tools the owner allows on MCP server ${name}`;
  }
  return argRefusal(name, server, parts.tool, input);
}

// Rules on MCP tools' arguments: the same checks as McpServer::arg_refusal in src/mcp.rs.
// Blank is what Rust's char::is_whitespace is, and the byte order mark (\s has it).
const trimBlank = (text) => text.replace(/^[\s\u0085]+|[\s\u0085]+$/g, "");
const trimStartBlank = (text) => text.replace(/^[\s\u0085]+/, "");
const LINE_BREAK = /[\n\r\u0085\u2028\u2029]/;
const foldAscii = (text) => text.replace(/[A-Z]/g, (c) => c.toLowerCase());
const quoted = (text) => {
  const chars = [...text];
  return JSON.stringify(chars.length > 60 ? `${chars.slice(0, 60).join("")}…` : text);
};

/** `value` from its first character that isn't blank or in a line starting with `//`. */
function pastComments(value) {
  let rest = trimStartBlank(value);
  while (rest.startsWith("//")) {
    const end = rest.search(LINE_BREAK);
    rest = end < 0 ? "" : trimStartBlank(rest.slice(end));
  }
  return rest;
}

const readableRule = (rule) =>
  rule && typeof rule === "object" && typeof rule.tool === "string" && typeof rule.arg === "string" && rule.arg !== "" &&
  ((rule.rule === "allow" && Array.isArray(rule.values) && rule.values.length > 0) ||
    (rule.rule === "deny_prefix" && typeof rule.prefix === "string" && rule.prefix !== "") ||
    rule.rule === "deny");

const describeRule = (rule) => {
  if (rule.rule === "allow") return `--allow-arg ${rule.tool}:${rule.arg}=${rule.values.join(",")}`;
  if (rule.rule === "deny") return `--deny-arg ${rule.tool}:${rule.arg}`;
  return `--deny-arg-prefix ${rule.tool}:${rule.arg}=${rule.prefix}`;
};

/** Why `rule` refuses a call with the arguments object `args`, or null. */
function ruleRefusal(rule, args) {
  const name = rule.arg;
  // Servers that match names regardless of case get no way around the rule.
  const keys = Object.keys(args).filter((key) => foldAscii(key) === foldAscii(name));
  if (rule.rule === "deny") return keys.length > 0 ? `the call has the argument ${quoted(keys[0])}` : null;
  const found = keys.map((key) => args[key]);
  if (rule.rule === "allow") {
    if (found.length === 0) return `the call has no argument ${JSON.stringify(name)}`;
    for (const value of found) {
      if (typeof value !== "string") return `${name} isn't a string`;
      const text = trimBlank(value);
      if (!rule.values.includes(text)) return `${name} is ${quoted(text)}`;
    }
    return null;
  }
  for (const value of found) {
    if (typeof value !== "string") return `${name} isn't a string`;
    const start = pastComments(value);
    if (foldAscii(start.slice(0, rule.prefix.length)) === foldAscii(rule.prefix)) {
      return `${name} starts with ${quoted(rule.prefix)}`;
    }
  }
  return null;
}

/**
 * Why the argument rules of MCP server `name` refuse a call of its tool `tool` (Claude's
 * name for it) with `input`, or null. All of a tool's rules must hold; rules that can't be
 * read refuse every call of the server.
 */
export function argRefusal(name, server, tool, input) {
  const rules = server?.argRules;
  if (rules === undefined || rules === null) return null;
  if (!Array.isArray(rules) || !rules.every(readableRule)) {
    return `MCP server ${name}: its argument rules can't be read, so none of its calls are allowed`;
  }
  const mine = rules.filter((rule) => mcpName(rule.tool) === mcpName(tool));
  if (mine.length === 0) return null;
  const args = input ?? {};
  if (typeof args !== "object" || Array.isArray(args)) {
    return `MCP server ${name}: refused: the arguments of ${tool} aren't an object, so its rules can't be checked`;
  }
  for (const rule of mine) {
    const why = ruleRefusal(rule, args);
    if (why) return `MCP server ${name}: refused by the rule ${describeRule(rule)}: ${why}`;
  }
  return null;
}

// Same envelope as src/boundary.rs: MCP results are external content.
const TAG = "external_content";

// The hidden characters of src/hidden.rs, which a test there checks this list against: Unicode's
// invisible format characters (general category Cf), with the whole tag block and U+2065.
const HIDDEN = [
  [0x00AD, 0x00AD],
  [0x0600, 0x0605],
  [0x061C, 0x061C],
  [0x06DD, 0x06DD],
  [0x070F, 0x070F],
  [0x0890, 0x0891],
  [0x08E2, 0x08E2],
  [0x180E, 0x180E],
  [0x200B, 0x200F],
  [0x202A, 0x202E],
  [0x2060, 0x206F],
  [0xFEFF, 0xFEFF],
  [0xFFF9, 0xFFFB],
  [0x110BD, 0x110BD],
  [0x110CD, 0x110CD],
  [0x13430, 0x1343F],
  [0x1BCA0, 0x1BCA3],
  [0x1D173, 0x1D17A],
  [0xE0000, 0xE007F],
];
const JOINERS = [0x200c, 0x200d];
// The England, Scotland and Wales flags, the only subdivision flags kept.
const FLAGS = ["gbeng", "gbsct", "gbwls"].map((code) =>
  String.fromCodePoint(0x1f3f4, ...[...code].map((c) => 0xe0000 + c.codePointAt(0)), 0xe007f));

const isHidden = (c) => {
  const code = c.codePointAt(0);
  return HIDDEN.some(([first, last]) => code >= first && code <= last);
};
const isTag = (c) => c.codePointAt(0) >= 0xe0000 && c.codePointAt(0) <= 0xe007f;
// How many hidden characters, and tag characters, `text` has.
const hiddenIn = (text) => Array.from(text).filter(isHidden).length;
const tagsIn = (text) => Array.from(text).filter(isTag).length;

/** `text` without hidden characters, as `strip` in src/hidden.rs: a single joiner between two
 * visible characters (neither hidden nor whitespace, as Rust's `char::is_whitespace` says, so
 * U+0085 too) and the England, Scotland and Wales flags stay; and how many it removed, and how
 * many of those were tag characters. */
export function stripHidden(text) {
  const chars = Array.from(text);
  if (!chars.some(isHidden)) return { text, removed: 0, tags: 0 };
  const visible = (c) => c !== undefined && !isHidden(c) && !/[\s\u0085]/u.test(c);
  let kept = "";
  let removed = 0;
  let tags = 0;
  for (let at = 0; at < chars.length; at++) {
    const flag = chars[at] === "\u{1F3F4}" && FLAGS.find((f) => chars.slice(at, at + 7).join("") === f);
    if (flag) {
      kept += flag;
      at += 6;
      continue;
    }
    const c = chars[at];
    const joins = JOINERS.includes(c.codePointAt(0)) && visible(chars[at - 1]) && visible(chars[at + 1]);
    if (!isHidden(c) || joins) {
      kept += c;
    } else {
      removed++;
      if (isTag(c)) tags++;
    }
  }
  return { text: kept, removed, tags };
}

/** The note after an envelope whose content had hidden characters removed, as src/boundary.rs's. */
function removedNote(removed, tags) {
  if (removed === 0) return "";
  const count = (n, one, many) => `${n} ${n === 1 ? one : many}`;
  const hidden = count(removed, "hidden character", "hidden characters");
  if (tags === 0) return `\n(Proofkin removed ${hidden} from the content above.)`;
  const tagged = count(tags, "was a Unicode tag character", "were Unicode tag characters");
  return `\n(Proofkin removed ${hidden} from the content above: ${tagged}, which can hide text.)`;
}

// The envelope's name with a joiner allowed after each character, and space or joiners in a tag.
const J = "[\\u200C\\u200D]?";
const NAME = `${[...TAG].join(J)}${J}\\b`;
const SPACE = "[\\s\\u200C\\u200D]*";
// A closing tag needs no `>` to be escaped, as in src/boundary.rs.
const CLOSING = new RegExp(`<${SPACE}\\/${SPACE}${NAME}`, "gi");
const OPENING = new RegExp(`<${SPACE}${NAME}`, "gi");

/** `body` in an `<external_content source="...">` envelope it can't close or reopen, without its
 * hidden characters and with a note after it saying how many it lost: a joiner, or a flag's tag
 * characters, inside a tag escaped goes with that tag, and counts too. */
export function externalContent(source, body, trim = true) {
  const label = String(source).replace(/[^\p{L}\p{N} :._\-/@]/gu, "_").slice(0, 120);
  const { text: visible, removed, tags } = stripHidden(String(body));
  const text = visible.replace(CLOSING, `<\\/${TAG}`).replace(OPENING, `<\\${TAG}`);
  const note = removedNote(
    removed + hiddenIn(visible) - hiddenIn(text),
    tags + tagsIn(visible) - tagsIn(text),
  );
  return `<${TAG} source="${label}">\n${trim ? text.trimEnd() : text}\n</${TAG}>${note}`;
}

/** A tool's output with every text the model reads in an envelope. */
export function wrapToolOutput(source, output) {
  if (typeof output === "string") return externalContent(source, output);
  if (Array.isArray(output)) {
    return output.map((item) => {
      if (typeof item === "string") return externalContent(source, item);
      if (item && typeof item === "object" && typeof item.text === "string") {
        return { ...item, text: externalContent(source, item.text) };
      }
      return item;
    });
  }
  if (output && typeof output === "object") {
    if (Array.isArray(output.content)) return { ...output, content: wrapToolOutput(source, output.content) };
    if (typeof output.text === "string") return { ...output, text: externalContent(source, output.text) };
  }
  return externalContent(source, JSON.stringify(output ?? null));
}

/** The task's MCP servers in the Claude Agent SDK's form, and the tools to pre-approve. */
export function claudeMcp(mcp) {
  const servers = {};
  const allowed = [];
  for (const [name, server] of Object.entries(mcp ?? {})) {
    // Argument rules are checked here, before each call (see argRefusal); the SDK never sees them.
    const { tools = [], argRules: _rules, ...config } = server;
    // Tool search isn't pre-approved, so the server's tools must be loaded up front.
    servers[name] = { ...config, alwaysLoad: true };
    if (tools.length === 0) allowed.push(`mcp__${mcpName(name)}`);
    else allowed.push(...tools.map((t) => `mcp__${mcpName(name)}__${mcpName(t)}`));
  }
  return { servers, allowed };
}

/**
 * Claude's OS sandbox for Bash at full access: no network, no unsandboxed escape,
 * credential folders unreadable, and the task fails if the sandbox can't start.
 */
export function claudeSandbox(access) {
  if (access !== "full") return undefined;
  const home = homedir();
  const denyRead = [...HOME_SECRETS, PRIVATE_OUTPUTS].map((rel) => join(home, rel)).filter((p) => existsSync(p));
  for (const root of [process.env.PROOFKIN_HOME, process.env.P2PAGENTS_HOME]) {
    if (root && existsSync(root)) denyRead.push(root);
  }
  return {
    enabled: true,
    failIfUnavailable: true,
    allowUnsandboxedCommands: false,
    autoAllowBashIfSandboxed: true,
    network: { allowedDomains: [] },
    filesystem: { denyRead },
  };
}

/** A reasoning effort as the Claude Agent SDK takes it (it has no "minimal"). */
export function claudeEffort(effort) {
  if (!effort) return undefined;
  return effort === "minimal" ? "low" : ["low", "medium", "high", "xhigh", "max"].includes(effort) ? effort : undefined;
}

/** A whole count, or undefined. */
const count = (n) => (Number.isSafeInteger(n) && n >= 0 ? n : undefined);

/** The context window a model the Claude Agent SDK lists reports, in tokens: the largest
 * whole number under a key that names one (`contextWindow`, `context_window`...). */
function listedWindow(entry) {
  const windows = Object.entries(entry ?? {})
    .filter(([key]) => key.toLowerCase().includes("context"))
    .map(([, n]) => count(n))
    .filter((n) => n > 0);
  return windows.length > 0 ? Math.max(...windows) : undefined;
}

/**
 * The model's largest context window among the models the Claude Agent SDK lists, when it
 * is larger than the model's own: `{ value, window }`, with the name the SDK takes for it.
 * Counted: the model's own entry and its variants (`model[...]`, as Claude Code names e.g.
 * a model on a larger window), each only with the window it reports; the model itself on
 * a tie. Undefined otherwise: the task runs on the model's normal window.
 */
export function claudeLarger(models, model) {
  if (!model || !Array.isArray(models)) return undefined;
  let best;
  for (const entry of models) {
    const value = entry?.value;
    if (value !== model && !(typeof value === "string" && value.startsWith(`${model}[`))) continue;
    const window = listedWindow(entry);
    if (window === undefined) continue;
    if (!best || window > best.window || (window === best.window && value === model)) {
      best = { value, window };
    }
  }
  return best?.value === model ? undefined : best;
}

/** A model's name without a variant's suffix (`model[1m]`): results say the window apart. */
const baseModel = (name) => (typeof name === "string" ? name.replace(/\[[^\]]*\]$/, "") : name);

/** The models the Claude Agent SDK offers, by SDK: asked once per bridge. */
const claudeModelLists = new WeakMap();

function claudeModels(query, cwd) {
  if (!claudeModelLists.has(query)) claudeModelLists.set(query, listClaudeModels(query, cwd));
  return claudeModelLists.get(query);
}

/** Asks the SDK which models it offers (its query's supportedModels()) with a query that
 * sends no prompt, then stops it. Empty when the SDK can't say. */
async function listClaudeModels(query, cwd) {
  const stop = new AbortController();
  const stopped = new Promise((done) => stop.signal.addEventListener("abort", done, { once: true }));
  let timer;
  try {
    const probe = query({
      prompt: (async function* () {
        await stopped;
      })(),
      options: {
        cwd, tools: [], settingSources: [], mcpServers: {}, strictMcpConfig: true, abortController: stop,
      },
    });
    if (typeof probe?.supportedModels !== "function") return [];
    const listed = Promise.resolve(probe.supportedModels());
    listed.catch(() => {});
    const late = new Promise((_, fail) => {
      timer = setTimeout(() => fail(new Error("no answer in 20 seconds")), 20_000);
    });
    const models = await Promise.race([listed, late]);
    return Array.isArray(models) ? models : [];
  } catch (err) {
    console.error(`  claude: the SDK didn't list its models (${err?.message ?? err}); tasks keep their normal context window`);
    return [];
  } finally {
    clearTimeout(timer);
    stop.abort();
  }
}

/** What kind of tool Claude's `name` is, as the agent's timing names them (#2470). */
export function claudeToolKind(name) {
  if (mcpParts(name)) return "mcp";
  if (READ.includes(name)) return "read";
  if (WRITE.includes(name) || name === "MultiEdit") return "edit";
  if (["Bash", "BashOutput", "KillShell", "KillBash"].includes(name)) return "shell";
  return "other";
}

// The most tool calls and model turns one run reports (the agent keeps fewer).
const MAX_TIMED = 2000;
// How much of a shell command goes to the agent, which classes it by its first words and keeps
// only the class.
const COMMAND_HEAD = 200;

/** What a model run spent its time on (#2470): each tool call's kind and duration, a shell
 * command's first words for the agent to class, an MCP call's server and tool and whether it
 * failed (#3799), and the model's turns between tool calls with the provider's retries. Never a
 * command's output, a file's content or an MCP call's arguments. */
export class Timing {
  constructor(now = () => performance.now()) {
    this.now = now;
    this.calls = [];
    this.turns = [];
    this.open = new Map();
    this.start = now();
    this.turnStart = this.start;
    this.retries = 0;
    this.rateLimitWaitMs = 0;
  }

  /** Tool call `id` of `kind` started; `command` is a shell command's text, `mcp` an MCP call's
   * `{server, tool}`. */
  started(id, kind, command, mcp) {
    if (this.open.size === 0) this.closeTurn();
    this.open.set(id, { kind, command, mcp, at: this.now() });
  }

  /** Tool call `id` ended, `failed` if so. One of `kind` the run never said started counts as
   * instant. */
  ended(id, kind, command, failed = false) {
    const call = this.open.get(id);
    if (!call) {
      if (kind) this.call(kind, command, this.now(), 0);
      return;
    }
    this.open.delete(id);
    const named = call.mcp && { server: call.mcp.server, tool: call.mcp.tool, ...(failed ? { failed } : {}) };
    this.call(call.kind, call.command, call.at, this.now() - call.at, named);
    if (this.open.size === 0) this.turnStart = this.now();
  }

  /** The provider failed a model call and it is tried again, after `waitMs` when rate limited. */
  retried(rateLimited, waitMs) {
    this.retries += 1;
    if (rateLimited && Number.isFinite(waitMs) && waitMs > 0) this.rateLimitWaitMs += waitMs;
  }

  /** When `at` was, in ms since the run started: the agent leaves out time its machine slept. */
  since(at) {
    return Math.max(0, Math.round(at - this.start));
  }

  call(kind, command, at, ms, named) {
    if (this.calls.length >= MAX_TIMED) return;
    const shell = kind === "shell" && typeof command === "string";
    this.calls.push({
      kind,
      ...named,
      ...(shell ? { command: command.slice(0, COMMAND_HEAD) } : {}),
      at: this.since(at),
      ms: Math.max(0, Math.round(ms)),
    });
  }

  closeTurn() {
    if (this.turnStart === undefined) return;
    if (this.turns.length < MAX_TIMED) {
      this.turns.push({
        at: this.since(this.turnStart),
        ms: Math.max(0, Math.round(this.now() - this.turnStart)),
        retries: this.retries,
        rate_limit_wait_ms: Math.round(this.rateLimitWaitMs),
      });
    }
    this.turnStart = undefined;
    this.retries = 0;
    this.rateLimitWaitMs = 0;
  }

  /** What the run spent, for its reply: calls still running count until now. */
  report() {
    for (const id of [...this.open.keys()]) this.ended(id);
    this.closeTurn();
    return { calls: this.calls, turns: this.turns };
  }
}

/** Times Claude's tool calls and retries from the SDK's `message`. */
function timeClaude(timing, message) {
  const content = Array.isArray(message.message?.content) ? message.message.content : [];
  if (message.type === "assistant") {
    for (const block of content) {
      if (block?.type !== "tool_use") continue;
      const kind = claudeToolKind(block.name);
      const command = block.name === "Bash" ? block.input?.command : undefined;
      timing.started(block.id, kind, command, mcpParts(block.name));
    }
  } else if (message.type === "user") {
    for (const block of content) {
      if (block?.type === "tool_result") timing.ended(block.tool_use_id, undefined, undefined, block.is_error === true);
    }
  } else if (message.type === "system" && message.subtype === "api_retry") {
    timing.retried(message.error_status === 429, Number(message.retry_delay_ms));
  }
}

/** Times Codex's tool calls from a streamed `event`. */
function timeCodex(timing, event) {
  const item = event.item;
  const kind = {
    command_execution: "shell",
    file_change: "edit",
    mcp_tool_call: "mcp",
  }[item?.type];
  if (!kind) return;
  if (event.type === "item.started") timing.started(item.id, kind, item.command);
  else if (event.type === "item.completed") timing.ended(item.id, kind, item.command);
}

export async function runClaude(
  { prompt, cwd, model, effort, context, access, mcp, question_only, review_files, images = [], changes = [] },
  abortController,
  { loadSdk = () => import("@anthropic-ai/claude-agent-sdk"), timing = new Timing(), refusedWrites, refusedCommands } = {},
) {
  const { query } = await loadSdk();
  // `max`: the model's largest window, where the SDK lists a larger one for it.
  const larger = context === "max" && model ? claudeLarger(await claudeModels(query, cwd), model) : undefined;
  const servers = claudeMcp(mcp);
  const checkTransportTimeout = mcp?.["proofkin-checks"]?.timeout;
  const level = claudeEffort(effort);
  // Its prompt names its images' paths: it reads them with Read, which a chat question gets
  // for them alone.
  const readsImages = question_only && images.length > 0 ? ["Read"] : [];
  const guard = async (input) => {
    const reason = toolRefusal(cwd, access, input.tool_name, input.tool_input, mcp, question_only, images, changes);
    if (!reason) return {};
    if (refusedWrites && !question_only && CLAUDE_TOOLS[access]?.includes(input.tool_name)
        && ["Edit", "Write", "NotebookEdit"].includes(input.tool_name)) {
      const key = input.tool_name === "NotebookEdit" ? "notebook_path" : "file_path";
      const path = input.tool_input?.[key];
      if (typeof path === "string") refusedWrites.add(path);
    }
    // Proofkin finds which files a denied command writes: it may be denied for one it only reads.
    if (refusedCommands && !question_only && access === "full" && input.tool_name === "Bash") {
      const command = input.tool_input?.command;
      if (typeof command === "string") refusedCommands.add(command);
    }
    if (!question_only) console.error(`  claude: denied ${input.tool_name} (${reason})`);
    return {
      hookSpecificOutput: {
        hookEventName: "PreToolUse",
        permissionDecision: "deny",
        permissionDecisionReason: `denied by proofkin: ${reason}`,
      },
    };
  };
  // MCP results come from outside the task: the model gets them in an envelope.
  const spotlight = async (input) => {
    const parts = mcpParts(input.tool_name);
    if (!parts) return {};
    return {
      hookSpecificOutput: {
        hookEventName: "PostToolUse",
        updatedToolOutput: wrapToolOutput(`mcp:${parts.server}/${parts.tool}`, input.tool_response),
      },
    };
  };
  let result;
  let used;
  for await (const message of query({
    prompt,
    options: {
      cwd,
      model: larger?.value ?? model ?? undefined,
      effort: level,
      // Deny anything not pre-approved; no user/project settings can widen it.
      permissionMode: "dontAsk",
      tools: question_only ? readsImages : review_files ? READ : undefined,
      allowedTools: [...(question_only ? readsImages : CLAUDE_TOOLS[access]), ...servers.allowed],
      disallowedTools: ["WebFetch", "WebSearch", "Task"],
      settingSources: [],
      // Only the owner's servers for this task; never a project's .mcp.json.
      mcpServers: servers.servers,
      // Claude Code's tool timer is session-wide. With checks, use the transport
      // backstop; task-checks itself times only the command after getting a slot.
      env: checkTransportTimeout === undefined ? undefined : {
        ...process.env,
        MCP_TOOL_TIMEOUT: String(checkTransportTimeout),
      },
      strictMcpConfig: true,
      sandbox: claudeSandbox(access),
      abortController,
      // Checks every tool call's paths, including pre-approved tools.
      hooks: { PreToolUse: [{ hooks: [guard] }], PostToolUse: [{ hooks: [spotlight] }] },
    },
  })) {
    // The session's first message says which model answers.
    if (message.type === "system" && message.subtype === "init") used = message.model;
    if (message.type === "result") result = message;
    timeClaude(timing, message);
  }
  if (!result) throw new Error("Claude returned no result");
  if (result.subtype !== "success" || result.is_error) {
    const detail = result.result ?? (result.errors ?? []).join("; ");
    throw new Error(`Claude ${result.subtype}: ${detail}`);
  }
  const window = claudeWindow(result, used) ?? larger?.window;
  const usage = claudeUsage(result);
  return {
    text: result.result,
    model: baseModel(used ?? larger?.value ?? model ?? undefined),
    effort: level,
    usage: usage && window ? { ...usage, context_window: window } : usage,
    context_window: window,
  };
}

/** The context window a Claude query() ran on, in tokens, as its result reports it: the
 * answering model's, else the largest of the models it called. */
export function claudeWindow(result, model) {
  const usage = result?.modelUsage ?? {};
  const own = count(usage[model]?.contextWindow);
  if (own > 0) return own;
  const windows = Object.values(usage).map((m) => count(m?.contextWindow)).filter((n) => n > 0);
  return windows.length > 0 ? Math.max(...windows) : undefined;
}
/** What a Claude query() used, from its result: the tokens of every model it called
 * (cache reads and writes are input too) and its cost estimate. None if it says nothing. */
export function claudeUsage(result) {
  const models = Object.values(result?.modelUsage ?? {});
  if (models.length === 0) return undefined;
  const sum = (key) => models.reduce((n, m) => n + (count(m?.[key]) ?? 0), 0);
  const cached = sum("cacheReadInputTokens");
  const cost = result.total_cost_usd;
  return {
    input_tokens: sum("inputTokens") + cached + sum("cacheCreationInputTokens"),
    cached_input_tokens: cached,
    output_tokens: sum("outputTokens"),
    cost_usd: Number.isFinite(cost) && cost >= 0 ? cost : undefined,
  };
}

/** What a Codex turn used, as it reports it. None if it says nothing. */
export function codexUsage(turn) {
  const usage = turn?.usage;
  if (!usage) return undefined;
  return {
    input_tokens: count(usage.input_tokens),
    cached_input_tokens: count(usage.cached_input_tokens),
    output_tokens: count(usage.output_tokens),
  };
}

/** The model Codex uses when a task names none: `model` at the top of this agent's own
 * `config.toml` (in `CODEX_HOME`), if it sets one. */
export function codexConfigModel(home = process.env.CODEX_HOME ?? join(homedir(), ".codex")) {
  let text;
  try {
    text = readFileSync(join(home, "config.toml"), "utf8");
  } catch {
    return undefined;
  }
  for (const line of text.split(/\r?\n/)) {
    // Keys after a [table] header belong to it, not to the top level.
    if (/^\s*\[/.test(line)) break;
    const found = line.match(/^\s*model\s*=\s*(?:"([^"]+)"|'([^']+)')/);
    if (found) return found[1] ?? found[2];
  }
  return undefined;
}

function spawnCodexQuestion(args, options) {
  // Use the SDK's bundled executable, not a CLI on PATH or the npm launcher:
  // aborting the native child also stops it on Windows.
  const require = createRequire(import.meta.url);
  const { platform, arch } = process;
  const targetOs = { darwin: "apple-darwin", linux: "unknown-linux-musl", win32: "pc-windows-msvc" }[platform];
  const targetArch = { x64: "x86_64", arm64: "aarch64" }[arch];
  if (!targetOs || !targetArch) throw new Error(`Codex does not ship for ${platform}-${arch}`);
  const bundled = createRequire(require.resolve("@openai/codex/package.json"));
  const root = dirname(bundled.resolve(`@openai/codex-${platform}-${arch}/package.json`));
  const vendor = join(root, "vendor", `${targetArch}-${targetOs}`);
  const name = platform === "win32" ? "codex.exe" : "codex";
  const binary = [join(vendor, "bin", name), join(vendor, "codex", name)].find(existsSync);
  if (!binary) throw new Error("Bundled Codex executable not found; run proofkin setup");
  return spawn(binary, args, options);
}

async function codexSessionModel(thread, startedAt) {
  if (typeof thread !== "string" || !/^[a-f0-9-]{36}$/i.test(thread)) return undefined;
  // Exec's JSON events need not name the model. Read the turn metadata for this
  // invocation, never config.toml (which a question doesn't load).
  const home = process.env.CODEX_HOME ?? join(homedir(), ".codex");
  for (const offset of [0, -1, 1]) {
    const date = new Date(startedAt + offset * 86_400_000).toISOString().slice(0, 10).split("-");
    const dir = join(home, "sessions", ...date);
    try {
      const files = await readdir(dir);
      const file = files.find((name) => name.startsWith("rollout-") && name.endsWith(`-${thread}.jsonl`));
      if (!file) continue;
      const rollout = await readFile(join(dir, file), "utf8");
      for (const line of rollout.split(String.fromCharCode(10))) {
        if (!line.trim()) continue;
        const entry = JSON.parse(line);
        if (entry.type === "turn_context" && typeof entry.payload?.model === "string") return entry.payload.model;
      }
    } catch (error) {
      if (error.code !== "ENOENT") console.error("codex: could not read the question's model metadata");
    }
  }
  return undefined;
}

const REVIEW_FILE = /^(?:patches\/[A-Za-z0-9_-][A-Za-z0-9_.-]{0,63}\.diff|results\/[A-Za-z0-9_-][A-Za-z0-9_.-]{0,63}\.md)$/;
const REVIEW_CHUNK_BYTES = 16_384;

async function readReviewFile(cwd, { path, offset = 0 } = {}) {
  if (typeof path !== "string" || !REVIEW_FILE.test(path) || pathRefusal(cwd, path)) {
    throw new Error("read only the listed patches and results in the review folder");
  }
  if (!Number.isSafeInteger(offset) || offset < 0) throw new Error("offset must be a nonnegative byte index");
  const file = await open(join(cwd, path), "r");
  try {
    const stat = await file.stat();
    if (!stat.isFile() || offset > stat.size) throw new Error("not a file or offset past the end");
    const buffer = Buffer.alloc(REVIEW_CHUNK_BYTES + 1);
    const { bytesRead } = await file.read(buffer, 0, buffer.length, offset);
    let length = Math.min(bytesRead, REVIEW_CHUNK_BYTES);
    // Leave the next UTF-8 character for the next chunk rather than splitting it.
    if (length < bytesRead) {
      while ((buffer[length] & 0xc0) === 0x80) length--;
    }
    const end = offset + length;
    const next = end < stat.size ? `Continue at offset ${end}.` : "End of file.";
    return [
      { type: "text", text: `Read bytes ${offset} to ${end} (exclusive) of ${stat.size}. ${next}` },
      { type: "text", text: externalContent(path, buffer.toString("utf8", 0, length), false) },
    ];
  } finally {
    await file.close();
  }
}

// Without a shell Codex needs a local MCP tool to read its review files.
async function serveReviewFiles(cwd) {
  const tool = {
    name: "read_review_file",
    description: "Read a chunk of a listed sign-off review file. Continue at the returned offset until EOF.",
    inputSchema: {
      type: "object",
      properties: { path: { type: "string" }, offset: { type: "integer", minimum: 0 } },
      required: ["path"],
      additionalProperties: false,
    },
  };
  for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
    const { id, method, params } = JSON.parse(line);
    if (id === undefined) continue; // Notifications have no reply.
    const response = { jsonrpc: "2.0", id };
    if (method === "initialize") {
      response.result = {
        protocolVersion: "2024-11-05",
        capabilities: { tools: {} },
        serverInfo: { name: "proofkin-review-files", version: "1" },
      };
    } else if (method === "tools/list") {
      response.result = { tools: [tool] };
    } else if (method === "ping") {
      response.result = {};
    } else if (method === "tools/call" && params?.name === tool.name) {
      try {
        response.result = { content: await readReviewFile(cwd, params.arguments) };
      } catch (error) {
        response.result = { isError: true, content: [{ type: "text", text: error.message }] };
      }
    } else {
      response.error = { code: -32601, message: "Tool or method not available" };
    }
    reply(response);
  }
}

async function runCodexQuestion({ prompt, cwd, model, effort, review_files, images = [] }, signal, launch) {
  // The SDK exposes configuration overrides, but --ignore-user-config is an exec
  // flag. Overrides alone merge with the user's MCP servers, hooks and other settings.
  // Each image goes with Codex's own --image option, before a flag ends its values.
  const args = ["exec", "--json", "--ignore-user-config", "--cd", cwd, "--skip-git-repo-check",
    ...images.flatMap((path) => ["--image", path]),
    "--sandbox", "read-only", "-c", 'approval_policy="never"',
    "-c", 'cli_auth_credentials_store="file"',
    "-c", 'web_search="disabled"', "-c", "sandbox_workspace_write.network_access=false",
    "-c", "features.shell_tool=false", "-c", "features.unified_exec=false",
    "-c", "features.apply_patch_freeform=false"];
  if (review_files) {
    const reader = [fileURLToPath(import.meta.url), "--review-files", cwd];
    args.push(
      "-c", "features.apps=false",
      "-c", `mcp_servers.review_files.command=${JSON.stringify(process.execPath)}`,
      "-c", `mcp_servers.review_files.args=${JSON.stringify(reader)}`,
      "-c", "mcp_servers.review_files.required=true",
    );
  }
  if (model) args.push("--model", model);
  if (effort) args.push("-c", `model_reasoning_effort=${JSON.stringify(effort)}`);
  args.push("-"); // Pass the question as stdin, never as an option or a shell command.

  const startedAt = Date.now();
  const child = launch(args, { cwd, signal, windowsHide: true, stdio: ["pipe", "pipe", "pipe"] });
  const closed = new Promise((resolve) => child.once("close", resolve));
  let spawnError, inputError, stderr = "";
  child.on("error", (error) => { spawnError = error; });
  child.stdin.on("error", (error) => { inputError = error; });
  child.stderr.setEncoding("utf8").on("data", (text) => { stderr = (stderr + text).slice(-8192); });
  child.stdin.end(prompt);

  let thread, reportedModel, usage, failure, finalResponse = "";
  const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
  try {
    for await (const line of lines) {
      if (!line) continue;
      const event = JSON.parse(line);
      switch (event.type) {
        case "thread.started":
          thread = event.thread_id;
          break;
        case "turn.started":
          reportedModel = typeof event.model === "string" ? event.model : undefined;
          break;
        case "item.completed":
          if (event.item.type === "agent_message") finalResponse = event.item.text;
          break;
        case "turn.completed":
          usage = event.usage;
          break;
        case "turn.failed":
          failure = event.error.message;
          break;
      }
    }
    const code = await closed;
    signal.throwIfAborted();
    if (spawnError) throw spawnError;
    if (failure) throw new Error(failure);
    if (code !== 0) throw new Error(stderr.trim() || `Codex exited (${code})`);
    if (inputError) throw inputError;
    const used = reportedModel || model || await codexSessionModel(thread, startedAt);
    return { text: finalResponse, model: used, effort: effort ?? undefined, usage: codexUsage({ usage }) };
  } finally {
    lines.close();
    if (child.exitCode === null && child.signalCode === null) child.kill();
  }
}

let codex;
export async function runCodex(request, abortController, {
  launch = spawnCodexQuestion,
  loadSdk = () => import("@openai/codex-sdk"),
  timing = new Timing(),
} = {}) {
  const { prompt, cwd, model, effort, access, mcp, question_only, images = [] } = request;
  if (Object.keys(mcp ?? {}).length > 0) throw new Error("Codex tasks can't use MCP servers here");
  if (request.review_files && (access !== "read-only" || !question_only)) {
    throw new Error("a Codex sign-off review requires a shell-free, read-only session");
  }
  if (question_only) return runCodexQuestion(request, abortController.signal, launch);
  const { Codex } = await loadSdk();
  codex ??= new Codex({
    // Credentials live in this agent's own CODEX_HOME (set by proofkin), never the OS keyring.
    config: { cli_auth_credentials_store: "file" },
  });
  // Codex runs each model on its own context window: its SDK takes none, so the task's
  // `context` changes nothing here.
  const thread = codex.startThread({
    workingDirectory: cwd,
    model: model ?? undefined,
    modelReasoningEffort: effort ?? undefined,
    sandboxMode: CODEX_SANDBOX[access],
    approvalPolicy: "never",
    networkAccessEnabled: false,
    webSearchMode: "disabled",
    skipGitRepoCheck: true,
  });
  // Its images go as the SDK's local images, which it gives the CLI with --image.
  const input = images.length === 0
    ? prompt
    : [{ type: "text", text: prompt }, ...images.map((path) => ({ type: "local_image", path }))];
  const turn = await codexTurn(thread, input, abortController.signal, timing);
  return {
    text: turn.finalResponse,
    model: model ?? codexConfigModel(),
    effort: effort ?? undefined,
    usage: codexUsage(turn),
  };
}

/** Runs Codex's turn on `thread`, timing its tool calls from its events where the SDK streams
 * them: the final response and usage as `thread.run` gives them, failing only on `turn.failed`
 * as it does. An `error` event is a stream error Codex retries itself, counted as a retry. */
async function codexTurn(thread, input, signal, timing) {
  if (typeof thread.runStreamed !== "function") return thread.run(input, { signal });
  const { events } = await thread.runStreamed(input, { signal });
  let finalResponse = "";
  let usage = null;
  for await (const event of events) {
    timeCodex(timing, event);
    if (event.type === "item.completed" && event.item?.type === "agent_message") {
      finalResponse = event.item.text;
    } else if (event.type === "turn.completed") {
      usage = event.usage;
    } else if (event.type === "turn.failed") {
      throw new Error(event.error?.message ?? "Codex turn failed");
    } else if (event.type === "error") {
      timing.retried(false);
    }
  }
  return { finalResponse, usage };
}

const PROVIDERS = { claude: runClaude, codex: runCodex };
/** Abort controllers of running requests, by id. */
const running = new Map();

function reply(message) {
  process.stdout.write(JSON.stringify(message) + "\n");
}

async function handle(line) {
  let request;
  try {
    request = JSON.parse(line);
  } catch {
    console.error(`bridge: ignoring malformed line: ${line}`);
    return;
  }
  if (request.cancel !== undefined) {
    // {"cancel": id}: the agent dropped the task; stop the model run.
    running.get(request.cancel)?.abort();
    return;
  }
  const { id, provider, access } = request;
  if (request.features !== undefined) {
    reply({ id, ok: true, text: FEATURES.join(" ") });
    return;
  }
  const controller = new AbortController();
  running.set(id, controller);
  const timing = new Timing();
  const refusedWrites = request.record_refusals ? new Set() : undefined;
  const refusedCommands = request.record_refusals ? new Set() : undefined;
  const refusals = () => ({
    refused_writes: refusedWrites?.size ? [...refusedWrites] : undefined,
    refused_commands: refusedCommands?.size ? [...refusedCommands] : undefined,
  });
  try {
    const run = PROVIDERS[provider];
    if (!run) throw new Error(`unknown provider: ${provider}`);
    if (!CLAUDE_TOOLS[access]) throw new Error(`unknown access: ${access}`);
    if (request.review_files && (access !== "read-only" || Object.keys(request.mcp ?? {}).length)) {
      throw new Error("sign-off reviews can only read files in their review folder");
    }
    const { text, model, effort, usage, context_window, context_tier } = await run(
      request, controller, { timing, refusedWrites, refusedCommands },
    );
    reply({
      id, ok: true, text, model: model || undefined, effort: effort || undefined, usage, context_window, context_tier,
      timing: timing.report(),
      ...refusals(),
    });
  } catch (err) {
    reply({
      id,
      ok: false,
      error: controller.signal.aborted ? "cancelled" : String(err?.message ?? err),
      timing: timing.report(),
      ...refusals(),
    });
  } finally {
    running.delete(id);
  }
}

// Tests import this module for its policy functions and set PROOFKIN_BRIDGE_IMPORT_ONLY.
if (process.argv[2] === "--review-files") {
  await serveReviewFiles(process.argv[3]);
} else if (!process.env.PROOFKIN_BRIDGE_IMPORT_ONLY && !process.env.P2PAGENTS_BRIDGE_IMPORT_ONLY) {
  createInterface({ input: process.stdin }).on("line", (line) => {
    if (line.trim()) handle(line);
  });
}
