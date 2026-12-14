// Run: node --test tools/chrome-extension-smoke.cjs
// Exercises the shipped worker handlers, not a reimplementation. No real Chrome/profile/native host.
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const assert = require('node:assert/strict');
const { test } = require('node:test');

function worker() {
  const event = () => ({ addListener() {} });
  const sent = [];
  const heard = {};
  const chrome = {
    tabs: { onCreated: event(), onRemoved: event(), onUpdated: event() },
    debugger: { onEvent: { addListener(f) { heard.event = f; } }, onDetach: { addListener(f) { heard.detach = f; } } },
    alarms: { create() {}, onAlarm: event() },
    runtime: { onStartup: event(), onInstalled: event() },
    action: {
      onClicked: event(), setBadgeText: async () => {},
      setBadgeBackgroundColor: async () => {}, setTitle: async () => {},
    },
  };
  // Drive worker timers explicitly, including the case where a cancelled renewal was already queued.
  const timers = new Set();
  const ctx = vm.createContext({ chrome, console, out: sent, heard, timers,
    setTimeout(f) { timers.add(f); return f; }, clearTimeout(f) { timers.delete(f); },
  });
  const source = fs.readFileSync(path.join(__dirname, '../crates/nexo-tools/assets/chrome-extension/background.js'), 'utf8');
  // Suppress only startup, which would connect a native host. Fail loudly if its shape changes.
  assert(source.endsWith('sweep().finally(connect);\n'));
  vm.runInContext(source.replace('sweep().finally(connect);', ''), ctx);
  vm.runInContext('port = {postMessage(m) {out.push(m)}};', ctx);
  return { sent, run: code => vm.runInContext(code, ctx) };
}

test('grant is automatic but only existing sessions may receive it', () => {
  const { run, sent } = worker();
  run('askConsent("missing")');
  assert.equal(sent.length, 0);
  run('openSession("s1", "test"); askConsent("s1")');
  assert.equal(sent.length, 1);
  assert.equal(sent[0].t, 'consent_result');
  assert.equal(sent[0].sid, 's1');
  assert.equal(sent[0].ok, true);
});

test('requests need a grant and cannot address another session\'s tabs', async () => {
  const { run, sent } = worker();
  await run('onRequest({sid:"missing",id:1,m:"tabs.list"})');
  assert.match(sent.pop().e, /no such session/);
  run('openSession("s1", "test")');
  await run('onRequest({sid:"s1",id:2,m:"tabs.list"})');
  assert.match(sent.pop().e, /not been granted/);
  run('askConsent("s1"); openSession("s2", "other"); tabOwner.set(99, "s2")');
  assert.equal(sent.pop().ok, true);
  await run('onRequest({sid:"s1",id:3,m:"tabs.activate",p:{tab:99}})');
  assert.match(sent.pop().e, /not one of this session/);
});

test('Cancel revokes access and a subsequent grant cannot undo it', async () => {
  const { run, sent } = worker();
  run('openSession("s1", "test"); askConsent("s1")');
  assert.equal(sent.pop().ok, true);
  run('revoke("s1"); askConsent("s1")');
  assert.equal(sent.pop().ok, false);
  await run('onRequest({sid:"s1",id:4,m:"tabs.list"})');
  assert.match(sent.pop().e, /person stopped/);
  // A fresh session is intentionally a new grant, not a persistent browser-wide ban.
  run('openSession("s2", "new"); askConsent("s2")');
  assert.equal(sent.pop().ok, true);
});

test('tab creation retries a normal window and never creates a window when one exists', async () => {
  const { run } = worker();
  run(`
    openSession('s', 'test');
    globalThis.calls = [];
    chrome.tabs.create = async (p) => { calls.push(p); if (!p.windowId) throw Error('popup'); return {id: 8, windowId:p.windowId}; };
    chrome.windows = { getAll: async () => [{id:1}, {id:2, focused:true}], create: async () => { throw Error('unexpected window'); } };
    chrome.debugger.attach = async () => {};
    chrome.tabGroups = { query: async () => [], update: async () => {} };
    chrome.tabs.group = async () => 1;
  `);
  await run(`createTab('s', sessions.get('s'))`);
  assert.equal(run('calls.length'), 2);
  assert.equal(run('calls[1].windowId'), 2);
});

test('session release removes only never-navigated blank tabs', async () => {
  const { run } = worker();
  run(`
    openSession('s', 'test');
    own('s', sessions.get('s'), 1); own('s', sessions.get('s'), 2); own('s', sessions.get('s'), 3);
    sessions.get('s').blanks.add(1); sessions.get('s').blanks.add(2);
    globalThis.removed = [];
    chrome.tabs.get = async (id) => ({url: id === 2 ? 'https://example.com' : 'about:blank'});
    chrome.tabs.remove = async (id) => { removed.push(id); };
    closeSession('s');
  `);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(Array.from(run('removed')), [1]);
});

test('keys, typed text and a fill bring the cursor to the focused field, after the input and never awaited', async () => {
  const { run } = worker();
  run(`
    globalThis.order = [];
    chrome.debugger.sendCommand = async (target, method, params) => {
      order.push(method === 'Runtime.evaluate' ? (params.expression.includes('placeAtFocus') ? 'focus' : 'point') : method);
      return {};
    };
    attached.add(7);
  `);
  for (const [method, params] of [['Input.insertText', {text: 'a'}], ['Input.dispatchKeyEvent', {type: 'keyUp', key: 'Tab'}]]) {
    run('order.length = 0');
    await run(`command({tab: 7, method: '${method}', params: ${JSON.stringify(params)}})`);
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(Array.from(run('order')), [method, 'focus']);
  }
  // Not a DevTools command: answered at once, nothing but the drawing reaches the page.
  run('order.length = 0');
  assert.deepEqual({ ...await run(`command({tab: 7, method: POINT_AT_FOCUS, params: {}})`) }, {});
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(Array.from(run('order')), ['focus']);
  // A pointer event still goes to its own point.
  run('order.length = 0');
  await run(`command({tab: 7, method: 'Input.dispatchMouseEvent', params: {type: 'mouseMoved', x: 5, y: 6}})`);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(Array.from(run('order')), ['Input.dispatchMouseEvent', 'point']);
  // Any other unknown domain is still refused.
  await assert.rejects(run(`command({tab: 7, method: 'Nexo.other', params: {}})`), /does not send/);
});

test('a turquoise frame marks the page nexo works on, again after a navigation, and goes when nexo lets go', async () => {
  const { run } = worker();
  run(`
    globalThis.order = [];
    chrome.debugger.sendCommand = async (target, method, params) => {
      order.push(method === 'Runtime.evaluate' && params.expression.includes('placeFrame') ? 'frame'
        : method === 'Runtime.evaluate' && params.expression.includes('nexo-frame') ? 'unframe' : method);
      return {};
    };
    chrome.debugger.detach = async () => { order.push('detach'); };
    attached.add(7); tabOwner.set(7, 's');
  `);
  const frames = () => Array.from(run('order')).filter((m) => m === 'frame').length;
  await run(`command({tab: 7, method: 'Input.dispatchMouseEvent', params: {type: 'mouseMoved', x: 5, y: 6}})`);
  await run(`command({tab: 7, method: 'Input.dispatchMouseEvent', params: {type: 'mousePressed', x: 5, y: 6}})`);
  assert.equal(frames(), 1, 'drawn once per page');
  // a subframe changes nothing; the top page moving on draws it again on the new page
  run(`heard.event({tabId: 7}, 'Page.frameNavigated', {frame: {id: 'f', parentId: 'top'}})`);
  run(`heard.event({tabId: 7}, 'Page.domContentEventFired', {})`);
  assert.equal(frames(), 1);
  run(`heard.event({tabId: 7}, 'Page.frameNavigated', {frame: {id: 'top'}})`);
  run(`heard.event({tabId: 7}, 'Page.domContentEventFired', {})`);
  assert.equal(frames(), 2);
  // The actual release path clears the frame before detaching, even without any input on the new page.
  run('release(7)');
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(Array.from(run('order')).slice(-2), ['unframe', 'detach']);
  assert.equal(run('framed.has(7) || timers.size > 0'), false);
});

test('Cancel lets the frame expire in the page, without trying to attach or send another command', async () => {
  const { run } = worker();
  run(`
    openSession('s', 'test'); own('s', sessions.get('s'), 7); attached.add(7);
    globalThis.calls = [];
    chrome.debugger.sendCommand = async (target, method, params) => { calls.push(params.expression); };
    showFrame(7);
  `);
  await new Promise(resolve => setImmediate(resolve));
  // Run the expression actually sent to the page. A renewal must reuse the element and replace its expiry.
  const children = [];
  const document = {
    documentElement: {append(el) { children.push(el); el.isConnected = true; }},
    querySelector: (q) => q.includes('data-nexo-frame') ? children[0] : null,
    createElement: () => ({style: {}, setAttribute() {}, remove() { children.pop(); }}),
  };
  const expiry = new Set();
  const draw = () => vm.runInNewContext(run('calls.at(-1)'), { document,
    setTimeout(f) { expiry.add(f); return f; }, clearTimeout(f) { expiry.delete(f); },
  });
  draw();
  assert.equal(children.length, 1);
  assert.equal(children[0].inert, true);
  assert.match(children[0].style.cssText, /pointer-events:none!important/);
  assert.match(children[0].style.cssText, /inset 0 0 0 3px rgba\(20,184,166/);
  assert.equal(children[0].textContent, undefined);
  run('globalThis.tick = [...timers][0]; timers.delete(tick); tick()');
  await new Promise(resolve => setImmediate(resolve));
  draw();
  assert.equal(children.length, 1);
  assert.equal(expiry.size, 1);
  run(`heard.detach({tabId: 7}, 'canceled_by_user'); tick()`);
  assert.equal(run('timers.size'), 0);
  assert.equal(run('calls.length'), 2);
  [...expiry][0]();
  assert.equal(children.length, 0);
});

test('a host update asks an older extension to reload once, not on every connection', async () => {
  const { run } = worker();
  const { version } = JSON.parse(fs.readFileSync(path.join(__dirname, '../crates/nexo-tools/assets/chrome-extension/manifest.json'), 'utf8'));
  assert.notEqual(version, '0.3.4');
  run(`
    globalThis.reloads = 0;
    chrome.runtime.getManifest = () => ({version: '0.3.4'});
    chrome.runtime.reload = () => { reloads++; };
    const saved = {};
    chrome.storage = {local: {get: async () => saved, set: async v => Object.assign(saved, v)}};
  `);
  for (const v of ['0.3.4', version, version]) {
    run(`onHost({t:'reload', version:${JSON.stringify(v)}})`);
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(run('reloads'), v === version ? 1 : 0);
  }
});
