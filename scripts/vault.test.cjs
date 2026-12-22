'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const test = require('node:test');

const vaultSource = fs.readFileSync(path.resolve(__dirname, '../static/js/vault.js'), 'utf8');

function loadVault(pathname, search = '') {
  const noop = () => {};
  const body = { addEventListener: noop };
  const window = {
    location: { pathname, search },
    addEventListener: noop,
    dispatchEvent: noop,
    localStorage: { removeItem: noop },
    confirm: () => false,
    scrollY: 0,
  };
  const document = {
    body,
    documentElement: { scrollTop: 0 },
    addEventListener: noop,
    getElementById: () => null,
    querySelector: () => null,
    querySelectorAll: () => [],
  };
  const context = {
    window,
    document,
    navigator: {},
    URLSearchParams,
    CustomEvent: class CustomEvent { constructor(type, init = {}) { this.type = type; this.detail = init.detail; } },
    requestAnimationFrame: (fn) => fn(),
    setInterval: () => 0,
    setTimeout,
    fetch: async () => ({ ok: true, text: async () => '' }),
    console,
  };
  vm.runInNewContext(vaultSource, context);
  return context;
}

test('currentView maps nested binder detail routes to binders', () => {
  assert.equal(loadVault('/binders/42').currentView(), 'binders');
  assert.equal(loadVault('/binders').currentView(), 'binders');
  assert.equal(loadVault('/dashboard').currentView(), 'home');
  assert.equal(loadVault('/', '?view=wantlist').currentView(), 'wantlist');
});

test('initSwipeToDelete sets icon button tooltip and aborts delete when confirm is declined', async () => {
  const listeners = {};
  let confirmCalls = 0;
  let lastConfirmMsg = null;
  let fetchCalls = 0;
  let dispatched = null;
  let createdBtn = null;
  const item = {
    dataset: {},
    style: {},
    getAttribute: (name) => (name === 'data-id' ? 'item-1' : null),
    addEventListener: (name, fn) => { listeners[name] = fn; },
    querySelector: () => createdBtn,
    appendChild: (el) => { createdBtn = el; },
  };
  const makeEl = () => {
    const attrs = {};
    const elListeners = {};
    return {
      attrs,
      style: {},
      innerHTML: '',
      setAttribute: (k, v) => { attrs[k] = v; },
      addEventListener: (name, fn) => { elListeners[name] = fn; },
      click: () => elListeners.click?.(),
      remove: () => { createdBtn = null; },
    };
  };
  const ctx = {
    window: {
      location: { pathname: '/dashboard', search: '' },
      addEventListener: () => {},
      dispatchEvent: (ev) => { dispatched = ev; },
      confirm: (msg) => { confirmCalls += 1; lastConfirmMsg = msg; return false; },
      RcardI18n: { t: (msg) => (msg === 'Remove this card from your vault?' ? 'Diese Karte aus deinem Tresor entfernen?' : msg) },
    },
    document: {
      body: { addEventListener: () => {} },
      documentElement: { scrollTop: 0 },
      addEventListener: () => {},
      createElement: makeEl,
      querySelectorAll: () => [item],
    },
    navigator: {},
    URLSearchParams,
    CustomEvent: class CustomEvent { constructor(type, init = {}) { this.type = type; this.detail = init.detail; } },
    requestAnimationFrame: (fn) => fn(),
    setInterval: () => 0,
    setTimeout: () => 0,
    fetch: async () => { fetchCalls += 1; return { ok: true, text: async () => '' }; },
    console,
  };
  vm.runInNewContext(vaultSource, ctx);
  ctx.initSwipeToDelete(ctx.document);
  listeners.touchstart({ touches: [{ clientX: 200 }] });
  listeners.touchmove({ touches: [{ clientX: 50 }] });
  listeners.touchend();
  assert.ok(createdBtn);
  assert.equal(createdBtn.attrs.title, 'Remove card from vault');
  assert.equal(createdBtn.attrs['aria-label'], 'Remove card from vault');
  assert.equal(createdBtn.attrs['data-i18n-attrs'], 'title aria-label');
  await createdBtn.click();
  assert.equal(confirmCalls, 1);
  assert.equal(lastConfirmMsg, 'Diese Karte aus deinem Tresor entfernen?');
  assert.equal(fetchCalls, 0);
  assert.equal(dispatched, null);
});
