// Proofkin web UI: the signed-in devices of Settings › Remote access (#2622). It lists each
// device signed in to this web UI, as GET /api/devices gives them: its name in Proofkin's own
// words, when it was first and last seen, how it signed in, and which one is this device.
// Revoke signs one device out on the agent at once, and Revoke all others every device but
// this one. Neither can be undone, so each asks first, and then the list shows what the agent
// says is left. It works from any signed-in device, not only this computer. Uses app.js's $,
// el, api, toast, confirmDialog, markBusy, holdButtons, focusLost and stamp.
"use strict";

/// The devices the agent listed (null until it answers), the last read's error, the last
/// revoke's error in the agent's words, and whether a revoke runs now.
const devicesState = { list: null, loadError: "", error: "", busy: false };

/// Reads the list from the agent. It never rejects: the page's other parts load beside it.
async function loadDevices() {
  try {
    const res = await api("/api/devices");
    devicesState.list = Array.isArray(res?.devices) ? res.devices : [];
    devicesState.loadError = "";
  } catch (err) {
    devicesState.loadError = err?.message ?? String(err);
  }
  renderDevices();
}

/// The card's value in a few words for the Settings page; null until it is known.
function devicesSummary() {
  const list = devicesState.list;
  if (!list) return devicesState.loadError ? "Could not load" : null;
  if (!list.length) return "No device signed in";
  const others = list.filter((d) => !d.this_device).length;
  const all = `${list.length} ${list.length === 1 ? "device" : "devices"} signed in`;
  if (others === list.length) return all;
  return others ? `${all}: this one and ${others} ${others === 1 ? "other" : "others"}` : `${all}: this one`;
}

/// How `device` signed in, in words.
function deviceSignedIn(device) {
  const how = device.signed_in ?? {};
  if (how.with === "github") return `Signed in with GitHub as ${how.login} at ${how.host}`;
  if (how.with === "link") return "Signed in with the agent's link";
  return "Signed in some other way";
}

/// A row of the list: the device's name, "This device" for the one asking, how it signed in,
/// when it was first and last seen, and Revoke on every other device.
function deviceRow(device) {
  const id = `device-${device.id}`;
  const head = el("div", { class: "device-head" },
    el("strong", { text: device.name }),
    device.this_device ? el("span", { class: "badge ok", text: "This device" }) : null);
  const facts = el("div", { class: "muted small", id: `${id}-facts` },
    el("span", { text: deviceSignedIn(device) }), " · ",
    el("span", { text: `first seen ${stamp(device.first_seen_ms)}` }), " · ",
    el("span", { text: `last seen ${stamp(device.last_seen_ms)}` }));
  // Named "Revoke <name>" (its name hidden but read out), so the rows' buttons differ; how it
  // signed in and when it was seen describe it, for two devices with the same name.
  const revoke = device.this_device ? null : el("button", {
    type: "button", class: "btn small danger", "data-device-revoke": device.id,
    "aria-describedby": `${id}-facts`,
    onclick: (e) => revokeDevice(device, e.currentTarget),
  }, "Revoke", el("span", { class: "visually-hidden", text: ` ${device.name}` }));
  return el("li", { class: "device", "data-device": device.id, "data-this-device": device.this_device },
    el("div", { class: "device-about" }, head, facts),
    revoke);
}

function renderDevices() {
  const box = $("#devices");
  if (!box) return;
  $("#devices-error").textContent = devicesState.error;
  const list = devicesState.list;
  if (!list) {
    box.replaceChildren(devicesState.loadError
      ? el("p", { class: "small warn-text", text: `Could not load the signed-in devices: ${devicesState.loadError}` })
      : el("p", { class: "muted small", text: "Loading…" }));
    return;
  }
  const others = list.filter((d) => !d.this_device);
  const parts = [];
  if (devicesState.loadError) {
    parts.push(el("p", { class: "small warn-text", text: `Could not read the list again: ${devicesState.loadError}. It shows what the agent said before.` }));
  }
  parts.push(list.length
    ? el("ul", { class: "list devices-list", role: "list", "aria-label": "Signed-in devices" }, ...list.map(deviceRow))
    : el("p", { class: "muted small", text: "No device is signed in to this web UI." }));
  if (list.length && !list.some((d) => d.this_device)) {
    parts.push(el("p", { class: "muted small", text: "This tab signed in with the agent's link, so it isn't one of these devices: it stays signed in whatever you revoke." }));
  }
  parts.push(el("div", { class: "form-actions start" },
    others.length
      ? el("button", { type: "button", class: "btn small danger", id: "devices-revoke-others", onclick: (e) => revokeOtherDevices(e.currentTarget) },
        "Revoke all others")
      : el("p", { class: "muted small", text: "No other device is signed in." })));
  box.replaceChildren(...parts);
}

/// Runs `send` with `button` busy and the card's other buttons held, then reads the list
/// again, so it shows what the agent says is left; a refusal shows under the list in the
/// agent's words. The focus stays in the card.
async function devicesRevoke(button, busyLabel, send) {
  if (devicesState.busy) return;
  devicesState.busy = true;
  devicesState.error = "";
  $("#devices-error").textContent = "";
  const box = $("#devices");
  const release = holdButtons(Array.from(box.querySelectorAll("button")).filter((b) => b !== button));
  const restore = markBusy(button, busyLabel);
  try {
    await send();
  } catch (err) {
    devicesState.error = err?.message ?? String(err);
  } finally {
    restore();
    release();
  }
  await loadDevices();
  devicesState.busy = false;
  if (focusLost()) {
    (box.querySelector("button[data-device-revoke]") ?? $("#devices-revoke-others") ?? $("#settings-access-h"))?.focus();
  }
}

/// Revoke on `device`'s row: asks first, naming it, then signs it out.
async function revokeDevice(device, button) {
  if (devicesState.busy) return;
  const how = deviceSignedIn(device);
  const ok = await confirmDialog({
    title: `Revoke ${device.name}?`,
    body: `${device.name} (${how.charAt(0).toLowerCase()}${how.slice(1)}, last seen ${stamp(device.last_seen_ms)}) is signed out at once: its next request is refused and its open pages stop updating. To use the web UI there again, it must sign in again. This device and the others stay signed in.`,
    confirm: `Revoke ${device.name}`,
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  await devicesRevoke(button, "Revoking…", async () => {
    await api(`/api/devices/${encodeURIComponent(device.id)}`, { method: "DELETE" });
    toast(`${device.name} is signed out`);
  });
}

/// Revoke all others: asks first, saying how many it signs out, then signs out every device
/// but this one.
async function revokeOtherDevices(button) {
  if (devicesState.busy) return;
  const others = (devicesState.list ?? []).filter((d) => !d.this_device).length;
  const n = `${others} other ${others === 1 ? "device" : "devices"}`;
  const ok = await confirmDialog({
    title: `Revoke ${n}?`,
    body: "Every device but this one is signed out at once: their next requests are refused and their open pages stop updating. To use the web UI there again, each must sign in again. This device stays signed in.",
    confirm: `Revoke ${n}`,
    danger: true,
    irreversible: true,
  });
  if (!ok) return;
  await devicesRevoke(button, "Revoking…", async () => {
    const res = await api("/api/devices/revoke-others", { method: "POST" });
    const ended = res?.revoked ?? 0;
    toast(`${ended} other ${ended === 1 ? "device is" : "devices are"} signed out`);
  });
}
