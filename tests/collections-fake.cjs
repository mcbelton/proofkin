// A collection as the agent versions it (#3181), for the web UI's node tests: its items, and the
// version each was added, last changed and removed at, answered as src/ui/versioned.rs answers
// GET: whole with no since, what changed since a version with ?since=, and a 304 for an
// If-None-Match of the ETag of the version it is at.
"use strict";

const START = 1_700_000_000_000;

class Collection {
  /// `own` is the answer's own fields. `nested` names those of them that are lists versioned
  /// with it, as the queue's reactions are: a delta answers them as a delta of their own.
  /// `whole`, if given, makes the list fields of an answer with no since from the items (the
  /// Inbox's answers its requests and its snoozed apart); else they are `items`.
  constructor(name, list, items, own = {}, nested = [], whole = null) {
    Object.assign(this, { name, list, items, own, nested, whole, version: START, at: new Map(), atOf: new Map() });
    for (const item of items) this.at.set(item.id, { added: START, changed: START, removed: null });
    for (const field of nested) {
      this.atOf.set(field, new Map(own[field].map((item) => [item.id, { added: START, changed: START, removed: null }])));
    }
  }
  /// Its items are `next` from now on, and each nested field is `fields`' if given: the
  /// collection event that says so.
  set(next, fields = {}) {
    this.version += 1;
    const changes = Collection.track(this.at, this.items, next, this.version);
    this.items = next;
    for (const [field, items] of Object.entries(fields)) {
      Collection.track(this.atOf.get(field), this.own[field], items, this.version);
      this.own[field] = items;
    }
    return { type: "collection", collection: this.name, version: this.version, changes, truncated: false };
  }
  /// Notes in `at` which of `items` are added, changed or removed in `next`, at `version`.
  static track(at, items, next, version) {
    const was = new Map(items.map((item) => [item.id, JSON.stringify(item)]));
    const changes = [];
    for (const item of next) {
      if (!was.has(item.id)) {
        at.set(item.id, { added: version, changed: version, removed: null });
        changes.push({ id: item.id, kind: "added" });
      } else if (was.get(item.id) !== JSON.stringify(item)) {
        at.get(item.id).changed = version;
        changes.push({ id: item.id, kind: "changed" });
      }
    }
    for (const id of was.keys()) {
      if (next.some((item) => item.id === id)) continue;
      at.get(id).removed = version;
      changes.push({ id, kind: "removed" });
    }
    return changes;
  }
  /// What of `items` changed after `from`, as `at` noted it.
  static delta(at, items, from) {
    const of = (id) => at.get(id);
    return {
      added: items.filter((item) => of(item.id).added > from),
      changed: items.filter((item) => of(item.id).added <= from && of(item.id).changed > from),
      removed: [...at].filter(([, v]) => v.removed !== null && v.removed > from && v.added <= from).map(([id]) => id),
    };
  }
  /// Its ETag at the version it is at.
  etag() {
    return `W/"${this.name}-${this.version}"`;
  }
  /// The answer to GET `asked` with `headers`: { status, etag, body }.
  answer(asked, headers) {
    const etag = this.etag();
    if (headers["If-None-Match"] === etag) return { status: 304, etag };
    const since = new URL(asked, "http://127.0.0.1").searchParams.get("since");
    const head = { collection: this.name, version: this.version, since: since === null ? null : Number(since) };
    if (since === null) {
      const lists = this.whole ? this.whole(this.items) : { items: this.items };
      return { status: 200, etag, body: { ...head, full: true, ...lists, ...this.own } };
    }
    const from = Number(since);
    const own = { ...this.own };
    for (const field of this.nested) own[field] = Collection.delta(this.atOf.get(field), this.own[field], from);
    return { status: 200, etag, body: { ...head, full: false, ...Collection.delta(this.at, this.items, from), ...own } };
  }
}

module.exports = { Collection, START };
