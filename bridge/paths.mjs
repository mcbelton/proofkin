// The names and folders the bridge's checks of paths and shell commands share. Same rules as
// src/llm/policy.rs.
import { existsSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { basename, extname, isAbsolute, join, relative, resolve, sep } from "node:path";

const SENSITIVE_DIRS = [".ssh", ".gnupg", ".aws", ".azure", ".kube", ".docker", ".p2pagents", ".copilot"];
const SENSITIVE_FILES = [
  ".env", ".envrc", ".npmrc", ".yarnrc.yml", ".pypirc", ".netrc", "_netrc", ".pgpass",
  ".git-credentials", ".htpasswd", "credentials", "credentials.json", "secrets.json",
  "secrets.yaml", "secrets.yml", "secrets.toml",
];
const SENSITIVE_EXTENSIONS = ["pem", "key", "p12", "pfx", "jks", "keystore", "kdbx", "ppk", "gpg", "asc"];
const TEMPLATE_SUFFIXES = [".example", ".sample", ".template", ".dist"];
// A repository's folder for Proofkin's plan conventions and skills: readable, but a task changes
// a file there only when its step names it.
export const REPOSITORY_DIR = ".proofkin";
// The folder of Proofkin's home that holds its profiles.
export const PROFILES_DIR = "profiles";
// The folder in a task's workspace that its shell's TMP and TEMP point at.
export const TEMP_DIR = ".proofkin-tmp";
// The folder of Copilot sessions' long tool outputs: no Claude session's to read (#4836).
export const PRIVATE_OUTPUTS = ".proofkin-outputs";

/** Resolves symlinks on the existing part of `path`. */
export function real(path) {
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

/** Whether the path of the names `parts` is a credential file, or in a folder of them. */
export function sensitive(parts) {
  const names = parts.map((p) => p.toLowerCase());
  if (names.some((n) => SENSITIVE_DIRS.includes(n) || n.startsWith("id_rsa"))) return true;
  const file = names.at(-1) ?? "";
  if (SENSITIVE_FILES.includes(file)) return true;
  if (file.startsWith(".env.") && !TEMPLATE_SUFFIXES.some((s) => file.endsWith(s))) return true;
  if (["id_dsa", "id_ecdsa", "id_ed25519"].some((k) => file.startsWith(k))) return true;
  return SENSITIVE_EXTENSIONS.includes(extname(file).slice(1));
}

/**
 * The folders of Proofkin's profiles, which hold their tokens and keys, refused by their own
 * paths (as profile_folders in src/llm/policy.rs): `~/.proofkin`, and `PROOFKIN_HOME` and the
 * profiles folder wherever they are. Links in them are resolved.
 */
export function profileFolders() {
  const current = join(homedir(), ".proofkin");
  const legacy = join(homedir(), ".p2pagents");
  const set = process.env.PROOFKIN_HOME || process.env.P2PAGENTS_HOME;
  const root = resolve(set || (!existsSync(current) && existsSync(legacy) ? legacy : current));
  return [current, root, join(root, PROFILES_DIR)].map(real);
}

/** The names of the absolute path `path` from `folder`, or null if it isn't `folder` or in it. */
export function namesFrom(folder, path) {
  const rel = relative(folder, path);
  if (rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel)) return null;
  return rel === "" ? [] : rel.split(sep);
}

/** Whether `path` is `folder` or lies in it, regardless of case. */
export function within(path, folder) {
  return namesFrom(folder.toLowerCase(), path.toLowerCase()) !== null;
}

/**
 * Whether `target`, a resolved path, is in one of Proofkin's profile folders (`folders`), or among
 * the long outputs of Copilot sessions. A path of the workspace `root` isn't for a folder that the
 * workspace itself is in: a worktree in a PROOFKIN_HOME of its own works on its files, but not on
 * those outputs.
 */
export function inProfile(root, target, folders = profileFolders()) {
  if (target.toLowerCase().split(sep).includes(PRIVATE_OUTPUTS)) return true;
  const own = namesFrom(root, target) !== null;
  return folders.some((folder) => within(target, folder) && !(own && within(root, folder)));
}
