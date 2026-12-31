// ---------- images with a message (#1401) ----------
// Every box whose message a model answers (Chat's Ask an agent, Run task, Plan, Develop, From an
// idea, the stand-in's Try it) takes images with it: Image in the + menu (ui/app/63-attach.js),
// a paste in its text box or a drop adds them, each a thumbnail with Remove (imageAttacher). The box refuses a
// file the agent would refuse before anything is sent, saying why: the agent's limits, checked
// as src/images.rs checks them, by the file's content rather than its name. It says before
// sending when the chosen provider or model can't take images (GET /api/images/takes), and
// offers to send without them; so does a refusal of the agent's. The images go in the message's
// request as { name, data }, the content in base64. Sent images show as thumbnails where the
// message shows (imageShownList), each a button that opens it full size (#image-view-dialog);
// an image's name is its alternative text. The page shows images from data: addresses only (its
// Content-Security-Policy): a kept image is read from its link, signed in as the page is.

/** The limits a message's images keep to, as the agent checks them (src/images.rs). */
function imageLimits() {
  return {
    count: 5,
    bytes: 5 * 1024 * 1024,
    accept: "image/png,image/jpeg,image/gif,image/webp",
    text: "PNG, JPEG, GIF or WebP, up to 5 MB each, 5 per message",
  };
}

/** The type image `bytes` (a Uint8Array) is by its first bytes, as the agent tells it; null
 * when it is no PNG, JPEG, GIF or WebP image. */
function imageKind(bytes) {
  const at = (offset, ...expected) => expected.every((b, i) => bytes[offset + i] === b);
  if (at(0, 0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a)) return "image/png";
  if (at(0, 0xff, 0xd8, 0xff)) return "image/jpeg";
  if (at(0, 0x47, 0x49, 0x46, 0x38) && (at(4, 0x37, 0x61) || at(4, 0x39, 0x61))) return "image/gif";
  if (bytes.length >= 12 && at(0, 0x52, 0x49, 0x46, 0x46) && at(8, 0x57, 0x45, 0x42, 0x50)) return "image/webp";
  return null;
}

/** `bytes` (a Uint8Array) in base64. */
function imageBase64(bytes) {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
}

/** A size in bytes, in words: "820 bytes", "34 KB", "1.2 MB". */
function imageSize(bytes) {
  if (bytes < 1024) return `${bytes} bytes`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** The name image `image` shows by, which is its alternative text. */
function imageName(image) {
  return image.name || "Pasted image";
}

/** File `file` (picked, pasted or dropped), the `at`th image of its message, read as one:
 * { name, type, size, data }, its content in base64. Refused, saying why and the limits, when
 * the agent would refuse it. */
async function imageRead(file, at) {
  const limits = imageLimits();
  const shown = file.name || `Image ${at}`;
  if (file.size > limits.bytes) throw new Error(`${shown} is larger than 5 MB: images are ${limits.text}.`);
  const bytes = new Uint8Array(await file.arrayBuffer());
  const type = imageKind(bytes);
  if (!type) throw new Error(`${shown} isn't a PNG, JPEG, GIF or WebP image: images are ${limits.text}.`);
  if (bytes.length > limits.bytes) throw new Error(`${shown} is larger than 5 MB: images are ${limits.text}.`);
  return { name: file.name ?? "", type, size: bytes.length, data: imageBase64(bytes) };
}

/** The files a paste or a drop carries (`data`, its DataTransfer). */
function imageFilesOf(data) {
  if (!data) return [];
  const files = [...(data.files ?? [])];
  if (files.length) return files;
  return [...(data.items ?? [])].filter((item) => item.kind === "file").map((item) => item.getAsFile()).filter(Boolean);
}

/** A message box's images, its parts' ids starting with `id`: Attach image, the limits, the
 * thumbnails each with Remove, why a file was refused, and the notice that the images can't go
 * with the box's choice, with a button that sends the message without them (onSend). A paste in
 * one of the box's text boxes (watch) and a drop on the box (dropOn) add images too. Its node
 * goes in the box, under its text box. With `attach`, a + button (ui/app/63-attach.js) takes
 * Attach image's place: its menu attaches documents, knowledge topics and links too, and a paste
 * or a drop adds documents as well as images. Try it uses the stand-in's attachment rules. */
function imageAttacher(id, { attach = false, standin = false } = {}) {
  const limits = imageLimits();
  const images = [];
  // What GET /api/images/takes is asked for the box's choice (null: nothing, the agent decides
  // when the message is sent), its answer ({ takes, reason }, null while unknown), and the
  // query asked now.
  let query = null;
  let answer = null;
  let pending = null;
  // The agent's refusal of the images last sent, in its words.
  let refusal = "";
  let without = false;
  let send = null;
  let busy = false;
  let generation = 0;
  const file = el("input", { type: "file", id: `${id}-file`, accept: limits.accept, multiple: true, hidden: true, tabindex: "-1" });
  const more = attach ? attachmentBox(id, {
    image: () => file.click(), files: (picked) => take(picked), busy: () => busy, standin,
  }) : null;
  const add = more ? more.button : el("button", {
    type: "button", class: "btn small image-add", id: `${id}-add`, "aria-describedby": `${id}-hint`,
    onclick: () => file.click(),
  }, "Attach image");
  const hint = el("span", {
    class: "muted small", id: `${id}-hint`,
    text: more ? "You can paste or drop images and documents here too." : `${limits.text}. You can paste or drop them here too.`,
  });
  const note = el("p", { class: "muted small image-note", id: `${id}-note`, hidden: true });
  const list = el("ul", { class: "image-thumbs", id: `${id}-list`, role: "list", "aria-label": "Images to send", hidden: true });
  const error = el("p", { class: "form-error", id: `${id}-error`, role: "alert" });
  const why = el("p", { id: `${id}-why`, class: "warn-text small" });
  const withoutButton = el("button", {
    type: "button", class: "btn small", id: `${id}-without`, "aria-describedby": `${id}-why`, hidden: true,
    onclick: () => sendWithout(),
  }, "Send without images");
  const notice = el("div", { class: "image-notice", id: `${id}-notice`, "aria-live": "polite", hidden: true }, why, withoutButton);
  const node = el("div", { class: "image-attach", id },
    el("div", { class: "image-attach-bar" }, more ? more.wrap : add, hint), file, more?.docFile ?? null, note, list,
    more?.list ?? null, more?.pick ?? null, error, notice);

  function showNotice() {
    const reason = !without && images.length && answer && !answer.takes
      ? answer.reason || "the chosen model doesn't take images" : "";
    const text = images.length ? refusal || (reason ? `These images can't go with this message: ${reason.replace(/\.$/, "")}.` : "") : "";
    notice.hidden = !text;
    if (why.textContent !== text) why.textContent = text;
    why.className = refusal ? "form-error" : "warn-text small";
    if (refusal) why.setAttribute("role", "alert");
    else why.removeAttribute("role");
    withoutButton.hidden = !send;
    withoutButton.disabled = busy;
  }

  function draw() {
    list.hidden = !images.length;
    list.replaceChildren(...images.map((image, at) => {
      const name = imageName(image);
      return el("li", { class: "image-thumb" },
        el("img", { src: `data:${image.type};base64,${image.data}`, alt: name, title: name }),
        el("span", { class: "muted small", text: imageSize(image.size) }),
        el("button", {
          "data-icon": "trash",
          type: "button", class: "btn small", "aria-label": `Remove ${name}`, ...drawnBusy(busy),
          onclick: () => remove(at),
        }, "Remove"));
    }));
    showNotice();
  }

  function remove(at) {
    images.splice(at, 1);
    error.textContent = "";
    if (!images.length) refusal = "";
    draw();
    const buttons = list.querySelectorAll("button");
    (buttons[Math.min(at, buttons.length - 1)] ?? add).focus();
  }

  /** Adds `files` that keep to the limits; says why each other one wasn't added. With `attach`,
   * a document goes with the documents. */
  async function take(files) {
    // Closing Try it or sending the message can clear the box during a file read.
    const started = generation;
    const current = () => started === generation;
    const refused = [];
    for (const f of files) {
      const route = more ? await more.route(f) : "image";
      if (!current()) return;
      if (route === "document") {
        const why = await more.take(f, current);
        if (!current()) return;
        if (why) refused.push(why);
        continue;
      }
      if (route !== "image") {
        refused.push(route);
        continue;
      }
      if (images.length >= limits.count) {
        refused.push(`${f.name || "An image"} wasn't added: a message carries at most 5 images.`);
        continue;
      }
      try {
        const image = await imageRead(f, images.length + 1);
        if (!current()) return;
        if (images.length >= limits.count) refused.push(`${f.name || "An image"} wasn't added: a message carries at most 5 images.`);
        else images.push(image);
      } catch (err) {
        if (!current()) return;
        refused.push(err.message);
      }
    }
    refusal = "";
    error.textContent = refused.join(" ");
    draw();
    await check();
  }

  /** Asks the agent whether the box's choice takes images, once there are some to send. */
  async function check() {
    if (!images.length || !query || answer || pending === query) return;
    const asked = query;
    pending = asked;
    let said = null;
    try {
      const reply = await api(`/api/images/takes?${asked}`);
      said = { takes: Boolean(reply.takes), reason: reply.reason ?? "" };
    } catch {
      // Not known: the agent says why when the message is sent.
    }
    // The box's choice changed meanwhile: its own question counts.
    if (pending !== asked) return;
    pending = null;
    answer = said;
    showNotice();
  }

  async function sendWithout() {
    if (!send || busy) return;
    without = true;
    refusal = "";
    showNotice();
    try {
      await send();
    } finally {
      without = false;
      showNotice();
    }
  }

  file.addEventListener("change", () => {
    const picked = [...(file.files ?? [])];
    file.value = "";
    return take(picked);
  });

  return {
    node,
    /** Adds `files` (File objects), as the button, a paste and a drop do. */
    take,
    /** Pasting images in text box `input` adds them. */
    watch(input) {
      input.addEventListener("paste", (e) => {
        const files = imageFilesOf(e.clipboardData);
        if (!files.length || busy || node.hidden) return undefined;
        e.preventDefault();
        return take(files);
      });
    },
    /** Dropping files on `zone` adds them. */
    dropOn(zone) {
      const carriesFiles = (e) => [...(e.dataTransfer?.types ?? [])].includes("Files");
      zone.addEventListener("dragover", (e) => {
        if (node.hidden || busy || !carriesFiles(e)) return;
        e.preventDefault();
        if (e.dataTransfer) e.dataTransfer.dropEffect = "copy";
        zone.classList.toggle("image-drop", true);
      });
      zone.addEventListener("dragleave", (e) => {
        if (!e.relatedTarget || !zone.contains(e.relatedTarget)) zone.classList.toggle("image-drop", false);
      });
      zone.addEventListener("drop", (e) => {
        zone.classList.toggle("image-drop", false);
        const files = imageFilesOf(e.dataTransfer);
        if (!files.length || node.hidden || busy) return undefined;
        e.preventDefault();
        return take(files);
      });
    },
    /** What sends the box's message, which Send without images does without them; and the
     * button's words. */
    onSend(fn, label = "Send without images") {
      send = fn;
      withoutButton.textContent = label;
      showNotice();
    },
    /** Whether the box's choice takes images: `next` is what GET /api/images/takes is asked
     * (its query), an answer known without asking ({ takes, reason }), or null (the agent
     * decides when the message is sent). `again` asks even if it was asked before. */
    ask(next, again = false) {
      if (next && typeof next === "object") {
        query = null;
        pending = null;
        answer = { takes: Boolean(next.takes), reason: next.reason ?? "" };
        showNotice();
        return Promise.resolve();
      }
      const wanted = next || null;
      if (wanted !== query || again) {
        query = wanted;
        answer = null;
        pending = null;
        showNotice();
      }
      return check();
    },
    /** The images to send, as the agent takes them: none when sent without them. */
    payload() {
      return without ? [] : images.map(({ name, data }) => ({ name, data }));
    },
    /** Why the images can't go with the message now ("" when they can, or there are none). */
    blocked() {
      return !without && images.length && answer && !answer.takes ? answer.reason || "the chosen model doesn't take images" : "";
    },
    /** Shows why the images can't go, and moves to Send without images. */
    point() {
      showNotice();
      (withoutButton.hidden ? add : withoutButton).focus();
    },
    /** The message was sent: its images went with it, or it went without them; so did what is
     * attached. */
    sent() {
      generation += 1;
      images.length = 0;
      refusal = "";
      without = false;
      error.textContent = "";
      more?.clear();
      draw();
    },
    /** Try it keeps its images available to retry, but doesn't resend files and links. */
    kept() {
      generation += 1;
      more?.clear();
      refusal = "";
      without = false;
      showNotice();
    },
    /** The message wasn't sent, for `err`: true when the agent refused its images, which the
     * box then says, in the agent's words, with Send without images. */
    failed(err) {
      without = false;
      const theirs = images.length > 0 && /without its images|without them|a message may carry PNG/.test(err?.message ?? "");
      refusal = theirs ? err.message : "";
      showNotice();
      return theirs;
    },
    show(on) {
      node.hidden = !on;
      // The + button may be beside the text box, out of the box (the composer's).
      if (more) more.wrap.hidden = !on;
    },
    shown() {
      return !node.hidden;
    },
    count() {
      return images.length;
    },
    /** The + button's menu, with `attach` (null without): a box may put it beside its text box. */
    plus: more?.wrap ?? null,
    /** What is attached besides images, as the message's request takes it (`attachments`): null
     * for none. */
    attachments() {
      return more?.payload() ?? null;
    },
    /** What was attached besides images, each with what the agent tells of it ({ source, name })
     * and the request's `attachments` that sends it alone again (`again`). */
    attachedItems() {
      return more?.attached() ?? [];
    },
    /** Says why the box's choice takes nothing but images (`reason`, "" when it takes all). */
    attachable(reason) {
      more?.allow(reason);
    },
    /** Why what is attached besides images can't go with the message now ("" when it can). */
    attachBlocked() {
      return more?.blocked() ?? "";
    },
    /** Says why what is attached can't go, and moves to its first Remove. */
    pointAttachments() {
      const why = more?.blocked();
      if (!why) return;
      error.textContent = `${why}: remove the documents, knowledge topics and links to send this message.`;
      (more.list.querySelector("button") ?? add).focus();
    },
    /** A line under Attach image about where the images go ("" for none). */
    note(text) {
      if (note.textContent !== text) note.textContent = text;
      note.hidden = !text;
    },
    /** While the message is sent, nothing changes its images or what is attached. */
    disable(on) {
      busy = Boolean(on);
      add.disabled = busy;
      for (const button of list.querySelectorAll("button")) button.disabled = busy;
      more?.disable(busy);
      showNotice();
    },
  };
}

/** Where image `image` shows from: a data: address of its content. One kept with a message is
 * read from its link (`url`) once, the page keeping the newest few. */
function imageSource(image) {
  if (image.data) return Promise.resolve(`data:${image.type};base64,${image.data}`);
  const kept = imageSource.kept ?? (imageSource.kept = new Map());
  let source = kept.get(image.url);
  if (!source) {
    source = imageFetch(image.url);
    kept.set(image.url, source);
    source.catch(() => kept.delete(image.url));
    if (kept.size > 40) kept.delete(kept.keys().next().value);
  }
  return source;
}

/** The image at `url` (a kept image's link), read signed in as the page is, as a data: address
 * of the type its content is. */
async function imageFetch(url) {
  if (authLost) throw new Error(SESSION_ENDED);
  let res;
  try {
    res = await fetch(url, { headers: { Authorization: `Bearer ${token}` } });
  } catch (err) {
    throw new Error(UNREACHABLE, { cause: err });
  }
  if (res.status === 401) {
    showAuthError();
    throw new Error(SESSION_ENDED);
  }
  if (!res.ok) throw new Error((await res.json().catch(() => ({}))).error || `${res.status} ${res.statusText}`);
  const bytes = new Uint8Array(await res.arrayBuffer());
  const type = imageKind(bytes);
  if (!type) throw new Error("it isn't a PNG, JPEG, GIF or WebP image");
  return `data:${type};base64,${imageBase64(bytes)}`;
}

/** Shows image `image` in `img` once it is read; if it can't be, says why in its title. */
async function imageShow(img, image) {
  try {
    img.setAttribute("src", await imageSource(image));
  } catch (err) {
    img.classList.toggle("image-missing", true);
    img.setAttribute("title", `${imageName(image)} couldn't be shown: ${err.message}`);
  }
}

/** Images sent with a message (`images`, each { name, media_type, size, url } as the agent
 * shows them) as thumbnails, the list named `label`: each a button that opens it full size,
 * with `idPrefix`-n ids when given (so a redrawn list keeps the focus). */
function imageShownList(images, label, idPrefix = null) {
  return el("ul", { class: "image-thumbs sent", role: "list", "aria-label": label },
    ...images.map((image, at) => {
      const name = imageName(image);
      const img = el("img", { alt: name });
      imageShow(img, image);
      return el("li", { class: "image-thumb" },
        el("button", {
          type: "button", class: "image-open", id: idPrefix ? `${idPrefix}-${at}` : null,
          title: `${name}, ${imageSize(image.size)}: open it full size`,
          onclick: (e) => openImageView(image, e.currentTarget),
        }, img));
    }));
}

/** Opens image `image` full size over the page; closing it goes back to `opener`. */
async function openImageView(image, opener) {
  const dialog = prepareDialog("#image-view-dialog");
  const img = $("#image-view-img");
  const name = imageName(image);
  const shown = (openImageView.shown = (openImageView.shown ?? 0) + 1);
  $("#image-view-h").textContent = name;
  $("#image-view-about").textContent = `${image.media_type ?? image.type} · ${imageSize(image.size)}`;
  $("#image-view-error").textContent = "";
  img.setAttribute("alt", name);
  img.removeAttribute("src");
  if (!dialog.open) {
    dialog.addEventListener("close", () => {
      if (opener?.isConnected) opener.focus({ preventScroll: true });
      else if (opener?.id) document.getElementById(opener.id)?.focus({ preventScroll: true });
    }, { once: true });
    dialog.showModal();
  }
  $("#image-view-close").focus();
  try {
    const source = await imageSource(image);
    if (shown === openImageView.shown) img.setAttribute("src", source);
  } catch (err) {
    if (shown === openImageView.shown) $("#image-view-error").textContent = `${name} couldn't be shown: ${err.message}`;
  }
}
