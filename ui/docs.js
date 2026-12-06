// The Documents view (#1040): a folder's Markdown documents (spec/, design/, review/, docs/
// and the README) with their Mermaid diagrams. They come from a run's result, a folder this
// agent shares (read only) or a linked repository at a branch or a pull request, read through
// GitHub with the profile's account. POST /api/documents puts them in a sandbox like the
// previews' (an opaque origin with no network) and answers its address and the documents'
// paths: their text never reaches this page, only the sandboxed frame, which draws them with
// docs-reader.js.
// Loaded before app.js; it uses app.js's helpers ($, el, api, state, github…) once the page
// has started: docsView.init() is called from app.js's init().
"use strict";

const docsView = (() => {
  let opener = null;
  let url = "";

  const dialog = () => $("#docs-dialog");

  function themeHash() {
    return `#theme=${document.documentElement.dataset.theme === "dark" ? "dark" : "light"}`;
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
    };
  }

  function showSource() {
    const kind = $("#docs-source").value;
    $("#docs-run-field").hidden = kind !== "run";
    $("#docs-share-field").hidden = kind !== "share";
    $("#docs-repo-field").hidden = kind !== "repo";
    $("#docs-at-field").hidden = kind !== "repo";
    $("#docs-error").textContent = "";
  }

  function fill(preset) {
    const lists = sources();
    options($("#docs-run"), lists.run, preset.run);
    options($("#docs-share"), lists.share, preset.share);
    options($("#docs-repo"), lists.repo, preset.repo);
    const kind = preset.run ? "run" : preset.share ? "share" : preset.repo ? "repo"
      : lists.share.length ? "share" : lists.repo.length ? "repo" : "run";
    $("#docs-source").value = kind;
    $("#docs-at").value = preset.pull ? `#${preset.pull}` : preset.branch ?? "";
    showSource();
  }

  function clearFrame() {
    url = "";
    const frame = $("#docs-frame");
    frame.hidden = true;
    frame.removeAttribute("src");
    $("#docs-tab").hidden = true;
    $("#docs-status").textContent = "";
  }

  /// Opens the view; with a run, a share or a repo in `preset`, shows its documents at once.
  function open(preset = {}, from = null) {
    opener = from ?? document.activeElement;
    clearFrame();
    fill(preset);
    $("#docs-form").hidden = false;
    if (!dialog().open) dialog().showModal();
    if (preset.run || preset.share) show();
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
    const body = request();
    error.textContent = "";
    if (!body) {
      error.textContent = "Choose where the documents are: there is none of this kind here.";
      return;
    }
    submit.disabled = true;
    submit.textContent = "Opening…";
    $("#docs-status").textContent = "";
    try {
      const res = await api("/api/documents", { method: "POST", body: JSON.stringify(body) });
      url = res.url;
      const frame = $("#docs-frame");
      frame.title = `Documents of ${res.source}`;
      frame.src = url + themeHash();
      frame.hidden = false;
      $("#docs-tab").hidden = false;
      $("#docs-status").textContent =
        `${res.documents.length} document${res.documents.length === 1 ? "" : "s"} of ${res.source}`;
      frame.focus();
    } catch (err) {
      error.textContent = err.message;
    } finally {
      submit.disabled = false;
      submit.textContent = "Show documents";
    }
  }

  // A new tab is cut off from this page before it loads, like a preview's.
  function openTab() {
    if (!url) return;
    const tab = window.open("", "_blank");
    if (tab) {
      tab.opener = null;
      tab.location.replace(url + themeHash());
    } else {
      window.open(url + themeHash(), "_blank", "noopener");
    }
  }

  // The frame follows the page's theme: the reader redraws when its address's hash changes.
  function followTheme() {
    const frame = $("#docs-frame");
    if (url && !frame.hidden) frame.src = url + themeHash();
  }

  function init() {
    $("#docs-open").addEventListener("click", (e) => open({}, e.currentTarget));
    $("#docs-form").addEventListener("submit", show);
    $("#docs-source").addEventListener("change", showSource);
    $("#docs-cancel").addEventListener("click", () => dialog().close());
    $("#docs-close").addEventListener("click", () => dialog().close());
    $("#docs-tab").addEventListener("click", openTab);
    dialog().addEventListener("close", () => {
      clearFrame();
      if (opener?.isConnected) opener.focus();
      opener = null;
    });
    new MutationObserver(followTheme)
      .observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  }

  return { open, init, parseAt };
})();
