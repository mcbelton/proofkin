// The Documents view (#1040): a folder's Markdown documents (spec/, design/, review/, docs/
// and the README) with their Mermaid diagrams. They come from a run's result, a folder this
// agent shares (read only), a linked repository at a branch or a pull request, or each
// repository of a project (#1158), each repository read on its own GitHub host with the account
// it uses there (#4576).
// POST /api/documents lists them for a sandbox like the previews' (an opaque origin with no
// network). This page relays a listed document to that frame as data, only when opened.
// docs-reader.js draws the first document at once, each other one when it is opened. Until the
// frame has loaded, the reader's place shows what goes on (#1403).
// Loaded before app.js; it uses app.js's helpers ($, el, api, state, github…) once the page
// has started: docsView.init() is called from app.js's init().
"use strict";

const docsView = (() => {
  let opener = null;
  let url = "";
  let listing = null;
  let readerPort = null;
  /// What the view shows: its documents' paths and the review's findings (as text).
  let shown = null;
  /// The folder to suggest to the playbook: the shared folder's or the repository's name.
  let folderHint = null;
  /// Whether the frame is loading the documents shown: the reader's progress shows in its place
  /// until it has loaded.
  let loading = false;
  /// Where the focus was when the documents arrived: the frame takes it once it has loaded,
  /// unless it has moved since.
  let focusWas = null;
  /// Each Show documents, and each clearing of the view, starts a generation: an answer that
  /// comes back after another started (the dialog closed, other documents asked for) is dropped.
  let generation = 0;
  /// The generation of the last Show documents, whose end puts its button back.
  let showing = 0;

  const dialog = () => $("#docs-dialog");

  /// The last documents shown, kept in this browser: their source's kind, and for a repository
  /// its name and the branch or pull request typed for it.
  const LAST_KEYS = { kind: "proofkin-docs-source", repo: "proofkin-docs-repo", at: "proofkin-docs-at" };
  /// The dialog's layout, kept in this browser: full screen or not, and whether Review with a
  /// model is open beside the reader or collapsed to a rail.
  const LAYOUT_KEYS = { full: "proofkin-docs-full", review: "proofkin-docs-review" };

  function lastShown() {
    return {
      kind: localStorage.getItem(LAST_KEYS.kind),
      repo: localStorage.getItem(LAST_KEYS.repo),
      at: localStorage.getItem(LAST_KEYS.at) ?? "",
    };
  }

  function rememberShown(body) {
    const kind = Object.keys(body).find((k) => k !== "branch" && k !== "pull");
    localStorage.setItem(LAST_KEYS.kind, kind);
    if (kind !== "repo") return;
    localStorage.setItem(LAST_KEYS.repo, body.repo);
    localStorage.setItem(LAST_KEYS.at, body.pull ? `#${body.pull}` : body.branch ?? "");
  }

  function themeHash() {
    const theme = document.documentElement.dataset.theme === "dark" ? "dark" : "light";
    return `#theme=${theme}${listing ? "&on-demand" : ""}`;
  }

  /// Full screen: the dialog takes the whole window, so the reader does.
  function setFull(on) {
    dialog().classList.toggle("full", on);
    $("#docs-full").setAttribute("aria-pressed", String(on));
  }

  function toggleFull() {
    const on = $("#docs-full").getAttribute("aria-pressed") !== "true";
    setFull(on);
    localStorage.setItem(LAYOUT_KEYS.full, on ? "on" : "off");
  }

  /// Review with a model beside the reader: open, or collapsed to a rail with its toggle only.
  function setReviewOpen(open) {
    $("#docs-review").classList.toggle("collapsed", !open);
    $("#docs-review-toggle").setAttribute("aria-expanded", String(open));
    $("#docs-review-body").hidden = !open;
  }

  function toggleReview() {
    const open = $("#docs-review-toggle").getAttribute("aria-expanded") !== "true";
    setReviewOpen(open);
    localStorage.setItem(LAYOUT_KEYS.review, open ? "open" : "closed");
  }

  /// "#12" or "12" is a pull request, anything else a branch; empty is the tracked branch.
  function parseAt(text) {
    const at = (text ?? "").trim();
    if (!at) return {};
    const pull = /^#?(\d+)$/.exec(at);
    if (pull) return { pull: Number(pull[1]) };
    return { branch: at };
  }

  function options(select, items, chosen) {
    select.replaceChildren(...items.map(([value, label]) => el("option", { value, text: label })));
    if (chosen != null && items.some(([value]) => value === chosen)) select.value = chosen;
  }

  function sources() {
    return {
      // Saved runs only: a run still resuming has no result yet.
      run: (state.runs ?? []).filter((r) => r.id && !("step_outcomes" in r))
        .map((r) => [r.id, r.title ? `${r.title} (${r.id})` : r.id]),
      share: (state.me?.shares ?? []).map((s) => [s.name, s.name]),
      repo: (github?.repos ?? []).map((r) => [r.name, `${r.name} · ${r.slug}`]),
      // A project's repositories (#1158), in the order their changes land.
      project: (state.projects ?? []).map((p) => [p.name, `${p.name} · ${p.repos.map((r) => r.repo).join(", ")}`]),
    };
  }

  function showSource() {
    const kind = $("#docs-source").value;
    $("#docs-run-field").hidden = kind !== "run";
    $("#docs-share-field").hidden = kind !== "share";
    $("#docs-repo-field").hidden = kind !== "repo";
    $("#docs-at-field").hidden = kind !== "repo";
    $("#docs-project-field").hidden = kind !== "project";
    $("#docs-error").textContent = "";
  }

  /// Fills the form from `preset`; without one, with the last documents shown (their kind, and
  /// the repository and branch last read) while that repository is still linked.
  function fill(preset) {
    const lists = sources();
    const presetKind = ["run", "share", "repo", "project"].find((k) => preset[k]);
    const last = presetKind ? null : lastShown();
    const lastRepo = last && lists.repo.some(([value]) => value === last.repo) ? last.repo : null;
    options($("#docs-run"), lists.run, preset.run);
    options($("#docs-share"), lists.share, preset.share);
    options($("#docs-repo"), lists.repo, preset.repo ?? lastRepo);
    options($("#docs-project"), lists.project, preset.project);
    const lastKind = last && Object.hasOwn(lists, last.kind) && lists[last.kind].length ? last.kind : null;
    const kind = presetKind ?? lastKind
      ?? (lists.share.length ? "share" : lists.repo.length ? "repo" : "run");
    $("#docs-source").value = kind;
    $("#docs-at").value = preset.pull ? `#${preset.pull}`
      : preset.branch ?? (lastRepo ? last.at : "");
    showSource();
  }

  /// The reader's progress, in its place: `text` while the documents are on their way, the frame
  /// out of sight under it while it loads; none (null) once the frame shows them.
  function setLoading(text) {
    const box = $("#docs-loading");
    box.hidden = !text;
    $("#docs-loading-text").textContent = text ?? "";
    const frame = $("#docs-frame");
    frame.classList.toggle("loading", Boolean(text));
    if (text) frame.setAttribute("aria-busy", "true");
    else frame.removeAttribute("aria-busy");
  }

  // Only the private port goes to the opaque origin. Check the preview's address before
  // sending the list, and take neither the source nor an arbitrary path from the frame.
  function connectReader(frame, { body, data }) {
    const { port1, port2 } = new MessageChannel();
    const allowed = new Set(data.documents.filter((d) => !d.too_large).map((d) => d.path));
    port1.onmessage = (hello) => {
      if (hello.data !== data.url) {
        port1.close();
        return;
      }
      port1.onmessage = async ({ data: path, ports: [reply] }) => {
        if (!reply) return;
        try {
          if (!allowed.has(path)) throw new Error("This document isn't available in this view.");
          const { revisions, folders } = data;
          const answer = await api("/api/documents/open", {
            method: "POST", body: JSON.stringify({ ...body, path, revisions, folders }),
          });
          reply.postMessage(answer);
        } catch (err) {
          reply.postMessage({ error: err.message });
        } finally {
          reply.close();
        }
      };
      const { title, source, documents, total, limit_bytes, left_out, findings } = data;
      port1.postMessage({ title, source, documents, total, limit_bytes, left_out, findings, project: !!body.project });
    };
    frame.contentWindow.postMessage("proofkin-documents", "*", [port2]);
    return port1;
  }

  /// The frame replaces the progress and takes focus unless focus moved while it loaded.
  function frameLoaded() {
    const frame = $("#docs-frame");
    if (listing && !readerPort) readerPort = connectReader(frame, listing);
    if (!loading) return;
    loading = false;
    setLoading(null);
    const active = document.activeElement;
    if (dialog().open && (active === focusWas || !active || active === document.body)) frame.focus();
    focusWas = null;
  }

  function clearFrame() {
    readerPort?.close();
    readerPort = null;
    listing = null;
    url = "";
    generation += 1;
    loading = false;
    focusWas = null;
    setLoading(null);
    const frame = $("#docs-frame");
    frame.hidden = true;
    frame.removeAttribute("src");
    $("#docs-tab").hidden = true;
    $("#docs-status").textContent = "";
    shown = null;
    $("#docs-review").hidden = true;
    $("#docs-findings").hidden = true;
    $("#docs-findings-list").replaceChildren();
    $("#docs-review-error").textContent = "";
  }

  // ---------- a model's review (#1041) ----------

  const severityClass = { wrong: "danger", missing: "warn", inconsistent: "warn" };

  /// Beside the documents: what to review with a model, and the review's findings to pick.
  function showReview(res, kind, value) {
    shown = {
      documents: (res.documents ?? []).map((doc) => typeof doc === "string" ? doc : doc.path),
      findings: Array.isArray(res.findings) ? res.findings : [],
      review: Boolean(res.review),
    };
    folderHint = kind === "share" || kind === "repo" ? value : null;
    const reviewPath = "review/ai-review.md";
    options($("#docs-review-docs"), [["all", "All the documents"],
      ...shown.documents.filter((p) => p !== reviewPath).map((p) => [p, p])], "all");
    $("#docs-review").hidden = false;
    $("#docs-review-error").textContent = "";
    $("#docs-findings").hidden = !shown.review;
    const list = $("#docs-findings-list");
    const any = shown.findings.length > 0;
    $("#docs-improve").hidden = !any;
    $("#docs-findings-all").hidden = !any;
    if (!any) {
      const large = res.documents.find((doc) => doc.path === reviewPath && doc.too_large);
      const text = large ? `${reviewPath} is too large to read its findings.`
        : res.findings_error ? `Couldn't read the findings of ${reviewPath}: ${res.findings_error}`
        : `${reviewPath} has no findings: nothing to improve.`;
      list.replaceChildren(el("li", { class: "muted small", text }));
      return;
    }
    list.replaceChildren(...shown.findings.map((f, i) => {
      const id = `docs-finding-${i}`;
      const severity = typeof f.severity === "string" ? f.severity : "unrated";
      const where = f.place ? `${f.document} › ${f.place}` : f.document;
      const product = f.product ? " · the product should change" : "";
      return el("li", { class: "docs-finding" },
        el("input", { type: "checkbox", id, value: String(i), "aria-describedby": `${id}-more` }),
        el("label", { for: id },
          el("span", { class: `badge ${severityClass[severity] ?? "neutral"}`, text: severity }), " ",
          el("strong", { text: `${f.id}: ` }), String(f.title ?? "")),
        el("p", { class: "muted small", id: `${id}-more`,
          text: `${where}${product} · Suggestion: ${f.suggestion ?? ""}` }));
    }));
  }

  function pickedFindings() {
    return [...document.querySelectorAll("#docs-findings-list input[type=checkbox]")]
      .filter((c) => c.checked)
      .map((c) => shown?.findings[Number(c.value)])
      .filter(Boolean);
  }

  /// The improve-docs playbook's values for `picked`: the findings in a line each joined by
  /// "; ", and the built-in checks of the documents they change (else the playbook's own).
  function improveValues(picked) {
    const values = { findings: picked.map((f) => f.named).join("; ") };
    const checks = [...new Set(picked.flatMap((f) => (Array.isArray(f.checks) ? f.checks : [])))].sort();
    if (checks.length) values.checks = checks.join(",");
    return values;
  }

  /// Opens playbook `name`'s fill step with `values`, in place of this view.
  function startPlaybook(name, values) {
    const error = $("#docs-review-error");
    const preset = { ...(folderHint ? { folder: folderHint } : {}), ...values };
    error.textContent = "";
    // The playbook's dialog takes the focus: closing this one mustn't hand it back.
    const problem = openPlaybookFill(name, preset, {
      before: () => {
        opener = null;
        dialog().close();
      },
    });
    if (problem) error.textContent = problem;
  }

  function reviewWithModel() {
    startPlaybook("review-docs", { docs: $("#docs-review-docs").value || "all" });
  }

  function improve() {
    const picked = pickedFindings();
    if (!picked.length) {
      $("#docs-review-error").textContent = "Pick the findings to apply first.";
      document.querySelector("#docs-findings-list input[type=checkbox]")?.focus();
      return;
    }
    startPlaybook("improve-docs", improveValues(picked));
  }

  function pickAll() {
    for (const c of document.querySelectorAll("#docs-findings-list input[type=checkbox]")) c.checked = true;
    $("#docs-review-error").textContent = "";
  }

  /// Opens the view; with a run, a share, a repo or a project in `preset`, shows its documents
  /// at once.
  function open(preset = {}, from = null) {
    prepareDialog("#docs-dialog");
    opener = from ?? document.activeElement;
    clearFrame();
    fill(preset);
    $("#docs-form").hidden = false;
    if (!dialog().open) dialog().showModal();
    if (preset.run || preset.share || preset.project) show();
    else if (preset.repo) $("#docs-at").focus();
    else $("#docs-source").focus();
  }

  function request() {
    const kind = $("#docs-source").value;
    const value = $(`#docs-${kind}`).value;
    if (!value) return null;
    if (kind === "repo") return { repo: value, ...parseAt($("#docs-at").value) };
    return { [kind]: value };
  }

  async function show(e) {
    e?.preventDefault();
    const error = $("#docs-error");
    const submit = $("#docs-submit");
    // Busy, it ignores another press: aria-disabled (#2670), so that it keeps its focus.
    if (submit.getAttribute("aria-disabled") === "true") return;
    const body = request();
    error.textContent = "";
    if (!body) {
      error.textContent = "Choose where the documents are: there is none of this kind here.";
      return;
    }
    submit.setAttribute("aria-disabled", "true");
    submit.textContent = "Opening…";
    $("#docs-status").textContent = "";
    const ticket = ++generation;
    showing = ticket;
    // The reader says what goes on at once, in its place: reading the documents can take a while.
    loading = false;
    setLoading("Reading the documents…");
    try {
      const res = await api("/api/documents", { method: "POST", body: JSON.stringify(body) });
      if (ticket !== generation) return;
      if (!res.url || !Array.isArray(res.documents)) throw new Error("The agent didn't return a Documents view.");
      readerPort?.close();
      readerPort = null;
      listing = res.limit_bytes != null ? { body, data: res } : null;
      url = res.url;
      const frame = $("#docs-frame");
      const n = res.documents.length;
      frame.title = `Documents of ${res.source}`;
      // The reader draws the first document, and each other one only when it is opened.
      setLoading(n > 1 ? `Showing the first of ${n} documents…` : "Showing the document…");
      loading = true;
      focusWas = document.activeElement;
      frame.src = url + themeHash();
      frame.hidden = false;
      $("#docs-tab").hidden = false;
      const total = res.total ?? n;
      const count = `${total.toLocaleString("en-US")} document${total === 1 ? "" : "s"}`;
      const large = res.documents.filter((doc) => doc.too_large).length;
      const leftOut = res.left_out ?? [];
      $("#docs-status").textContent = [
        n < total ? `${n.toLocaleString("en-US")} of ${count} listed from ${res.source}` : `${count} of ${res.source}`,
        leftOut.length ? `left out: ${leftOut.join("; ")}` : "",
        large ? `${large} too large to open` : ""].filter(Boolean).join(" · ");
      const kind = Object.keys(body).find((k) => k !== "branch" && k !== "pull");
      showReview(res, kind, body[kind]);
      rememberShown(body);
    } catch (err) {
      if (ticket !== generation) return;
      setLoading(null);
      error.textContent = err.message;
    } finally {
      if (ticket === showing) {
        submit.removeAttribute("aria-disabled");
        submit.textContent = "Show documents";
      }
    }
  }

  // A new tab has no opener. For on-demand reads it hosts its own sandboxed frame and
  // port, bound to this listing even if the dialog closes or opens a different source.
  function openTab() {
    if (!url) return;
    const tab = window.open("", "_blank");
    if (!tab) {
      $("#docs-error").textContent = "Allow this page to open a new tab, then try again.";
      return;
    }
    tab.opener = null;
    const view = listing;
    if (!view) return tab.location.replace(url + themeHash());
    tab.document.title = $("#docs-frame").title;
    tab.document.head.append(el("link", { rel: "stylesheet", href: "/docs-sandbox/docs-reader.css" }));
    const frame = el("iframe", {
      class: "docs-tab-frame", title: tab.document.title, sandbox: "allow-scripts",
      allow: "clipboard-write", referrerpolicy: "no-referrer", src: url + themeHash(),
    });
    frame.addEventListener("load", () => {
      const port = connectReader(frame, view);
      tab.addEventListener("pagehide", () => port.close(), { once: true });
    }, { once: true });
    tab.document.body.append(frame);
  }

  // The frame follows the page's theme: the reader redraws when its address's hash changes.
  function followTheme() {
    const frame = $("#docs-frame");
    if (url && !frame.hidden) frame.src = url + themeHash();
  }

  function init() {
    $("#docs-open").addEventListener("click", (e) => open({}, e.currentTarget));
    onDialogReady("#docs-dialog", () => {
      $("#docs-form").addEventListener("submit", show);
      $("#docs-source").addEventListener("change", showSource);
      $("#docs-close").addEventListener("click", () => dialog().close());
      $("#docs-full").addEventListener("click", toggleFull);
      $("#docs-review-toggle").addEventListener("click", toggleReview);
      setFull(localStorage.getItem(LAYOUT_KEYS.full) === "on");
      setReviewOpen(localStorage.getItem(LAYOUT_KEYS.review) !== "closed");
      $("#docs-tab").addEventListener("click", openTab);
      $("#docs-frame").addEventListener("load", frameLoaded);
      $("#docs-review-start").addEventListener("click", reviewWithModel);
      $("#docs-improve").addEventListener("click", improve);
      $("#docs-findings-all").addEventListener("click", pickAll);
      $("#docs-findings-list").addEventListener("change", () => {
        $("#docs-review-error").textContent = "";
      });
      dialog().addEventListener("close", () => {
        clearFrame();
        if (opener?.isConnected) opener.focus({ preventScroll: true });
        opener = null;
      });
      new MutationObserver(followTheme)
        .observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    });
  }

  return { open, init, parseAt, improveValues };
})();
