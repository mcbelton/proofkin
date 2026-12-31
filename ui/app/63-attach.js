// ---------- documents, knowledge topics and links with a message (#1840) ----------
// The boxes whose message a model answers (Chat's Ask an agent, Run task, Plan's draft, Develop,
// From an idea and the stand-in's Try it) attach more than images: imageAttacher(id,
// { attach: true }) gives them a + button (attachmentBox) whose menu offers Image; Document (PDF,
// Word, Markdown or text, a Proofkin plan's .plan file among text (#2332), by drop and paste
// too; and a Word or PDF file from Microsoft 365 when Work IQ is signed in); Knowledge topic
// (one of the profile's, except in Try it); and Link (a GitHub issue, pull request or file of
// a repository the profile links). The menu works by keyboard (ui/menu.js):
// arrow keys move, Enter picks, Escape closes it and focus goes back to the + button. Each
// attachment shows by name with Remove. The box refuses a document the agent would refuse before
// anything is sent, saying why: another kind by its name or content, over 10 MB, or a sixth, as
// src/attachments.rs checks them. The agent checks a link and a Microsoft 365 file as they are
// added (POST /api/attachments/link and /api/attachments/m365) and answers what the menu offers
// (GET /api/attachments, asked when the menu first opens). They go in the message's request as
// `attachments`: { documents: [{ name, data }], m365: [url], topics: [name], links: [url] }, each
// list only when it has some. A sent message shows them by name (attachmentShownList).

/** The limits a message's documents keep to, as the agent checks them (src/attachments.rs). */
function attachLimits() {
  return {
    documents: 5,
    topics: 5,
    links: 5,
    bytes: 10 * 1024 * 1024,
    accept: ".pdf,.docx,.md,.txt,.plan,application/pdf,application/vnd.openxmlformats-officedocument.wordprocessingml.document,text/markdown,text/plain",
    text: "PDF, Word (.docx), Markdown (.md) or text (.txt, .plan), up to 10 MB each, 5 per message",
  };
}

/** What a document of kind `kind` (its ending: pdf, docx, md or txt) is, in words. */
function documentNamed(kind) {
  return { pdf: "a PDF", docx: "a Word document", md: "a Markdown document", txt: "a text document" }[kind];
}

/** The kind of document a file named `name` says it is, by its ending in any case (pdf, docx,
 * md or txt; a Proofkin plan, .plan, is text: txt); null for any other. */
function documentKind(name) {
  const ending = /\.([^.]*)$/.exec(name ?? "")?.[1]?.toLowerCase();
  if (ending === "plan") return "txt";
  return ["pdf", "docx", "md", "txt"].includes(ending) ? ending : null;
}

/** The kind of document a file of media type `type` is; null for any other. */
function documentKindOfType(type) {
  return {
    "application/pdf": "pdf",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document": "docx",
    "text/markdown": "md",
    "text/plain": "txt",
  }[type] ?? null;
}

/** Whether `bytes` (a Uint8Array) is text, as the agent reads it: UTF-8 (after its byte order
 * mark, if it has one), or UTF-16 with its byte order mark, without a NUL. */
function documentIsText(bytes) {
  const decode = (encoding, from) => {
    try {
      return new TextDecoder(encoding, { fatal: true, ignoreBOM: true }).decode(bytes.subarray(from));
    } catch {
      return null;
    }
  };
  let text;
  if (bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) text = decode("utf-8", 3);
  else if (bytes[0] === 0xff && bytes[1] === 0xfe) text = bytes.length % 2 ? null : decode("utf-16le", 2);
  else if (bytes[0] === 0xfe && bytes[1] === 0xff) text = bytes.length % 2 ? null : decode("utf-16be", 2);
  else text = decode("utf-8", 0);
  return text !== null && !text.includes("\0");
}

/** Whether `bytes` is a document of kind `kind` by its content: a PDF's header in its first
 * kilobyte, a zip file (a Word document is one), or text. */
function documentHolds(kind, bytes) {
  if (kind === "pdf") {
    const head = bytes.subarray(0, 1024);
    const mark = [0x25, 0x50, 0x44, 0x46, 0x2d];
    for (let at = 0; at + mark.length <= head.length; at += 1) {
      if (mark.every((b, i) => head[at + i] === b)) return true;
    }
    return false;
  }
  if (kind === "docx") return bytes[0] === 0x50 && bytes[1] === 0x4b && bytes[2] === 0x03 && bytes[3] === 0x04;
  return documentIsText(bytes);
}

/** The name the agent keeps of a file named `name`: its last part, without control characters,
 * trimmed, at most 100 characters (src/images.rs clean_name). */
function documentCleanName(name) {
  const last = String(name ?? "").split(/[/\\]/).pop();
  return [...[...last].filter((c) => !/[\u0000-\u001f\u007f-\u009f]/.test(c)).join("").trim()].slice(0, 100).join("");
}

/** File `file` (picked, pasted or dropped), the `at`th document of its message, read as one:
 * { name, clean, ext, size, data }, its content in base64. Refused, saying why and the limits,
 * when the agent would refuse it. */
async function documentRead(file, at) {
  const limits = attachLimits();
  const clean = documentCleanName(file.name);
  const shown = clean || `Document ${at}`;
  const tooBig = `${shown} is larger than 10 MB: documents are ${limits.text}.`;
  if (file.size > limits.bytes) throw new Error(tooBig);
  const bytes = new Uint8Array(await file.arrayBuffer());
  if (bytes.length > limits.bytes) throw new Error(tooBig);
  const ext = clean ? documentKind(clean) : ["pdf", "docx", "txt"].find((kind) => documentHolds(kind, bytes)) ?? null;
  if (!ext) throw new Error(`${shown} isn't a PDF, Word (.docx), Markdown (.md) or text (.txt, .plan) document: documents are ${limits.text}.`);
  if (!documentHolds(ext, bytes)) throw new Error(`${shown} is named as ${documentNamed(ext)} but isn't one: documents are ${limits.text}.`);
  return { name: file.name ?? "", clean, ext, size: bytes.length, data: imageBase64(bytes) };
}

/** What a message's attachment is, in a word, by its kind in the box (document, m365, topic,
 * link) or its source as the agent tells it (document, topic, link). */
function attachWord(kind) {
  return { document: "Document", m365: "Microsoft 365", topic: "Topic", link: "Link" }[kind] ?? kind;
}

/** Why file `file` isn't added, when it is neither an image nor a document a message carries. */
function attachOtherKind(file) {
  return `${file.name || "A file"} isn't an image or a document a message can carry: images are ${imageLimits().text}; documents are ${attachLimits().text}.`;
}

/** The + button of message box `id` and what it attaches besides images: its menu, the
 * documents, Microsoft 365 files, knowledge topics and links to send, each by name with Remove,
 * and the form that picks a topic, a link or a Microsoft 365 file. `image` opens the box's image
 * picker, `files` adds files as a drop does, and `busy` says whether the message is being sent.
 * imageAttacher makes it, and puts its parts in its box. */
function attachmentBox(id, { image, files, busy, standin }) {
  const limits = attachLimits();
  const items = [];
  // GET /api/attachments's answer (null until it is read), and the request for it.
  let options = null;
  let loading = null;
  // Why the box's message takes no attachments now ("" when it does).
  let why = "";
  const docFile = el("input", { type: "file", id: `${id}-doc-file`, accept: limits.accept, multiple: true, hidden: true, tabindex: "-1" });
  docFile.addEventListener("change", () => {
    const picked = [...(docFile.files ?? [])];
    docFile.value = "";
    return files(picked);
  });
  // Image and Document open a file picker, focus back on the + button for when it closes.
  const entries = [
    {
      key: "image", text: "Image", hint: imageLimits().text,
      onclick: () => {
        button.focus();
        image();
      },
    },
    {
      key: "document", text: "Document", hint: limits.text,
      onclick: () => {
        button.focus();
        docFile.click();
      },
    },
    { key: "m365", text: "Document from Microsoft 365", hint: "A Word or PDF file on SharePoint or OneDrive, found by Work IQ", onclick: () => openPick("m365") },
    // An asker can't attach the owner's knowledge topics: that would bypass the place's topics (rule 7).
    !standin && { key: "topic", text: "Knowledge topic", hint: "One of your profile's knowledge topics", onclick: () => openPick("topic") },
    { key: "link", text: "Link", hint: "A GitHub issue, pull request or file of a repository you link", onclick: () => openPick("link") },
  ].filter(Boolean);
  const wrap = menuButton({
    id: `${id}-add`, label: el("span", { "aria-hidden": "true", text: "+" }), ariaLabel: "Attach to the message",
    title: standin ? "Attach an image, a document or a link" : "Attach an image, a document, a knowledge topic or a link",
    items: entries, className: "btn small attach-plus",
  });
  const button = wrap.querySelector("button");
  button.setAttribute("aria-describedby", `${id}-hint`);
  const pop = wrap.querySelector(".menu-pop");
  const nodes = new Map(entries.map((entry, at) => [entry.key, pop.children[at]]));
  // What the menu offers is read when it first opens: Microsoft 365 shows once Work IQ is known
  // to be signed in. Not known, the rest still works and its forms say why.
  syncMenu();
  pop.addEventListener("beforetoggle", (e) => {
    if (e.newState === "open") load().catch(() => {});
  });
  const list = el("ul", { class: "attach-list", id: `${id}-attached`, role: "list", "aria-label": "Attachments to send", hidden: true });
  const pick = el("div", { class: "attach-pick", id: `${id}-pick`, role: "group", hidden: true });
  // Escape leaves the form, not the dialog it is in; Enter in its field does its button's work
  // rather than send the message.
  pick.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      closePick();
    } else if (e.key === "Enter" && e.target?.localName === "input") {
      e.preventDefault();
      e.stopPropagation();
      pick.querySelector(".btn.primary")?.click();
    }
  });

  function load() {
    loading ??= api("/api/attachments").then((answer) => {
      options = answer;
      syncMenu();
      return answer;
    }, (err) => {
      loading = null;
      throw err;
    });
    return loading;
  }

  function syncMenu() {
    for (const entry of entries) {
      if (entry.key === "image") continue;
      entry.disabled = Boolean(why);
      const node = nodes.get(entry.key);
      if (why) node.setAttribute("aria-disabled", "true");
      else node.removeAttribute("aria-disabled");
      const hint = node.querySelector(".menu-hint");
      const text = why || entry.hint;
      if (hint.textContent !== text) hint.textContent = text;
    }
    // Don't detach the focused item when the options arrive while the menu is open.
    const m365 = nodes.get("m365");
    if (!options?.m365) m365.remove();
    else if (!pop.contains(m365)) nodes.get("document").after(m365);
  }

  const of = (kind) => items.filter((item) => item.kind === kind);
  const documents = () => of("document").length + of("m365").length;

  function draw() {
    list.hidden = !items.length;
    list.replaceChildren(...items.map((item, at) => {
      const detail = item.kind === "document" ? imageSize(item.size) : item.kind === "m365" ? item.label : item.kind === "link" ? item.title : null;
      return el("li", { class: "attach-item" },
        el("span", { class: "badge", text: attachWord(item.kind) }),
        el("span", { class: "attach-name", text: item.shown }),
        detail ? el("span", { class: "muted small attach-detail", text: detail }) : null,
        el("button", {
          "data-icon": "trash", type: "button", class: "btn small", "aria-label": `Remove ${item.shown}`, ...drawnBusy(busy()),
          onclick: () => remove(at),
        }, "Remove"));
    }));
  }

  function remove(at) {
    items.splice(at, 1);
    draw();
    const buttons = list.querySelectorAll("button");
    (buttons[Math.min(at, buttons.length - 1)] ?? button).focus();
  }

  function add(item) {
    items.push(item);
    draw();
  }

  function closePick() {
    pick.hidden = true;
    pick.replaceChildren();
    button.focus();
  }

  /** Opens the form that picks a knowledge topic, a link or a Microsoft 365 file (`kind`). */
  async function openPick(kind) {
    if (why || busy()) return;
    const error = el("p", { class: "form-error", id: `${id}-pick-error`, role: "alert" });
    const cancel = el("button", { type: "button", class: "btn small", id: `${id}-pick-cancel`, onclick: () => closePick() }, "Cancel");
    const form = { topic: topicForm, link: linkForm, m365: m365Form }[kind](error);
    pick.setAttribute("aria-label", form.title);
    pick.replaceChildren(...form.fields, error, el("div", { class: "form-actions" }, cancel, form.primary));
    pick.hidden = false;
    form.focus.focus();
    try {
      await load();
    } catch (err) {
      // A topic is picked from what the agent answers; a link or a search goes without it.
      if (!form.needs || !pick.contains(form.primary)) return;
      error.textContent = `Your profile's knowledge topics couldn't be read: ${err.message}`;
      cancel.focus();
      return;
    }
    if (pick.contains(form.primary)) form.fill(cancel);
  }

  function topicForm(error) {
    const select = el("select", { id: `${id}-topic`, "aria-describedby": `${id}-topic-hint ${id}-pick-error` });
    const hint = el("span", {
      class: "muted small", id: `${id}-topic-hint`,
      text: "Its text goes with the message, as information. A peer that answers gets it only within the topic's sharing.",
    });
    const primary = el("button", {
      type: "button", class: "btn small primary", id: `${id}-pick-add`, disabled: true,
      onclick: () => {
        const name = select.value;
        if (!name) return;
        if (of("topic").length >= limits.topics) {
          error.textContent = "A message carries at most 5 knowledge topics.";
          return;
        }
        add({ kind: "topic", topic: name, shown: name, told: { source: "topic", name } });
        closePick();
      },
    }, "Attach topic");
    return {
      title: "Attach a knowledge topic", primary, focus: select, needs: true,
      fields: [el("label", { class: "field" }, el("span", { text: "Knowledge topic" }), select, hint)],
      fill(cancel) {
        const taken = new Set(of("topic").map((item) => item.topic));
        const topics = (options?.topics ?? []).filter((topic) => !taken.has(topic.name));
        select.replaceChildren(...topics.map((topic) => el("option", { value: topic.name, text: topic.name })));
        select.disabled = !topics.length;
        primary.disabled = !topics.length;
        if (!topics.length) {
          hint.textContent = options?.topics?.length
            ? "Each of your profile's knowledge topics is attached already."
            : "Your profile has no knowledge topics yet: add them under Knowledge.";
          cancel.focus();
        }
      },
    };
  }

  function linkForm(error) {
    const input = el("input", {
      type: "url", id: `${id}-link`, spellcheck: "false", autocomplete: "off", maxlength: "500",
      placeholder: "https://github.com/owner/repo/issues/7", "aria-describedby": `${id}-link-hint ${id}-pick-error`,
    });
    const hint = el("span", { class: "muted small", id: `${id}-link-hint`, text: "An issue, pull request or file of a repository your profile links, read with your GitHub account." });
    const primary = el("button", {
      type: "button", class: "btn small primary", id: `${id}-pick-add`,
      onclick: async () => {
        const url = input.value.trim();
        error.textContent = "";
        input.removeAttribute("aria-invalid");
        const stop = (text) => {
          error.textContent = text;
          input.setAttribute("aria-invalid", "true");
          input.focus();
        };
        if (!url) return stop("Paste the link to attach.");
        if (of("link").some((item) => item.url === url)) return stop("This link is attached already.");
        if (of("link").length >= limits.links) return stop("A message carries at most 5 links.");
        if (buttonBusy(primary)) return undefined;
        const restore = markBusy(primary, "Checking…");
        try {
          const { link } = await api("/api/attachments/link", { method: "POST", body: JSON.stringify({ url }) });
          if (!pick.contains(primary)) return;
          add({ kind: "link", url, shown: link.name, title: link.title ?? null, told: { source: "link", name: link.name } });
          closePick();
        } catch (err) {
          stop(err.message);
        } finally {
          restore();
        }
        return undefined;
      },
    }, "Attach link");
    return {
      title: "Attach a link", primary, focus: input,
      fields: [el("label", { class: "field" }, el("span", { text: "Link" }), input, hint)],
      fill() {
        const repos = (options?.repos ?? []).map((repo) => repo.repo).filter(Boolean);
        if (repos.length) hint.textContent = `An issue, pull request or file of a repository your profile links (${repos.join(", ")}), read with your GitHub account.`;
        else hint.textContent = "Your profile links no GitHub repository yet: link one first, then attach its issues, pull requests and files.";
      },
    };
  }

  function m365Form(error) {
    const path = "/api/attachments/m365";
    const input = el("input", {
      type: "search", id: `${id}-m365-query`, spellcheck: "false", autocomplete: "off", maxlength: "200",
      "aria-describedby": `${id}-m365-hint ${id}-pick-error`,
    });
    const hint = el("span", {
      class: "muted small", id: `${id}-m365-hint`,
      text: standin
        ? "Searches and file reads use the stand-in's Work IQ budget. Only Word and PDF files with labels the stand-in allows can be attached."
        : "Work IQ finds Word and PDF files on SharePoint and OneDrive with your account. A labeled file goes to a peer only if its grant covers the label.",
    });
    const found = el("ul", { class: "attach-results", id: `${id}-m365-results`, role: "list", "aria-label": "Files found", hidden: true });
    const status = el("p", { class: "muted small", id: `${id}-m365-status`, role: "status" });
    const choose = async (file, chooser) => {
      error.textContent = "";
      if (documents() >= limits.documents) {
        error.textContent = "A message carries at most 5 documents.";
        return;
      }
      if (of("m365").some((item) => item.url === file.url)) {
        error.textContent = `${file.name} is attached already.`;
        return;
      }
      if (buttonBusy(chooser)) return;
      const restore = markBusy(chooser, "Checking…");
      try {
        const { file: picked } = await api(standin ? `${path}?standin=true` : path, { method: "POST", body: JSON.stringify({ url: file.url }) });
        if (!pick.contains(chooser)) return;
        if (documents() >= limits.documents) {
          error.textContent = "A message carries at most 5 documents.";
          return;
        }
        add({ kind: "m365", url: picked.url, shown: picked.name, label: picked.label, told: { source: "document", name: picked.name } });
        closePick();
      } catch (err) {
        error.textContent = err.message;
        chooser.focus();
      } finally {
        restore();
      }
    };
    const primary = el("button", {
      type: "button", class: "btn small primary", id: `${id}-pick-add`,
      onclick: async () => {
        const query = input.value.trim();
        error.textContent = "";
        if (!query) {
          error.textContent = "Say what to search for.";
          input.focus();
          return;
        }
        if (buttonBusy(primary)) return;
        const restore = markBusy(primary, "Searching…");
        status.textContent = "";
        try {
          const answer = await api(`${path}?query=${encodeURIComponent(query)}${standin ? "&standin=true" : ""}`);
          const files = answer.files ?? [];
          found.hidden = !files.length;
          found.replaceChildren(...files.map((file) => {
            const chooser = el("button", {
              type: "button", class: "btn small", "aria-label": `Attach ${file.name}`,
              onclick: () => choose(file, chooser),
            }, "Attach");
            return el("li", { class: "attach-item" },
              el("span", { class: "attach-name", text: file.name }),
              file.label ? el("span", { class: "muted small attach-detail", text: file.label }) : null,
              chooser);
          }));
          status.textContent = files.length ? `${nOf(files.length, "file")} found.` : "Work IQ found no Word or PDF file for that.";
        } catch (err) {
          error.textContent = err.message;
          input.focus();
        } finally {
          restore();
        }
      },
    }, "Search");
    return {
      title: "Attach a document from Microsoft 365", primary, focus: input,
      fields: [el("label", { class: "field" }, el("span", { text: "Search Microsoft 365" }), input, hint), status, found],
      fill() {
        if (!options?.m365) error.textContent = "Work IQ isn't signed in: sign it in under Microsoft 365 to pick a file there.";
      },
    };
  }

  return {
    /** The + button's menu (a ui/menu.js wrap), the button, the list, the form and the
     * document picker: the box's parts. */
    wrap, button, list, pick, docFile,
    /** Where file `file` goes: "image", "document", or why it is refused. */
    async route(file) {
      const name = file.name ?? "";
      if (String(file.type ?? "").startsWith("image/") || /\.(png|jpe?g|gif|webp)$/i.test(name)) return "image";
      if (documentKind(documentCleanName(name)) || (!documentKind(name) && documentKindOfType(file.type))) return "document";
      if (file.size <= imageLimits().bytes && imageKind(new Uint8Array(await file.arrayBuffer()))) return "image";
      return attachOtherKind(file);
    },
    /** Adds document `file`: "" once added, else why it wasn't. */
    async take(file, current) {
      const shown = file.name || `Document ${documents() + 1}`;
      if (why) return `${shown} wasn't added: ${why}.`;
      const full = `${shown} wasn't added: a message carries at most 5 documents.`;
      if (documents() >= limits.documents) return full;
      try {
        const read = await documentRead(file, of("document").length + 1);
        if (!current()) return "";
        if (documents() >= limits.documents) return full;
        add({ kind: "document", ...read, shown: read.clean || shown });
        return "";
      } catch (err) {
        return err.message;
      }
    },
    /** What goes in the message's request as `attachments`: null for none. */
    payload() {
      if (!items.length) return null;
      const lists = {
        documents: of("document").map(({ name, data }) => ({ name, data })),
        m365: of("m365").map((item) => item.url),
        topics: of("topic").map((item) => item.topic),
        links: of("link").map((item) => item.url),
      };
      return Object.fromEntries(Object.entries(lists).filter(([, list]) => list.length));
    },
    /** What was attached, each with what the agent tells of it ({ source, name }) and the one
     * attachment that sends it again (`again`, as `attachments` takes it). */
    attached() {
      let nth = 0;
      return items.map((item) => {
        if (item.kind === "document") {
          nth += 1;
          const name = item.clean || `document-${nth}.${item.ext}`;
          return { told: { source: "document", name }, again: { documents: [{ name: item.name, data: item.data }] } };
        }
        const again = item.kind === "m365" ? { m365: [item.url] } : item.kind === "link" ? { links: [item.url] } : { topics: [item.topic] };
        return { told: item.told, again };
      });
    },
    count() {
      return items.length;
    },
    clear() {
      items.length = 0;
      pick.hidden = true;
      pick.replaceChildren();
      draw();
    },
    /** Says why the box's message takes no attachments now (`reason`, "" when it does): the menu
     * then offers images only. */
    allow(reason) {
      if (why === reason) return;
      why = reason;
      if (why && !pick.hidden) {
        pick.hidden = true;
        pick.replaceChildren();
      }
      syncMenu();
    },
    /** Why what is attached can't go with the message now ("" when it can, or there is none). */
    blocked() {
      return items.length ? why : "";
    },
    /** While the message is sent, nothing changes what is attached: an open form closes. */
    disable(on) {
      for (const remover of list.querySelectorAll("button")) remover.disabled = on;
      if (on && !pick.hidden) {
        pick.hidden = true;
        pick.replaceChildren();
      }
    },
  };
}

/** What was attached to a sent message (`attachments`, each { source, name, chars, labels } as
 * the agent tells it), by name, the list named `label`. */
function attachmentShownList(attachments, label) {
  return el("ul", { class: "attach-shown", role: "list", "aria-label": label },
    ...attachments.map((attached) => el("li", {
      class: "attach-chip",
      title: [
        attached.chars != null ? `${Number(attached.chars).toLocaleString("en-US")} characters` : "",
        attached.cut ? "cut to fit" : "",
        attached.labels?.length ? `Microsoft 365 label: ${attached.labels.join(", ")}` : "",
      ].filter(Boolean).join(" · ") || null,
    }, el("span", { class: "badge", text: attachWord(attached.source) }), el("span", { class: "attach-name", text: attached.name }))));
}
