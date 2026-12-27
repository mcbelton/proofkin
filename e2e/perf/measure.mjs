// The web UI performance check's measurements (#3185, part of #3186), apart from the browser
// that makes them, so tests can feed them events of their own (tests/perf_budgets.test.cjs):
//
// - NetworkLog: the page's requests to the agent, from the DevTools protocol's Network events,
//   each with its bytes on the wire as they arrive, so a window of time counts only the bytes
//   that came in it, a live stream's included; by endpoint, ids as :id;
// - analyzeTrace: a Chromium trace of the page's main thread: its tasks, the long ones named by
//   the page's functions that ran them (from the trace's CPU profile samples), and the time it
//   spent on script, style, layout and paint;
// - interactiveAt: the time to first interaction, from when the page is ready and its long tasks;
// - windowResult and liveResult: one window's numbers, as the report reads them.
//
// Times are milliseconds and bytes are bytes, whatever the source's own units.

/** The trace's categories: tasks and what ran in them, user timing (navigationStart), and the
 * CPU profile's samples that name a long task's functions. */
export const TRACE_CATEGORIES = [
  "toplevel",
  "devtools.timeline",
  "disabled-by-default-devtools.timeline",
  "disabled-by-default-devtools.timeline.frame",
  "v8.execute",
  "blink.user_timing",
  "loading",
  "disabled-by-default-v8.cpu_profiler",
];

/** A task on the main thread longer than this is a long task, as the Long Tasks API counts. */
export const LONG_TASK_MS = 50;

/** The Network events NetworkLog reads. */
export const NETWORK_EVENTS = [
  "Network.requestWillBeSent",
  "Network.responseReceived",
  "Network.dataReceived",
  "Network.loadingFinished",
  "Network.loadingFailed",
];

const ID = /^(\d+|[0-9a-f]{8,}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|\d{8}-\d{6}-[0-9a-f]+)$/i;

/** A request's endpoint as the report names it: its method and path, without its query, each
 * id in the path (a number, a hexadecimal id, a UUID or a run's id) as :id. */
export function endpointOf(method, url) {
  const { pathname } = new URL(url);
  return `${method} ${pathname.split("/").map((part) => (ID.test(part) ? ":id" : part)).join("/")}`;
}

const COMPRESSIBLE = /^(text\/|application\/(javascript|x-javascript|json|manifest\+json|xml)|image\/svg\+xml)/i;

function lowerKeys(headers = {}) {
  return Object.fromEntries(Object.entries(headers).map(([name, value]) => [name.toLowerCase(), String(value)]));
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * The page's requests to the agent's origin, from the Network events of a DevTools session
 * (attach) or given one by one (handle). Each request keeps the bytes that came for it as
 * [time, bytes] chunks: its headers when its response comes, each part of its body as it
 * arrives, and at its end what the browser counted that the parts didn't. `now` is the clock the
 * times are on (milliseconds); a test gives its own.
 */
export class NetworkLog {
  constructor(origin, now = () => performance.now()) {
    this.origin = new URL(origin).origin;
    this.now = now;
    this.requests = new Map();
    this.lastApi = -Infinity;
  }

  attach(cdp) {
    for (const event of NETWORK_EVENTS) cdp.on(event, (params) => this.handle(event, params));
  }

  handle(event, params) {
    const at = this.now();
    if (event === "Network.requestWillBeSent") {
      let url;
      try {
        url = new URL(params.request.url);
      } catch {
        return;
      }
      if (url.origin !== this.origin) return;
      const known = this.requests.get(params.requestId);
      if (known) {
        // A redirect keeps its id: the request goes on at its new address.
        Object.assign(known, { url: url.href, path: url.pathname, endpoint: endpointOf(known.method, url.href) });
        return;
      }
      const api = url.pathname.startsWith("/api/");
      const request = {
        id: params.requestId, method: params.request.method, url: url.href, path: url.pathname,
        endpoint: endpointOf(params.request.method, url.href), api, type: params.type ?? "",
        start: at, timestamp: params.timestamp, end: null, ms: null, bytes: 0, chunks: [], status: null, mime: "", headers: {},
        stream: params.type === "EventSource", failed: false,
      };
      this.requests.set(params.requestId, request);
      if (api) this.lastApi = at;
      return;
    }
    const request = this.requests.get(params.requestId);
    if (!request) return;
    if (event === "Network.responseReceived") {
      const { response } = params;
      request.status = response.status;
      request.mime = response.mimeType ?? "";
      request.headers = lowerKeys(response.headers);
      if (request.mime === "text/event-stream") request.stream = true;
      this.add(request, at, (response.encodedDataLength ?? 0) - request.bytes);
    } else if (event === "Network.dataReceived") {
      this.add(request, at, params.encodedDataLength ?? 0);
    } else if (event === "Network.loadingFinished") {
      this.add(request, at, (params.encodedDataLength ?? 0) - request.bytes);
      request.end = at;
    } else if (event === "Network.loadingFailed") {
      request.end = at;
      request.failed = true;
    }
    // Time the stream's opening, not its lifetime. Use Chromium's clock so a backlog
    // of DevTools messages in the test runner can't hide or invent a slow answer.
    if (request.ms === null && (request.end !== null || (request.stream && request.status !== null))) {
      request.answeredAt = at;
      request.ms = params.timestamp === undefined || request.timestamp === undefined
        ? at - request.start
        : (Math.round(params.timestamp * 1e6) - Math.round(request.timestamp * 1e6)) / 1000;
      if (request.api) this.lastApi = at;
    }
  }

  add(request, at, bytes) {
    if (!(bytes > 0)) return;
    request.bytes += bytes;
    request.chunks.push([at, bytes]);
  }

  /** API requests still waiting for their answer, including streams not yet open. */
  inFlight() {
    let n = 0;
    for (const r of this.requests.values()) if (r.api && r.ms === null) n += 1;
    return n;
  }

  /**
   * Waits until no API request is in flight and none started or ended for `quiet` ms, from
   * `since` on, or until `cap` ms have passed since then. Returns { at, capped }: `at` is when the
   * last request ended (or `since`, if none came), or the time the cap was reached.
   */
  async waitForQuiet({ since = this.now(), quiet = 1000, cap = 20000, poll = 100 } = {}) {
    for (;;) {
      const now = this.now();
      const last = Math.max(since, this.lastApi);
      if (this.inFlight() === 0 && now - last >= quiet) return { at: last, capped: false };
      if (now - since >= cap) return { at: now, capped: true };
      await sleep(poll);
    }
  }

  /** Read Chromium's copy after the measured window, not a second request to the boss.
   * Keep each pair together: the longest wait needn't be on the slowest read. */
  async readStateTimings(cdp, from, to) {
    for (const r of this.requests.values()) {
      if (r.endpoint !== "GET /api/state" || r.start < from || r.start > to
          || r.failed || r.ms === null || r.answeredAt > to || r.status >= 400) continue;
      // A conditional 304 has no JSON. Charge its whole time rather than guessing a wait.
      if (r.status === 304) {
        r.state = { ms: r.ms, own_ms: null, refresh_wait_ms: null, refresh_in_flight: null };
        continue;
      }
      try {
        const { body, base64Encoded } = await cdp.send("Network.getResponseBody", { requestId: r.id });
        const answer = JSON.parse(base64Encoded ? Buffer.from(body, "base64").toString("utf8") : body);
        const wait = answer.state_refresh_wait_ms;
        if (!Number.isFinite(wait) || wait < 0 || wait > r.ms) throw new Error("invalid state_refresh_wait_ms");
        const active = answer.state_refresh_in_flight;
        if (typeof active !== "boolean") throw new Error("invalid state_refresh_in_flight");
        r.state = { ms: r.ms, own_ms: r.ms - wait, refresh_wait_ms: wait, refresh_in_flight: active };
      } catch (err) {
        r.timingError = `could not measure refresh wait: ${err.message}`;
      }
    }
  }

  /**
   * What the requests `filter` keeps cost from `from` to `to`: the requests that started then,
   * the bytes that came then (a stream opened before counts what it sent in the window), and
   * each endpoint's share, most bytes first, with its slowest answer (`ms`). At the quiet
   * cap an unfinished request has only a lower bound, not a zero-duration answer.
   */
  usage(from, to, filter = (r) => r.api) {
    const endpoints = new Map();
    let requests = 0;
    let bytes = 0;
    for (const r of this.requests.values()) {
      if (!filter(r)) continue;
      const started = r.start >= from && r.start <= to;
      let got = 0;
      for (const [at, n] of r.chunks) if (at >= from && at <= to) got += n;
      if (!started && got === 0) continue;
      const e = endpoints.get(r.endpoint) ?? { endpoint: r.endpoint, requests: 0, bytes: 0, ms: 0 };
      if (started) {
        e.requests += 1;
        requests += 1;
        if (r.failed || r.status >= 400) e.failure = r.failed ? "request failed" : `HTTP ${r.status}`;
        if (r.timingError) e.failure = r.timingError;
        if (r.state) (e.state_answers ??= []).push(r.state);
        // A request can finish while we collect the trace and bodies after the quiet cap.
        if (r.ms === null || r.answeredAt > to) e.pending_ms = Math.max(e.pending_ms ?? 0, to - r.start);
        else e.ms = Math.max(e.ms, r.ms);
      }
      e.bytes += got;
      bytes += got;
      endpoints.set(r.endpoint, e);
    }
    const list = [...endpoints.values()].sort((a, b) => b.bytes - a.bytes || b.requests - a.requests);
    return { requests, bytes, endpoints: list };
  }

  /** The page's own files (not the API) that started from `from` to `to` and were answered. */
  staticFiles(from, to) {
    return [...this.requests.values()]
      .filter((r) => !r.api && r.status !== null && r.start >= from && r.start <= to)
      .map(staticFile);
  }
}

/** The first state read on the page opened immediately after a change, not the slowest. */
export function afterChange(usage) {
  const state = usage.endpoints.find((e) => e.endpoint === "GET /api/state");
  const first = state?.failure || state?.pending_ms != null ? null : state?.state_answers?.[0];
  return { refresh_wait_ms: first?.refresh_wait_ms ?? null, state };
}

/**
 * A static file as the report shows it: whether it came compressed (judged only for types that
 * compress, `compressed` null for the others, such as images) and whether the browser may keep
 * it: not no-store, and either fresh for a while (max-age above 0 or immutable, without
 * no-cache) or with a validator (ETag or Last-Modified) that lets the browser ask again for
 * nothing but a 304.
 */
export function staticFile(r) {
  const h = r.headers ?? {};
  const encoding = h["content-encoding"] ?? "";
  const cacheControl = h["cache-control"] ?? "";
  const compressible = COMPRESSIBLE.test(r.mime ?? "");
  const maxAge = /max-age=(\d+)/i.exec(cacheControl);
  const fresh = ((maxAge && Number(maxAge[1]) > 0) || /\bimmutable\b/i.test(cacheControl)) && !/\bno-cache\b/i.test(cacheControl);
  const validator = Boolean(h.etag || h["last-modified"]);
  return {
    path: r.path, type: r.mime ?? "", status: r.status, bytes: r.bytes, encoding, cache_control: cacheControl,
    etag: h.etag ?? "", compressible,
    compressed: compressible ? /\b(br|gzip|zstd|deflate)\b/i.test(encoding) : null,
    cached: !/\bno-store\b/i.test(cacheControl) && (Boolean(fresh) || validator),
  };
}

/** The static files' summary: each file, and how many aren't compressed or cached. */
export function staticSummary(files) {
  return {
    files,
    uncompressed: files.filter((f) => f.compressed === false).length,
    uncached: files.filter((f) => !f.cached).length,
  };
}

const CATEGORY = new Map([
  ...["FunctionCall", "EvaluateScript", "v8.evaluateModule", "TimerFire", "EventDispatch", "FireAnimationFrame",
    "FireIdleCallback", "RunMicrotasks", "v8.compile", "v8.compileModule", "V8.CompileCode", "v8.produceCache",
    "v8.produceModuleCache", "v8.run", "v8.callFunction", "V8.Execute", "XHRReadyStateChange", "XHRLoad", "MajorGC",
    "MinorGC", "V8.GCScavenger", "V8.GCFinalizeMC", "V8.GCIncrementalMarking", "BlinkGC.AtomicPhase", "GCEvent"]
    .map((name) => [name, "script"]),
  ...["UpdateLayoutTree", "RecalculateStyles", "ParseAuthorStyleSheet"].map((name) => [name, "style"]),
  ...["Layout", "UpdateLayout", "IntersectionObserverController::computeIntersections", "ComputeIntersections"]
    .map((name) => [name, "layout"]),
  ...["PrePaint", "Paint", "PaintImage", "PaintSetup", "UpdateLayerTree", "UpdateLayer", "Layerize", "CompositeLayers",
    "Commit", "Decode Image", "Decode LazyPixelRef", "Draw LazyPixelRef", "ScrollLayer"]
    .map((name) => [name, "paint"]),
]);

const TASK_NAMES = ["RunTask", "ThreadControllerImpl::RunTask", "TaskQueueManager::ProcessTaskFromWorkQueue"];
const REDRAW = ["script", "style", "layout", "paint"];
const round1 = (n) => Math.round(n * 10) / 10;

/** Each thread's slices (`X` events, and `B`/`E` pairs), by "pid:tid". */
function threadSlices(events) {
  const slices = new Map();
  const open = new Map();
  const put = (key, slice) => {
    if (!slices.has(key)) slices.set(key, []);
    slices.get(key).push(slice);
  };
  for (const e of events) {
    const key = `${e.pid}:${e.tid}`;
    if (e.ph === "X") put(key, { name: e.name, ts: e.ts, end: e.ts + (e.dur ?? 0) });
    else if (e.ph === "B") {
      if (!open.has(key)) open.set(key, []);
      open.get(key).push(e);
    } else if (e.ph === "E") {
      const begin = open.get(key)?.pop();
      if (begin) put(key, { name: begin.name, ts: begin.ts, end: e.ts });
    }
  }
  for (const list of slices.values()) list.sort((a, b) => a.ts - b.ts || b.end - a.end);
  return slices;
}

/** The thread's top-level tasks, in order, none inside another. */
function topTasks(slices) {
  const name = TASK_NAMES.find((n) => slices.some((s) => s.name === n));
  const tasks = [];
  for (const s of slices) {
    if (s.name !== name) continue;
    if (tasks.length && s.ts < tasks[tasks.length - 1].end) continue;
    tasks.push(s);
  }
  return tasks;
}

/** The index of the task in `tasks` (in order) that `ts` falls in, or -1. */
function taskAt(tasks, ts) {
  let lo = 0;
  let hi = tasks.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (tasks[mid].ts > ts) hi = mid - 1;
    else if (tasks[mid].end <= ts) lo = mid + 1;
    else return mid;
  }
  return -1;
}

/** The time each category took on the thread, all told and in each task: each slice's own time
 * (less the slices inside it) goes to its category, or else its nearest enclosing slice's. */
function selfTimes(slices, tasks) {
  const totals = Object.fromEntries(REDRAW.map((c) => [c, 0]));
  const byTask = tasks.map(() => Object.fromEntries(REDRAW.map((c) => [c, 0])));
  const close = (frame) => {
    const ms = (frame.end - frame.ts - frame.children) / 1000;
    if (!frame.cat || ms <= 0) return;
    totals[frame.cat] += ms;
    const i = taskAt(tasks, frame.ts);
    if (i >= 0) byTask[i][frame.cat] += ms;
  };
  const stack = [];
  for (const s of slices) {
    while (stack.length && stack[stack.length - 1].end <= s.ts) close(stack.pop());
    const parent = stack[stack.length - 1];
    const end = parent ? Math.min(s.end, parent.end) : s.end;
    if (parent) parent.children += end - s.ts;
    stack.push({ ts: s.ts, end, children: 0, cat: CATEGORY.get(s.name) ?? parent?.cat ?? null });
  }
  while (stack.length) close(stack.pop());
  return { totals, byTask };
}

/** The CPU profile's samples of thread `pid:tid` (or else its process's largest profile): each
 * { ts, frames }, its frames root first. */
function cpuSamples(events, pid, tid) {
  const profiles = new Map();
  for (const e of events) {
    if (e.ph !== "P" || e.pid !== pid || (e.name !== "Profile" && e.name !== "ProfileChunk")) continue;
    const key = String(e.id);
    if (!profiles.has(key)) profiles.set(key, { tid: null, start: null, nodes: new Map(), samples: [], deltas: [] });
    const p = profiles.get(key);
    const data = e.args?.data ?? {};
    if (e.name === "Profile") {
      p.tid = e.tid;
      p.start = data.startTime ?? e.ts;
      continue;
    }
    for (const node of data.cpuProfile?.nodes ?? []) p.nodes.set(node.id, node);
    for (const sample of data.cpuProfile?.samples ?? []) p.samples.push(sample);
    for (const delta of data.timeDeltas ?? []) p.deltas.push(delta);
  }
  const all = [...profiles.values()].filter((p) => p.start !== null);
  const profile = all.find((p) => p.tid === tid) ?? all.sort((a, b) => b.samples.length - a.samples.length)[0];
  if (!profile) return [];
  const stacks = new Map();
  const stackOf = (id) => {
    if (stacks.has(id)) return stacks.get(id);
    const node = profile.nodes.get(id);
    const frames = node ? [...(node.parent !== undefined ? stackOf(node.parent) : []), node.callFrame ?? {}] : [];
    stacks.set(id, frames);
    return frames;
  };
  const samples = [];
  let ts = profile.start;
  for (let i = 0; i < profile.samples.length; i++) {
    ts += profile.deltas[i] ?? 0;
    samples.push({ ts, frames: stackOf(profile.samples[i]) });
  }
  return samples.sort((a, b) => a.ts - b.ts);
}

/** The first sample at or after `ts`, in samples in order. */
function firstSampleAt(samples, ts) {
  let lo = 0;
  let hi = samples.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (samples[mid].ts < ts) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

const frameKey = (f) => `${f.functionName}@${f.url}:${f.lineNumber}`;
const shortUrl = (url) => {
  try {
    return new URL(url).pathname;
  } catch {
    return url;
  }
};

/**
 * Names a task by the page's functions that ran in it, from the CPU profile's samples in it:
 * the heaviest path of the page's named functions, each in at least half its samples (such as
 * "onEvent › renderTasks"), else its page function seen most, else the frame most samples ended
 * in (such as "(garbage collector)"). `functions` are its five page functions seen most, each
 * with its share of the samples.
 */
function nameTask(samples, task, origin) {
  const inTask = [];
  for (let i = firstSampleAt(samples, task.ts); i < samples.length && samples[i].ts < task.end; i++) inTask.push(samples[i]);
  if (!inTask.length) return { name: "(no samples)", functions: [] };
  const own = (f) => f.functionName && f.url && (!origin || f.url.startsWith(origin));
  const counts = new Map();
  const root = { count: 0, children: new Map() };
  const leaves = new Map();
  for (const sample of inTask) {
    const frames = sample.frames.filter(own);
    const seen = new Set();
    for (const f of frames) {
      const key = frameKey(f);
      if (seen.has(key)) continue;
      seen.add(key);
      const c = counts.get(key) ?? { frame: f, count: 0 };
      c.count += 1;
      counts.set(key, c);
    }
    let node = root;
    for (const f of frames) {
      const key = frameKey(f);
      if (!node.children.has(key)) node.children.set(key, { frame: f, count: 0, children: new Map() });
      node = node.children.get(key);
      node.count += 1;
    }
    const leaf = sample.frames[sample.frames.length - 1]?.functionName || "(anonymous)";
    leaves.set(leaf, (leaves.get(leaf) ?? 0) + 1);
  }
  const total = inTask.length;
  const path = [];
  for (let node = root; ; ) {
    const heaviest = [...node.children.values()].sort((a, b) => b.count - a.count)[0];
    if (!heaviest || heaviest.count < total / 2) break;
    path.push(heaviest.frame.functionName);
    node = heaviest;
  }
  const top = [...counts.values()].sort((a, b) => b.count - a.count);
  const functions = top.slice(0, 5).map(({ frame, count }) => ({
    name: frame.functionName, url: shortUrl(frame.url), line: (frame.lineNumber ?? -1) + 1, share: round1((count / total) * 100) / 100,
  }));
  let name = path.join(" › ");
  if (!name && top.length) name = top[0].frame.functionName;
  if (!name) name = [...leaves.entries()].sort((a, b) => b[1] - a[1])[0][0];
  return { name, functions };
}

/**
 * Reads a Chromium trace's `events` for the page's main thread (the renderer main thread whose
 * tasks took longest). With `zero: "navigation"`, times count from the page's navigation to
 * `origin` and tasks before it are left out; else from the thread's first slice. Returns
 * { tasks, longest_task_ms, long_tasks, redraw }: each long task (over LONG_TASK_MS) with its
 * start and length, its name and functions (nameTask), and its time on script, style, layout,
 * paint and other work; `redraw` the thread's time on each of those four and their total. A
 * trace without the renderer's main thread, or without a task on it, measured nothing: its
 * `longest_task_ms` and `redraw` times are null, so a budget on them is missed as not measured.
 */
export function analyzeTrace(events, { origin = null, zero = "start" } = {}) {
  const unavailable = {
    tasks: 0, longest_task_ms: null, long_tasks: [], redraw: { script: null, style: null, layout: null, paint: null, total: null },
  };
  const names = new Map();
  for (const e of events) if (e.ph === "M" && e.name === "thread_name") names.set(`${e.pid}:${e.tid}`, e.args?.name);
  const slices = threadSlices(events);
  let main = null;
  let longest = -1;
  for (const [key, name] of names) {
    if (name !== "CrRendererMain") continue;
    const busy = topTasks(slices.get(key) ?? []).reduce((sum, t) => sum + (t.end - t.ts), 0);
    if (busy > longest) {
      longest = busy;
      main = key;
    }
  }
  if (!main) return unavailable;
  const [pid, tid] = main.split(":").map(Number);
  let mainSlices = slices.get(main) ?? [];
  let start = mainSlices[0]?.ts ?? 0;
  if (zero === "navigation") {
    const navigations = events.filter((e) => e.name === "navigationStart" && e.pid === pid
      && (!origin || String(e.args?.data?.documentLoaderURL ?? "").startsWith(origin)) && e.args?.data?.isLoadingMainFrame !== false);
    if (navigations.length) {
      start = navigations[navigations.length - 1].ts;
      mainSlices = mainSlices.filter((s) => s.ts >= start);
    }
  }
  const tasks = topTasks(mainSlices);
  if (!tasks.length) return unavailable;
  const { totals, byTask } = selfTimes(mainSlices, tasks);
  const samples = cpuSamples(events, pid, tid);
  const long = [];
  let longestTask = 0;
  tasks.forEach((task, i) => {
    const ms = (task.end - task.ts) / 1000;
    longestTask = Math.max(longestTask, ms);
    if (ms <= LONG_TASK_MS) return;
    const breakdown = Object.fromEntries(REDRAW.map((c) => [c, round1(byTask[i][c])]));
    breakdown.other = round1(Math.max(0, ms - REDRAW.reduce((sum, c) => sum + byTask[i][c], 0)));
    long.push({ start_ms: round1((task.ts - start) / 1000), duration_ms: ms, ...nameTask(samples, task, origin), breakdown });
  });
  const redraw = Object.fromEntries(REDRAW.map((c) => [c, round1(totals[c])]));
  redraw.total = round1(REDRAW.reduce((sum, c) => sum + totals[c], 0));
  return { tasks: tasks.length, longest_task_ms: longestTask, long_tasks: long.sort((a, b) => b.duration_ms - a.duration_ms), redraw };
}

/**
 * The time to first interaction, from navigation: when the page is `ready` (its first state
 * drawn) and its DOMContentLoaded has run, then on past each long task that ends later, until
 * `quiet` ms pass with none starting, as Lighthouse finds its quiet window.
 */
export function interactiveAt({ ready, dcl = 0, longTasks = [], quiet = 5000 }) {
  let at = Math.max(ready, dcl);
  for (const task of [...longTasks].sort((a, b) => a.start_ms - b.start_ms)) {
    const end = task.start_ms + task.duration_ms;
    if (end <= at) continue;
    if (task.start_ms - at >= quiet) break;
    at = end;
  }
  return round1(at);
}

/**
 * One window of live updates, from `from` to `to` on `net`'s clock, with its trace's analysis
 * (analyzeTrace) and what the stream `sent`: its API requests and bytes, each also a minute,
 * by endpoint; its longest task and long tasks; and its redraw time, also a minute.
 */
export function windowResult({ net, from, to, trace, sent = null }) {
  const minutes = (to - from) / 60000;
  const use = net.usage(from, to);
  const perMinute = (n) => Math.round(n / minutes);
  return {
    seconds: round1((to - from) / 1000),
    ...(sent ? { sent } : {}),
    requests: use.requests,
    requests_per_minute: round1(use.requests / minutes),
    api_bytes: use.bytes,
    bytes_per_minute: perMinute(use.bytes),
    endpoints: use.endpoints
      .map((e) => ({ ...e, bytes_per_minute: perMinute(e.bytes), requests_per_minute: round1(e.requests / minutes) }))
      .sort((a, b) => b.bytes_per_minute - a.bytes_per_minute),
    longest_task_ms: trace.longest_task_ms,
    long_tasks: trace.long_tasks,
    redraw: {
      ...trace.redraw,
      per_minute: Object.fromEntries(Object.entries(trace.redraw).map(([k, v]) => [k, v === null ? null : round1(v / minutes)])),
    },
  };
}

/** The live updates' results: the stream's window and the idle one, with the longest task and
 * the long tasks of both, each saying which window it came in. Either window may be null, when
 * only the other was measured; a window whose trace measured nothing leaves the longest task
 * null, not measured. */
export function liveResult(stream, idle) {
  const windows = [["stream", stream], ["idle", idle]].filter(([, w]) => w);
  const longest = windows.map(([, w]) => w.longest_task_ms);
  return {
    stream,
    idle,
    longest_task_ms: longest.every((ms) => typeof ms === "number" && Number.isFinite(ms)) ? Math.max(0, ...longest) : null,
    long_tasks: windows.flatMap(([name, w]) => w.long_tasks.map((t) => ({ window: name, ...t })))
      .sort((a, b) => b.duration_ms - a.duration_ms),
  };
}
