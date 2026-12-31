// A stand-in for gh 2.108 whose sign-ins expire and renew (issue #4634), on a clock the test
// sets. Run as `node expiring_gh.cjs <dir> <gh arguments>`; tests/common/expiring_gh.rs sets
// <dir> up and runs it.
//
// <dir>/settings.json: {
//   now: the clock, in seconds,
//   near_s: an access token this close to its expiry is renewed too,
//   lifetime_s: how long a renewed token lasts,
//   slow_ms: how long a renewal takes,
//   expiring_credentials: "enabled", "disabled", or null for a gh that doesn't know the setting,
//   sends_expiry: whether GitHub's answers have the token's expiry in a header,
//   push_fails_after_s: when not 0, the next push takes this many seconds of the clock and then
//     fails on GitHub's side
// }
// <dir>/accounts/<host>__<login>.json: what gh keeps of a sign-in: { host, login, active,
//   token, expires_at (null: never), generation, refused }
// <dir>/server/<host>__<login>: the generation GitHub takes. A renewal raises it at once, and
//   gh keeps the new credential only slow_ms later: one that is ended in between, or runs beside
//   another, loses the sign-in, as the real one does.
// <dir>/refreshing/<host>__<login>.<pid>: a renewal that runs, or was ended.
// <dir>/events.jsonl: what happened, without tokens.
//
// `auth token` and `auth status` renew an expired or near-expiry sign-in before they answer,
// unless given --no-refresh. A refused renewal names the old token in its error, so a caller
// that repeats gh's words unredacted is caught. `fake report` prints the counts as JSON.
//
// `fake git push …` stands in for git and GitHub's git server: it takes only the token gh keeps
// for an account now, unexpired, from the header git's environment sets.
const fs = require('fs');
const path = require('path');

const [dir, ...args] = process.argv.slice(2);
const at = (...parts) => path.join(dir, ...parts);
const settings = JSON.parse(fs.readFileSync(at('settings.json'), 'utf8'));

const note = (event) => fs.appendFileSync(at('events.jsonl'), `${JSON.stringify(event)}\n`);
const fail = (message, code = 1) => {
  process.stderr.write(`${message}\n`);
  process.exit(code);
};
const option = (...names) => {
  const i = args.findIndex((arg) => names.includes(arg));
  return i < 0 ? undefined : args[i + 1];
};
const sleep = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
const replace = (file, text) => {
  const temp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(temp, text);
  fs.renameSync(temp, file);
};
const nameOf = (account) => `${account.host}__${account.login}`.toLowerCase();
const accountFile = (name) => at('accounts', `${name}.json`);
const readAccount = (name) => JSON.parse(fs.readFileSync(accountFile(name), 'utf8'));
const accounts = () =>
  fs
    .readdirSync(at('accounts'))
    .filter((file) => file.endsWith('.json'))
    .sort()
    .map((file) => readAccount(file.slice(0, -'.json'.length)));
const tokenOf = (account, generation) =>
  `gho_${account.login.replace(/[^A-Za-z0-9]/g, '')}${String(generation).padStart(32, '0')}`;
const expired = (account) => account.expires_at !== null && account.expires_at <= settings.now;
const runs = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return e.code === 'EPERM';
  }
};

// The account after renewing its sign-in where due, with `error` when that failed.
function renewed(account) {
  const due = account.expires_at !== null && account.expires_at - settings.near_s <= settings.now;
  if (args.includes('--no-refresh')) {
    note({ event: 'no_refresh' });
    return account;
  }
  if (!due) return account;
  const name = nameOf(account);
  const marker = `${name}.${process.pid}`;
  fs.writeFileSync(at('refreshing', marker), '');
  note({ event: 'refresh', account: name });
  const others = fs
    .readdirSync(at('refreshing'))
    .filter((file) => file !== marker && file.startsWith(`${name}.`))
    .filter((file) => runs(Number(file.slice(name.length + 1))));
  if (others.length > 0) note({ event: 'overlap', account: name });
  const server = at('server', name);
  let after = account;
  if (account.refused || Number(fs.readFileSync(server, 'utf8')) !== account.generation) {
    sleep(settings.slow_ms);
    after = { ...account, error: `failed to refresh ${account.token}: bad_refresh_token` };
  } else {
    const generation = account.generation + 1;
    replace(server, String(generation));
    sleep(settings.slow_ms);
    after = {
      ...account,
      generation,
      token: tokenOf(account, generation),
      expires_at: settings.now + settings.lifetime_s,
    };
    replace(accountFile(name), JSON.stringify(after));
  }
  fs.unlinkSync(at('refreshing', marker));
  return after;
}

function authToken() {
  note({ event: 'asked', command: 'token' });
  const host = option('--hostname', '-h') ?? 'github.com';
  const login = option('--user', '-u');
  const found = accounts().find(
    (a) => a.host === host && (login ? a.login.toLowerCase() === login.toLowerCase() : a.active),
  );
  if (!found) fail(`no oauth token found for ${host}${login ? ` account ${login}` : ''}`);
  const account = renewed(found);
  // A token that hasn't expired yet still works when its renewal is refused.
  if (account.error && expired(account)) fail(account.error);
  process.stdout.write(`${account.token}\n`);
}

function authStatus() {
  note({ event: 'asked', command: 'status' });
  if (option('--json') !== 'hosts') fail('the fake gh knows only `auth status --json hosts`', 2);
  const hosts = {};
  let failed = false;
  for (const kept of accounts()) {
    const account = renewed(kept);
    const bad = Boolean(account.error) && expired(account);
    failed ||= bad;
    (hosts[account.host] ??= []).push({
      state: bad ? 'error' : 'success',
      active: account.active,
      host: account.host,
      login: account.login,
      tokenSource: 'keyring',
      scopes: 'gist, read:org, repo',
      gitProtocol: 'https',
    });
  }
  process.stdout.write(`${JSON.stringify({ hosts })}\n`);
  if (failed) process.exitCode = 1;
}

function configGet(key) {
  if (key !== 'expiring_credentials' || settings.expiring_credentials === null) {
    fail(`could not find key "${key}"`);
  }
  process.stdout.write(`${settings.expiring_credentials}\n`);
}

function api() {
  const token = process.env.GH_TOKEN;
  if (!token) fail('the fake gh answers `api` only for the token in GH_TOKEN', 2);
  if (!args.includes('--include')) fail('the fake gh knows only `api --include`', 2);
  const host = option('--hostname') ?? 'github.com';
  const account = accounts().find((a) => a.host === host && a.token === token && !expired(a));
  if (!account) {
    process.stdout.write('HTTP/2.0 401 Unauthorized\r\n\r\n{"message":"Bad credentials"}');
    fail('gh: Bad credentials (HTTP 401)');
  }
  note({ event: 'called', by: `${account.login} ${account.generation}` });
  let headers = 'HTTP/2.0 200 OK\r\nContent-Type: application/json; charset=utf-8\r\n';
  if (settings.sends_expiry && account.expires_at !== null) {
    const expiry = new Date(account.expires_at * 1000).toISOString();
    headers += `Github-Authentication-Token-Expiration: ${expiry.slice(0, 10)} `;
    headers += `${expiry.slice(11, 19)} UTC\r\n`;
  }
  const { login } = account;
  const answer = args[1] === 'graphql' ? { data: { viewer: { login } } } : { login };
  process.stdout.write(`${headers}\r\n${JSON.stringify(answer)}`);
}

function git() {
  if (!args.includes('push')) fail(`the fake git doesn't know \`${args.slice(2).join(' ')}\``, 2);
  let account;
  for (let i = 0; i < Number(process.env.GIT_CONFIG_COUNT ?? 0); i++) {
    const [, host] =
      /^http\.https:\/\/(.+)\/\.extraheader$/.exec(process.env[`GIT_CONFIG_KEY_${i}`]) ?? [];
    const [, sent] = /^AUTHORIZATION: basic (.+)$/i.exec(process.env[`GIT_CONFIG_VALUE_${i}`]) ?? [];
    if (!host || !sent) continue;
    const token = Buffer.from(sent, 'base64').toString().replace('x-access-token:', '');
    account = accounts().find((a) => a.host === host && a.token === token && !expired(a));
  }
  if (!account) fail('fatal: Authentication failed', 128);
  if (settings.push_fails_after_s > 0) {
    const now = settings.now + settings.push_fails_after_s;
    replace(at('settings.json'), JSON.stringify({ ...settings, now, push_fails_after_s: 0 }));
    fail(' ! [remote rejected] main -> main (fatal error in commit_refs_rules)');
  }
  note({ event: 'pushed', by: `${account.login} ${account.generation}` });
}

function report() {
  const events = fs
    .readFileSync(at('events.jsonl'), 'utf8')
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line));
  const count = (event) => events.filter((e) => e.event === event).length;
  const by = (event) => events.filter((e) => e.event === event).map((e) => e.by);
  const pids = fs.readdirSync(at('refreshing')).map((file) => Number(file.split('.').pop()));
  const running = pids.filter(runs).length;
  const counts = {
    asked: count('asked'),
    refreshes: count('refresh'),
    overlaps: count('overlap'),
    no_refresh: count('no_refresh'),
    running,
    killed: pids.length - running,
    called: by('called'),
    pushed: by('pushed'),
  };
  process.stdout.write(JSON.stringify(counts));
}

const command = args.slice(0, 2).join(' ');
if (command === 'auth token') authToken();
else if (command === 'auth status') authStatus();
else if (command === 'config get') configGet(args[2]);
else if (args[0] === 'api') api();
else if (command === 'fake report') report();
else if (command === 'fake git') git();
else fail(`the fake gh doesn't know \`gh ${args.join(' ')}\``, 2);
