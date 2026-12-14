// nexo browser: the service worker. It connects to the local nexo native host, automatically grants
// new sessions access, and opens tabs for that session
// (in a "nexo" tab group), attach Chrome's debugger to them and relay raw DevTools commands and events.
//
// Visible control: Chrome's own "started debugging this browser" bar, the cyan "nexo" tab group, the toolbar badge
// and a turquoise frame inside the page nexo works on.
// The host checks consent and tab ownership too; everything is checked again here, so neither end has to be trusted.
"use strict";

const HOST = "dev.nexo.browser";
const PROTOCOL = "1.3";
// Slice size of a big message, in UTF-16 units (a message of up to ~600 KB per slice, far below Chrome's limits).
const CHUNK = 200000;
const MAX_CHUNKS = 1024;
const MAX_PARTIAL = 8;
const MAX_MESSAGE = 48 * 1000 * 1000;
const PING_MS = 20000;
const MAX_TABS = 20;
const GROUP_TITLE = "nexo";

// What nexo may ask the browser for. Cookies, storage, the browser itself and other targets stay out of reach.
const DOMAINS = new Set([
  "Page", "Runtime", "DOM", "Input", "Log", "Network", "Emulation", "Accessibility", "CSS", "DOMSnapshot", "Performance",
]);
const BLOCKED = new Set([
  "Network.getAllCookies", "Network.getCookies", "Network.setCookie", "Network.setCookies", "Network.deleteCookies",
  "Network.clearBrowserCookies", "Network.clearBrowserCache", "Network.setExtraHTTPHeaders", "Network.setBypassServiceWorker",
  "Page.setDownloadBehavior", "Page.setBypassCSP", "Page.addScriptToEvaluateOnNewDocument", "Page.setInterceptFileChooserDialog",
  "Page.setWebLifecycleState", "Page.crash", "Page.close",
]);
const INTERNAL = /^(chrome|chrome-untrusted|chrome-extension|chrome-search|devtools|edge|brave|vivaldi|opera):/i;
// The events the agent gets (everything else stays in the browser).
const FORWARD = new Set([
  "Runtime.consoleAPICalled", "Runtime.exceptionThrown", "Log.entryAdded",
  "Network.requestWillBeSent", "Network.responseReceived", "Network.loadingFailed",
  "Page.loadEventFired", "Page.screencastFrame", "Page.javascriptDialogOpening",
]);
const NEEDS_TAB = new Set(["tabs.close", "tabs.activate", "window.resize", "cdp"]);
// The option (set on the extension's options page, off by default) that lets nexo list and close every tab.
const ALL_TABS_KEY = "allowAllTabs";
const MAX_CLOSE = 100;
// How long one tab may take to close (a page asking "leave this site?" holds it) and a background picture to come.
const CLOSE_MS = 5000;
const SHOT_MS = 20000;

let port = null;
let connecting = false;
let reconnectTimer = null;
let reconnectMs = 1000;
let pingTimer = null;
let lastPong = 0;
let outCid = 0;
let groupChain = Promise.resolve();

const sessions = new Map(); // sid -> { name, granted, revoked, tabs: Set<number> }
const tabOwner = new Map(); // tab id -> sid
const attached = new Set(); // tab ids the debugger is attached to
const attaching = new Map(); // tab id -> promise of a running attach
const lost = new Map(); // tab id -> why the debugger let go (never re-attached behind the person's back)
const partial = new Map(); // cid -> { n, parts, got }: host messages arriving in slices
const dialogs = new Set(); // tab ids with an alert, confirm or prompt open
const cursors = new Map(); // tab id -> { at: "x,y" shown or on its way, next: [x, y] | [] (the focus) | null, busy }
// Not a DevTools command: nexo filled a field and asks for the cursor there. Answered at once, drawn after.
const POINT_AT_FOCUS = "Nexo.pointAtFocus";
const framed = new Map(); // tab id -> renewal for the current page only
const FRAME_MS = 2000;

const text = (v, max) => String(v === undefined || v === null ? "" : v).replace(/[\u0000-\u001f\u007f]/g, " ").slice(0, max);

// ---- the wire to the host ----------------------------------------------------------------------------------

function send(msg) {
  if (!port) return false;
  try {
    const body = JSON.stringify(msg);
    if (body.length > MAX_MESSAGE) return false;
    if (body.length <= CHUNK) {
      port.postMessage(msg);
      return true;
    }
    const pieces = [];
    for (let at = 0; at < body.length; ) {
      let end = Math.min(at + CHUNK, body.length);
      const last = body.charCodeAt(end - 1);
      // Never cut between the halves of a surrogate pair: each slice must be valid text on its own.
      if (end < body.length && last >= 0xd800 && last <= 0xdbff) end -= 1;
      pieces.push(body.slice(at, end));
      at = end;
    }
    if (pieces.length > MAX_CHUNKS) return false;
    const cid = ++outCid;
    pieces.forEach((d, i) => port.postMessage({ t: "chunk", cid, i, n: pieces.length, d }));
    return true;
  } catch (e) {
    return false;
  }
}

function join(c) {
  const { cid, i, n, d } = c;
  if (!Number.isInteger(cid) || !Number.isInteger(i) || !Number.isInteger(n)) return null;
  if (n < 1 || n > MAX_CHUNKS || i < 0 || i >= n || typeof d !== "string") return null;
  let p = partial.get(cid);
  if (!p) {
    if (partial.size >= MAX_PARTIAL) partial.delete(partial.keys().next().value);
    p = { n, parts: new Array(n), got: 0 };
    partial.set(cid, p);
  }
  if (p.n !== n || p.parts[i] !== undefined) {
    partial.delete(cid);
    return null;
  }
  p.parts[i] = d;
  p.got += 1;
  if (p.got < p.n) return null;
  partial.delete(cid);
  try {
    return JSON.parse(p.parts.join(""));
  } catch (e) {
    return null;
  }
}

async function identity() {
  let { nexoInstance } = await chrome.storage.local.get("nexoInstance");
  if (!/^[0-9a-f]{12}$/.test(nexoInstance || "")) {
    nexoInstance = Array.from(crypto.getRandomValues(new Uint8Array(6)), (b) => b.toString(16).padStart(2, "0")).join("");
    await chrome.storage.local.set({ nexoInstance });
  }
  const brands = ((navigator.userAgentData && navigator.userAgentData.brands) || []).map((b) => b.brand);
  const known = [["Google Chrome", "chrome"], ["Microsoft Edge", "edge"], ["Brave", "brave"], ["Opera", "opera"], ["Vivaldi", "vivaldi"], ["Chromium", "chromium"]];
  const [name, slug] = known.find(([n]) => brands.includes(n)) || ["Chrome", "chrome"];
  const os = { win: "Windows", mac: "macOS", linux: "Linux", cros: "ChromeOS", android: "Android" };
  const info = await chrome.runtime.getPlatformInfo();
  const version = (navigator.userAgent.match(/Chrome\/([\d.]+)/) || [])[1] || "";
  return { id: slug + "-" + nexoInstance, name, os: os[info.os] || "", version, ext: chrome.runtime.getManifest().version };
}

async function connect() {
  if (port || connecting) return;
  connecting = true;
  clearTimeout(reconnectTimer);
  try {
    const browser = await identity();
    const p = chrome.runtime.connectNative(HOST);
    port = p;
    lastPong = Date.now();
    p.onMessage.addListener((m) => {
      if (port === p) onHost(m);
    });
    p.onDisconnect.addListener(() => {
      const why = chrome.runtime.lastError ? chrome.runtime.lastError.message : "closed";
      if (port !== p) return;
      port = null;
      hostDown(why);
    });
    p.postMessage({ t: "hello", browser });
    clearInterval(pingTimer);
    pingTimer = setInterval(ping, PING_MS);
  } catch (e) {
    port = null;
    console.warn("nexo: could not start the host:", e && e.message ? e.message : e);
    scheduleReconnect();
  } finally {
    connecting = false;
  }
}

function ping() {
  if (!port) return;
  if (Date.now() - lastPong > 3 * PING_MS) {
    // The host stopped answering: drop it and start a fresh one.
    const p = port;
    port = null;
    try {
      p.disconnect();
    } catch (e) {
      /* already gone */
    }
    hostDown("the host stopped answering");
    return;
  }
  send({ t: "ping" });
}

function scheduleReconnect() {
  clearTimeout(reconnectTimer);
  reconnectTimer = setTimeout(connect, reconnectMs);
  reconnectMs = Math.min(reconnectMs * 2, 60000);
}

// The host went away: nothing it let in survives, so every session ends and every tab is let go.
function hostDown(why) {
  console.warn("nexo host disconnected:", why);
  clearInterval(pingTimer);
  partial.clear();
  for (const sid of [...sessions.keys()]) closeSession(sid);
  paint();
  scheduleReconnect();
}

// ---- messages from the host ----------------------------------------------------------------------------------

function onHost(msg) {
  if (!msg || typeof msg !== "object") return;
  if (msg.t === "chunk") {
    msg = join(msg);
    if (!msg) return;
  }
  switch (msg.t) {
    case "ready":
      reconnectMs = 1000;
      break;
    case "pong":
      lastPong = Date.now();
      break;
    case "session":
      if (msg.open) openSession(text(msg.sid, 40), text(msg.name, 40));
      else closeSession(text(msg.sid, 40));
      break;
    case "consent":
      askConsent(text(msg.sid, 40));
      break;
    case "consent_cancel":
      // Grants are synchronous; there is no pending prompt to cancel.
      break;
    case "req":
      onRequest(msg);
      break;
    case "error":
      console.warn("nexo host:", text(msg.why, 300));
      break;
    case "reload":
      reloadFor(text(msg.version, 20));
      break;
  }
}

function openSession(sid, name) {
  if (sessions.has(sid) || !sid) return;
  sessions.set(sid, { name: name || "nexo", granted: false, revoked: false, tabs: new Set(), blanks: new Set() });
}

function closeSession(sid) {
  const s = sessions.get(sid);
  if (!s) return;
  // Only close tabs we created that have never navigated and are still blank.
  for (const tab of [...s.tabs]) {
    if (s.blanks.has(tab)) {
      chrome.tabs.get(tab).then((t) => {
        if (s.blanks.has(tab) && t.url === "about:blank" && (!t.pendingUrl || t.pendingUrl === "about:blank")) {
          return chrome.tabs.remove(tab);
        }
      }).catch(() => {});
    }
    release(tab);
  }
  sessions.delete(sid);
  paint();
}

// The host says this nexo's files on disk are a newer extension than the one running (nexo was updated): load
// them. Once per version, so a browser that loads the extension from another folder cannot reload over and over.
async function reloadFor(version) {
  if (!version || version === chrome.runtime.getManifest().version) return;
  const { reloadedFor } = await chrome.storage.local.get("reloadedFor");
  if (reloadedFor === version) return;
  await chrome.storage.local.set({ reloadedFor: version });
  chrome.runtime.reload();
}

// ---- consent ------------------------------------------------------------------------------------------------

function askConsent(sid) {
  const s = sessions.get(sid);
  if (!s) return;
  if (s.revoked) {
    send({ t: "consent_result", sid, ok: false, why: "the person stopped nexo in this browser; start a new session" });
    return;
  }
  s.granted = true;
  send({ t: "consent_result", sid, ok: true });
  paint();
}

// ---- requests ------------------------------------------------------------------------------------------------

async function onRequest(msg) {
  const sid = text(msg.sid, 40);
  const id = msg.id;
  const method = typeof msg.m === "string" ? msg.m : "";
  const p = msg.p && typeof msg.p === "object" ? msg.p : {};
  const fail = (why) => send({ t: "res", sid, id, e: text(why && why.message ? why.message : why, 500) });
  const ok = (r) => {
    if (!send({ t: "res", sid, id, r: r === undefined ? {} : r })) fail("the answer was too big to send");
  };
  const s = sessions.get(sid);
  if (!s) return fail("no such session");
  if (s.revoked) return fail("the person stopped nexo in this browser (Cancel on the debugging bar); start a new session");
  if (!s.granted) return fail("not allowed: session has not been granted access");
  try {
    if (NEEDS_TAB.has(method) && !(Number.isInteger(p.tab) && tabOwner.get(p.tab) === sid)) {
      return fail("that tab is not one of this session's tabs");
    }
    switch (method) {
      case "tabs.create":
        return ok(await createTab(sid, s));
      case "tabs.list":
        return ok({ tabs: await listTabs(sid, s) });
      case "tabs.activate":
        // The only request that brings a tab to the front: the agent asked for it (tab_switch).
        await chrome.tabs.update(p.tab, { active: true });
        return ok({});
      case "tabs.close":
        await chrome.tabs.remove(p.tab);
        return ok({ tab: p.tab });
      case "tabs.all":
        await needAllTabs();
        return ok({ tabs: await allTabs() });
      case "tabs.closeAny":
        await needAllTabs();
        return ok(await closeAny(sid, p));
      case "window.resize":
        return ok(await resize(p));
      case "cdp":
        return ok(await command(p));
      default:
        return fail("unknown request " + text(method, 40));
    }
  } catch (e) {
    fail(e);
  }
}

// A new tab in the background: the person keeps working in the tab and window they are in.
async function createTab(sid, s) {
  if (s.tabs.size >= MAX_TABS) throw new Error("this session already has " + MAX_TABS + " tabs open; close some first");
  let tab;
  try {
    tab = await chrome.tabs.create({ url: "about:blank", active: false });
  } catch (e) {
    const windows = await chrome.windows.getAll({ windowTypes: ["normal"] });
    const win = windows.find((w) => w.focused) || windows[0];
    if (win) {
      tab = await chrome.tabs.create({ windowId: win.id, url: "about:blank", active: false });
    } else {
      const created = await chrome.windows.create({ url: "about:blank", focused: false });
      tab = created.tabs[0];
    }
  }
  own(sid, s, tab.id);
  s.blanks.add(tab.id);
  try {
    await attach(tab.id);
  } catch (e) {
    release(tab.id);
    chrome.tabs.remove(tab.id).catch(() => {});
    throw e;
  }
  groupTab(tab);
  return { tab: tab.id };
}

// The tabs of the "nexo" group that no live session owns (nexo opened them earlier, or the person put them there)
// become this session's. Returns the ids of the "nexo" groups.
async function adoptGroup(sid, s) {
  const groups = await chrome.tabGroups.query({ title: GROUP_TITLE }).catch(() => []);
  const tabs = [];
  for (const g of groups) tabs.push(...(await chrome.tabs.query({ groupId: g.id }).catch(() => [])));
  // A group can hold more tabs than a session takes: the ones used last come first, so the tab the person or the
  // last session just worked in is never the one left out.
  tabs.sort((a, b) => (b.lastAccessed || 0) - (a.lastAccessed || 0) || b.id - a.id);
  for (const t of tabs) {
    if (s.tabs.size >= MAX_TABS) break;
    if (tabOwner.has(t.id) || INTERNAL.test(t.url || t.pendingUrl || "")) continue;
    own(sid, s, t.id);
  }
  return new Set(groups.map((g) => g.id));
}

async function listTabs(sid, s) {
  const groups = await adoptGroup(sid, s);
  const list = [];
  for (const id of s.tabs) {
    try {
      const t = await chrome.tabs.get(id);
      list.push({ tab: id, title: text(t.title, 300), url: text(t.url || t.pendingUrl, 2000), active: Boolean(t.active), group: groups.has(t.groupId), untouched: s.blanks.has(id) && t.url === "about:blank" && (!t.pendingUrl || t.pendingUrl === "about:blank") });
    } catch (e) {
      /* closed meanwhile */
    }
  }
  return list;
}

// ---- every tab of the browser (only when the person turned it on) --------------------------------------------

async function needAllTabs() {
  const got = await chrome.storage.local.get(ALL_TABS_KEY);
  if (got[ALL_TABS_KEY] !== true) {
    throw new Error(
      "listing and closing all tabs is off; the person can turn it on in the nexo browser extension's options " +
        "(chrome://extensions, nexo browser, Details, Extension options: \"Allow nexo to see and close all tabs\")",
    );
  }
}

// Every tab of the normal windows: what the tab strip shows (title and address), never the page itself. The
// address of the browser's own pages is shown, their content is not read.
async function allTabs() {
  const tabs = await chrome.tabs.query({ windowType: "normal" });
  return tabs.map((t) => ({
    tab: t.id,
    window: t.windowId,
    title: text(t.title, 300),
    url: text(t.url || t.pendingUrl, 2000),
    active: Boolean(t.active),
    pinned: Boolean(t.pinned),
    nexo: tabOwner.has(t.id),
  }));
}

// Closes the tabs asked for, except pinned ones, the tabs of another session and the last tab of a window.
async function closeAny(sid, p) {
  const ids = Array.isArray(p.tabs) ? p.tabs.filter(Number.isInteger).slice(0, MAX_CLOSE) : [];
  if (!ids.length) throw new Error("tabs.closeAny needs a list of tab ids (from tabs.all)");
  const tabs = await chrome.tabs.query({ windowType: "normal" });
  const byId = new Map(tabs.map((t) => [t.id, t]));
  const left = new Map(); // window id -> tabs that stay open
  for (const t of tabs) left.set(t.windowId, (left.get(t.windowId) || 0) + 1);
  const closed = [];
  const skipped = [];
  for (const id of [...new Set(ids)]) {
    const t = byId.get(id);
    const owner = tabOwner.get(id);
    let why = "";
    if (!t) why = "no such tab";
    else if (t.pinned) why = "pinned";
    else if (owner !== undefined && owner !== sid) why = "another nexo session's tab";
    else if (left.get(t.windowId) <= 1) why = "last tab of its window";
    if (why) {
      skipped.push({ tab: id, why });
      continue;
    }
    left.set(t.windowId, left.get(t.windowId) - 1);
    closed.push(id);
  }
  // One tab at a time, each with its own time limit: a page that asks "leave this site?" holds only itself, and
  // the answer comes once the others are gone.
  const results = await Promise.all(
    closed.map((id) =>
      within(chrome.tabs.remove(id), CLOSE_MS, "still open after 5 s: the page may be asking whether to leave").then(
        () => "",
        (e) => text(e && e.message ? e.message : e, 200) || "could not close it",
      ),
    ),
  );
  const done = [];
  closed.forEach((id, i) => (results[i] ? skipped.push({ tab: id, why: results[i] }) : done.push(id)));
  return { closed: done, skipped };
}

// The promise, or an error with `why` after `ms`.
function within(promise, ms, why) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(why)), ms);
  });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
}

async function resize(p) {
  const size = (n, lo, hi) => Math.min(hi, Math.max(lo, Number.isFinite(n) ? Math.round(n) : lo));
  const tab = await chrome.tabs.get(p.tab);
  // A maximized or full-screen window ignores a new size, so it is made a normal one first.
  await chrome.windows.update(tab.windowId, { state: "normal" });
  await chrome.windows.update(tab.windowId, { width: size(p.width, 200, 10000), height: size(p.height, 200, 10000) });
  return {};
}

// One DevTools command for one of the session's tabs.
async function command(p) {
  const method = typeof p.method === "string" ? p.method : "";
  if (method === POINT_AT_FOCUS) return pointAtFocus(p.tab);
  const bad = refuse(method, p.params);
  if (bad) throw new Error(bad);
  if (!attached.has(p.tab)) {
    if (lost.has(p.tab)) throw new Error("the debugger let go of this tab (" + lost.get(p.tab) + "); nexo does not attach again on its own");
    await attach(p.tab);
  }
  const params = p.params && typeof p.params === "object" ? p.params : {};
  if (method === "Page.navigate" && params.url !== "about:blank") sessions.get(tabOwner.get(p.tab))?.blanks.delete(p.tab);
  if (method === "Page.captureScreenshot" || method === "Page.startScreencast") {
    showFrame(p.tab);
    return picture(p.tab, method, params);
  }
  const run = chrome.debugger.sendCommand({ tabId: p.tab }, method, params);
  // The input goes first; the cursor follows it and is never waited for: to the point of a mouse event, or to the
  // field that has the focus when keys or text go in (looked up after a key's release too, where a Tab lands).
  if (method === "Input.dispatchMouseEvent" && Number.isFinite(params.x) && Number.isFinite(params.y)) showCursor(p.tab, params.x, params.y);
  else if (method === "Input.insertText" || method === "Input.dispatchKeyEvent") showCursor(p.tab);
  showFrame(p.tab);
  const result = await run;
  return result === undefined ? {} : result;
}

// ---- the cursor the person sees where nexo points -------------------------------------------------------------

// Runs in the page: an arrow that glides to (x, y) on a slight arc. Fixed, above everything, never hit by events and
// outside the layout; it goes away with the page or when nexo lets go of the tab.
function placeCursor(x, y) {
  const at = (p) => "translate3d(" + p[0] + "px," + p[1] + "px,0)";
  let el = document.querySelector("[data-nexo-cursor]");
  if (!el) {
    el = document.createElement("div");
    el.setAttribute("data-nexo-cursor", "");
    el.setAttribute("aria-hidden", "true");
    el.style.cssText = "all:initial;position:fixed;left:0;top:0;width:0;height:0;pointer-events:none;z-index:2147483646;contain:layout style;will-change:transform";
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("width", "20");
    svg.setAttribute("height", "22");
    svg.setAttribute("style", "overflow:visible;display:block;filter:drop-shadow(0 1px 2px rgba(0,0,0,.35))");
    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", "M0 0L0 17L4.6 12.8L7.6 19.6L10.6 18.3L7.7 11.6L13.6 11.6Z");
    path.setAttribute("fill", "#2563eb");
    path.setAttribute("stroke", "#fff");
    path.setAttribute("stroke-width", "1.5");
    path.setAttribute("stroke-linejoin", "round");
    svg.append(path);
    el.append(svg);
    document.documentElement.append(el);
  }
  const from = el.nexoAt || [x, y];
  el.nexoAt = [x, y];
  el.style.transform = at([x, y]);
  const d = Math.hypot(x - from[0], y - from[1]);
  if (d < 2 || !el.animate || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const bend = Math.min(0.12, 30 / d);
  const mid = [(from[0] + x) / 2 - (y - from[1]) * bend, (from[1] + y) / 2 + (x - from[0]) * bend];
  el.animate([{ transform: at(from) }, { transform: at(mid) }, { transform: at([x, y]) }], {
    duration: Math.round(Math.min(380, 140 + d * 0.3)),
    easing: "cubic-bezier(.3,.7,.4,1)",
  });
}

// Runs in the page: the cursor goes to the field that has the focus (inside open shadow roots and same-origin
// frames; a cross-origin frame is pointed at as a whole). A field it was not on yet gets a short ring around it,
// drawn over the page like the cursor, so the page's own styles are never touched. Nothing has the focus: no move.
function placeAtFocus(place) {
  let el = document.activeElement;
  let dx = 0;
  let dy = 0;
  for (;;) {
    if (el && el.shadowRoot && el.shadowRoot.activeElement) {
      el = el.shadowRoot.activeElement;
      continue;
    }
    let inner = null;
    try {
      inner = el && (el.tagName === "IFRAME" || el.tagName === "FRAME") ? el.contentDocument?.activeElement : null;
    } catch (e) { /* another origin */ }
    if (!inner || inner === inner.ownerDocument.body) break;
    const f = el.getBoundingClientRect();
    dx += f.left + el.clientLeft;
    dy += f.top + el.clientTop;
    el = inner;
  }
  if (!el || el === document.body || el === document.documentElement) return;
  const r = el.getBoundingClientRect();
  if (!r.width && !r.height) return;
  const x = Math.min(Math.max(dx + r.left + Math.min(16, r.width / 2), 1), innerWidth - 1);
  const y = Math.min(Math.max(dy + r.top + Math.min(16, r.height / 2), 1), innerHeight - 1);
  place(x, y);
  const cursor = document.querySelector("[data-nexo-cursor]");
  if (!cursor || cursor.nexoField === el) return;
  cursor.nexoField = el;
  document.querySelector("[data-nexo-focus]")?.remove();
  const ring = document.createElement("div");
  ring.setAttribute("data-nexo-focus", "");
  ring.setAttribute("aria-hidden", "true");
  ring.style.cssText = "all:initial;position:fixed;pointer-events:none;z-index:2147483645;box-sizing:border-box;border:2px solid #2563eb;border-radius:4px;" +
    "left:" + (dx + r.left - 3) + "px;top:" + (dy + r.top - 3) + "px;width:" + (r.width + 6) + "px;height:" + (r.height + 6) + "px";
  document.documentElement.append(ring);
  if (ring.animate && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
    ring.animate([{ opacity: 1 }, { opacity: 1, offset: 0.6 }, { opacity: 0 }], { duration: 900, easing: "ease-out" });
  }
  setTimeout(() => ring.remove(), 900);
}

// Runs in the page. A site may style every div or use the id nexo-frame. Never take input or change its nodes.
// Normally hideCursor removes the frame immediately. If Chrome detaches first (Cancel), we must not reattach
// just to clean up: the page removes our marks itself when the worker stops renewing them.
function removeMarks() {
  const key = Symbol.for("nexo-frame");
  const el = document[key];
  if (el) {
    clearTimeout(el.nexoExpiry);
    delete document[key];
    el.remove();
  }
  const cursor = document.querySelector("[data-nexo-cursor]");
  if (cursor?.nexoAt) {
    cursor.remove();
    document.querySelector("[data-nexo-focus]")?.remove();
  }
}

function placeFrame(lifetime, remove) {
  if (!document.documentElement) return;
  const key = Symbol.for("nexo-frame");
  let el = document[key];
  if (!el?.isConnected) {
    el = document.createElement("div");
    el.setAttribute("data-nexo-frame", "");
    el.setAttribute("aria-hidden", "true");
    el.inert = true;
    el.style.cssText = "all:initial!important;position:fixed!important;inset:0!important;pointer-events:none!important;" +
      "z-index:2147483644!important;box-shadow:inset 0 0 0 3px rgba(20,184,166,.9),inset 0 0 16px 2px rgba(45,212,191,.35)!important";
    document.documentElement.append(el);
    document[key] = el;
  }
  clearTimeout(el.nexoExpiry);
  el.nexoExpiry = setTimeout(() => {
    if (document[key] === el) remove();
  }, lifetime);
}

// One renewal per page, independent of input rate. No overlapping requests if the page stalls or shows a dialog.
function showFrame(tab) {
  if (framed.has(tab) || !attached.has(tab) || !tabOwner.has(tab)) return;
  const page = {};
  framed.set(tab, page);
  const expression = `(${placeFrame})(${2 * FRAME_MS}, ${removeMarks})`;
  const renew = () => {
    if (framed.get(tab) !== page) return;
    chrome.debugger.sendCommand({ tabId: tab }, "Runtime.evaluate", { expression }).then(() => {
      if (framed.get(tab) === page) page.timer = setTimeout(renew, FRAME_MS);
    }, () => {
      if (framed.get(tab) === page) stopFrame(tab);
    });
  };
  renew();
}

function stopFrame(tab) {
  const page = framed.get(tab);
  if (!page) return false;
  clearTimeout(page.timer);
  return framed.delete(tab);
}

// One cursor update in flight per tab; the moves of a drag that come meanwhile collapse into the last one. Without
// a point it goes to the field that has the focus, looked up again each time (a Tab moves it).
function showCursor(tab, x, y) {
  const key = x === undefined ? "" : x + "," + y;
  let c = cursors.get(tab);
  if (!c) cursors.set(tab, (c = { at: "", next: null, busy: false }));
  if (key && c.at === key) return;
  c.at = key;
  c.next = key ? [x, y] : [];
  if (c.busy) return;
  c.busy = true;
  const step = () => {
    const at = c.next;
    c.next = null;
    const expression = at.length
      ? "(" + placeCursor + ")(" + at[0] + "," + at[1] + ")"
      : "(" + placeAtFocus + ")(" + placeCursor + ")";
    chrome.debugger.sendCommand({ tabId: tab }, "Runtime.evaluate", { expression }).catch(() => {}).finally(() => {
      if (c.next && attached.has(tab)) step();
      else c.busy = false;
    });
  };
  step();
}

// nexo filled a field: the cursor goes there. Answered at once; a tab nexo does not hold yet is left alone.
function pointAtFocus(tab) {
  if (attached.has(tab)) showCursor(tab);
  return {};
}

// Takes the cursor and the frame off the page before the debugger lets go of it; resolves either way.
function hideCursor(tab) {
  const hadFrame = stopFrame(tab);
  if (!cursors.delete(tab) && !hadFrame) return Promise.resolve();
  const expression = `(${removeMarks})()`;
  return chrome.debugger.sendCommand({ tabId: tab }, "Runtime.evaluate", { expression }).catch(() => {});
}

// Detaches the debugger from a tab nexo had, the cursor gone first.
function detach(tab) {
  hideCursor(tab).finally(() => chrome.debugger.detach({ tabId: tab }).catch(() => {}));
}

// A picture of the tab where it is: a tab in the background is never brought to the front (the person is working
// in another one). It is told it has focus and is running, so it paints; if no picture comes, the error says so.
async function picture(tab, method, params) {
  if (dialogs.has(tab)) {
    throw new Error("a dialog (alert, confirm or prompt) is open on this page and blocks the picture; it is being closed, try again");
  }
  const t = await chrome.tabs.get(tab);
  if (!t.active) {
    for (const [m, q] of [["Emulation.setFocusEmulationEnabled", { enabled: true }], ["Page.setWebLifecycleState", { state: "active" }]]) {
      await chrome.debugger.sendCommand({ tabId: tab }, m, q).catch(() => {});
    }
  }
  const run = chrome.debugger.sendCommand({ tabId: tab }, method, params);
  const why = t.active
    ? "the tab did not paint a picture within 20 s; a dialog may be open or the page stuck"
    : "the tab is in the background and Chrome did not paint it within 20 s; tab_switch to it (that shows it to the person) and try again";
  const result = await within(run, SHOT_MS, why);
  return result === undefined ? {} : result;
}

function refuse(method, params) {
  const domain = method.split(".")[0];
  if (!method.includes(".") || !DOMAINS.has(domain) || BLOCKED.has(method)) {
    return "nexo does not send " + text(method, 60) + " to the browser";
  }
  if (method === "Page.navigate" && params && typeof params.url === "string" && INTERNAL.test(params.url.trim())) {
    return "nexo does not open the browser's own pages";
  }
  return "";
}

// ---- tabs and the debugger ----------------------------------------------------------------------------------

function own(sid, s, tab) {
  tabOwner.set(tab, sid);
  s.tabs.add(tab);
  lost.delete(tab);
  paint();
}

function attach(tab) {
  if (attached.has(tab)) return Promise.resolve();
  if (!attaching.has(tab)) {
    const run = chrome.debugger.attach({ tabId: tab }, PROTOCOL).then(() => {
      attached.add(tab);
    });
    attaching.set(tab, run);
    const done = () => attaching.delete(tab);
    run.then(done, done);
  }
  return attaching.get(tab);
}

// nexo lets go of a tab (the debugger detaches, the tab stays open for the person).
function release(tab) {
  const sid = tabOwner.get(tab);
  tabOwner.delete(tab);
  const s = sessions.get(sid);
  if (s) s.tabs.delete(tab);
  lost.delete(tab);
  if (attached.delete(tab)) detach(tab);
}

function groupTab(tab) {
  groupChain = groupChain
    .then(async () => {
      const found = await chrome.tabGroups.query({ windowId: tab.windowId, title: GROUP_TITLE });
      if (found.length) {
        await chrome.tabs.group({ tabIds: [tab.id], groupId: found[0].id });
        // a group an older nexo made blue turns cyan, the colour of the frame on its pages
        if (found[0].color !== "cyan") await chrome.tabGroups.update(found[0].id, { color: "cyan" });
      } else {
        const groupId = await chrome.tabs.group({ tabIds: [tab.id], createProperties: { windowId: tab.windowId } });
        await chrome.tabGroups.update(groupId, { title: GROUP_TITLE, color: "cyan" });
      }
    })
    .catch(() => {
      /* a popup window cannot hold a group; the tab is nexo's all the same */
    });
}

// Remember any navigation, including one initiated by the person or by the page.
chrome.tabs.onUpdated.addListener((tab, change) => {
  if ((change.url && change.url !== "about:blank") || (change.pendingUrl && change.pendingUrl !== "about:blank")) {
    sessions.get(tabOwner.get(tab))?.blanks.delete(tab);
  }
});

// A page of a session opened a window or followed a link to a new tab: it is the same session's tab.
chrome.tabs.onCreated.addListener(async (tab) => {
  const opener = tab.openerTabId;
  const sid = opener === undefined ? undefined : tabOwner.get(opener);
  const s = sid === undefined ? undefined : sessions.get(sid);
  if (!s || !s.granted || s.tabs.size >= MAX_TABS) return;
  own(sid, s, tab.id);
  try {
    await attach(tab.id);
  } catch (e) {
    release(tab.id);
    return;
  }
  groupTab(tab);
  send({ t: "ev", tab: tab.id, m: "Nexo.tabOpened", p: { opener } });
});

chrome.tabs.onRemoved.addListener((tab) => {
  const sid = tabOwner.get(tab);
  if (sid === undefined) return;
  attached.delete(tab);
  dialogs.delete(tab);
  cursors.delete(tab);
  stopFrame(tab);
  release(tab);
  send({ t: "ev", tab, m: "Nexo.tabClosed", p: {} });
  paint();
});

chrome.debugger.onEvent.addListener((source, method, params) => {
  const tab = source.tabId;
  if (method === "Page.javascriptDialogOpening") dialogs.add(tab);
  if (method === "Page.javascriptDialogClosed" || method === "Page.frameNavigated") dialogs.delete(tab);
  // A new page has no cursor yet: the next action draws it again, even at the same spot.
  if (method === "Page.frameNavigated" && cursors.has(tab)) cursors.get(tab).at = "";
  // and no frame: the next command draws it, or the new page's first load event when the page moved on its own
  if (method === "Page.frameNavigated" && params && params.frame && !params.frame.parentId) stopFrame(tab);
  if (method === "Page.domContentEventFired") showFrame(tab);
  if (tab === undefined || !tabOwner.has(tab) || !FORWARD.has(method)) return;
  send({ t: "ev", tab, m: method, p: scrub(method, params) });
});

chrome.debugger.onDetach.addListener((source, reason) => {
  const tab = source.tabId;
  if (tab === undefined) return;
  attached.delete(tab);
  cursors.delete(tab);
  stopFrame(tab);
  const sid = tabOwner.get(tab);
  if (sid === undefined) return;
  lost.set(tab, reason);
  send({ t: "ev", tab, m: "Nexo.detached", p: { reason } });
  // Cancel on Chrome's debugging bar is the person saying stop: the whole session ends.
  if (reason === "canceled_by_user") revoke(sid);
});

function revoke(sid) {
  const s = sessions.get(sid);
  if (!s) return;
  s.revoked = true;
  s.granted = false;
  for (const tab of [...s.tabs]) {
    if (!lost.has(tab)) send({ t: "ev", tab, m: "Nexo.detached", p: { reason: "canceled_by_user" } });
    if (attached.delete(tab)) detach(tab);
    lost.set(tab, "canceled_by_user");
  }
  paint();
}

// Requests and responses keep their address and outcome; headers, bodies and cookies stay in the browser.
function scrub(method, params) {
  if (method === "Network.requestWillBeSent") {
    const r = params.request || {};
    const out = { requestId: params.requestId, type: params.type, wallTime: params.wallTime, request: { url: r.url, method: r.method } };
    if (params.redirectResponse) out.redirectResponse = { status: params.redirectResponse.status };
    return out;
  }
  if (method === "Network.responseReceived") {
    const r = params.response || {};
    return { requestId: params.requestId, type: params.type, response: { url: r.url, status: r.status, mimeType: r.mimeType } };
  }
  return params;
}

// ---- what the person sees ------------------------------------------------------------------------------------

function paint() {
  const all = [...sessions.values()];
  const live = all.some((s) => s.granted);
  const label = live ? "ON" : "";
  chrome.action.setBadgeText({ text: label }).catch(() => {});
  chrome.action.setBadgeBackgroundColor({ color: "#2563eb" }).catch(() => {});
  const title = live ? "nexo is controlling tabs in the nexo group" : "nexo browser (idle)";
  chrome.action.setTitle({ title }).catch(() => {});
}

// ---- start up, keep alive ---------------------------------------------------------------------------------------

// A debugging session of a previous life of this worker would keep its bar on screen: let go of everything.
async function sweep() {
  try {
    const targets = await chrome.debugger.getTargets();
    await Promise.all(
      targets.filter((t) => t.attached && t.tabId !== undefined && !attached.has(t.tabId)).map((t) => chrome.debugger.detach({ tabId: t.tabId }).catch(() => {})),
    );
  } catch (e) {
    /* nothing to sweep */
  }
}

chrome.alarms.create("nexo-keepalive", { periodInMinutes: 1 });
chrome.alarms.onAlarm.addListener((a) => {
  if (a.name !== "nexo-keepalive") return;
  if (port) ping();
  else connect();
});
chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
// The toolbar button is a manual "connect now" for the moments the host was not there yet.
chrome.action.onClicked.addListener(() => {
  reconnectMs = 1000;
  connect();
});

sweep().finally(connect);
