'use strict';

const assert = require('node:assert/strict');
const test = require('node:test');

const scanner = require('../static/js/scanner.js');

test('scan error focuses after becoming visible and ignores stale focus requests', (t) => {
  const originalFrame = global.requestAnimationFrame;
  const frames = [];
  global.requestAnimationFrame = callback => frames.push(callback);
  t.after(() => {
    if (originalFrame === undefined) delete global.requestAnimationFrame;
    else global.requestAnimationFrame = originalFrame;
  });

  for (const state of ['visible', 'reset', 'scanning', 'detached', 'hidden']) {
    const component = scanner.createCardScanner();
    const ticks = [];
    let visible = false;
    let focusCalls = 0;
    const alert = {
      isConnected: true,
      getClientRects: () => visible ? [{}] : [],
      focus: () => { focusCalls += 1; },
    };
    component.$nextTick = callback => ticks.push(callback);
    component.$refs = { scanError: alert };
    component.handleScanError(new Error('Catalog unavailable'));
    ticks.shift()();
    assert.equal(focusCalls, 0, 'the alert is still hidden at the Alpine next tick');

    visible = state !== 'hidden';
    if (state === 'reset') component.scanError = '';
    if (state === 'scanning') component.scanning = true;
    if (state === 'detached') alert.isConnected = false;
    assert.equal(frames.length, 1);
    frames.shift()();
    assert.equal(focusCalls, state === 'visible' ? 1 : 0, state);
  }
});

test('loading preview uses the submitted crop and ignores reads after cancellation', async (t) => {
  const originalReader = global.FileReader;
  const originalFetch = global.fetch;
  const reads = [];
  const replies = [];
  global.FileReader = class { readAsDataURL(blob) { this.blob = blob; reads.push(this); } };
  global.fetch = (url) => (String(url).startsWith('/api/cards/price')
    ? Promise.resolve(new Response(JSON.stringify({ price: 0 }), { status: 200 }))
    : new Promise((resolve) => replies.push(resolve)));
  t.after(() => { global.fetch = originalFetch; if (originalReader === undefined) delete global.FileReader; else global.FileReader = originalReader; });
  const component = scanner.createCardScanner();
  component.notify = () => {};
  const crop = new Blob(['crop'], { type: 'image/jpeg' });
  const pending = component.submitPreparedBlob(crop, 'crop.jpg');
  assert.equal(reads[0].blob, crop);
  reads[0].result = 'data:image/jpeg;base64,crop'; reads[0].onload();
  await Promise.resolve();
  assert.equal(component.scanPreviewURL, 'data:image/jpeg;base64,crop');
  component.cancelScan();
  assert.equal(component.scanPreviewURL, '');
  assert.equal(component.lastScanBlob, crop);
  replies[0](new Response('{}')); await pending;
  const next = component.submitPreparedBlob(crop, 'retry.jpg');
  component.cancelScan();
  reads[1].result = 'data:image/jpeg;base64,stale'; reads[1].onload();
  await Promise.resolve();
  assert.equal(component.scanPreviewURL, '');
  replies[1](new Response('{}')); await next;
});

test('local preview replacement preserves current image and ignores cancelled or stale reads', async (t) => {
  const originalReader = global.FileReader;
  const reads = [];
  global.FileReader = class {
    readAsDataURL(blob) { this.blob = blob; reads.push(this); }
  };
  t.after(() => { if (originalReader === undefined) delete global.FileReader; else global.FileReader = originalReader; });
  const complete = (index, value) => { reads[index].result = value; reads[index].onload(); };
  const component = scanner.createCardScanner();
  const current = new Blob(['current'], { type: 'image/jpeg' });
  component.previewBlob = current;
  component.previewURL = 'data:image/jpeg;base64,current';

  const cancelled = component.setPreviewBlob(new Blob(['cancelled']));
  assert.equal(component.previewBlob, current, 'keep the current photo while its replacement is being read');
  component.cancelScan();
  complete(0, 'data:image/jpeg;base64,cancelled');
  assert.equal(await cancelled, false);
  assert.equal(component.previewBlob, current);

  const stale = component.setPreviewBlob(new Blob(['stale']));
  const newest = new Blob(['newest'], { type: 'image/jpeg' });
  const replacement = component.setPreviewBlob(newest);
  complete(2, 'data:image/jpeg;base64,newest');
  assert.equal(await replacement, true);
  complete(1, 'data:image/jpeg;base64,stale');
  assert.equal(await stale, false);
  assert.equal(component.previewBlob, newest);
  assert.equal(component.previewURL, 'data:image/jpeg;base64,newest');

  const cleared = component.setPreviewBlob(new Blob(['cleared']));
  component.clearPreview();
  complete(3, 'data:image/jpeg;base64,cleared');
  assert.equal(await cleared, false);
  assert.equal(component.previewBlob, null);
  assert.equal(component.previewURL, '');
});

test('scanner exposes game-specific languages and repairs stale selections', () => {
  assert.deepEqual(
    scanner.languagesForGame('one_piece').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('yugioh').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('flesh_and_blood').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('digimon').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('grand_archive').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('altered').map(({ value }) => value),
    ['eng', 'fra', 'deu', 'ita', 'spa'],
  );
  assert.deepEqual(
    scanner.languagesForGame('sorcery').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('dragon_ball_super').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('dbs_fusion_world').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('union_arena').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('gundam').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('battlespirits_saga').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('world_of_warcraft').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('fftcg').map(({ value }) => value),
    ['eng', 'deu', 'fra', 'spa', 'ita'],
  );
  assert.deepEqual(
    scanner.languagesForGame('godzilla').map(({ value }) => value),
    ['eng'],
  );
  assert.deepEqual(
    scanner.languagesForGame('universus').map(({ value }) => value),
    ['eng'],
  );
  assert.equal(scanner.gameLabel('flesh_and_blood'), 'Flesh and Blood');
  assert.equal(scanner.gameLabel('digimon'), 'Digimon Card Game');
  assert.equal(scanner.gameLabel('grand_archive'), 'Grand Archive TCG');
  assert.equal(scanner.gameLabel('altered'), 'Altered');
  assert.equal(scanner.gameLabel('sorcery'), 'Sorcery: Contested Realm');
  assert.equal(scanner.gameLabel('dragon_ball_super'), 'Dragon Ball Super');
  assert.equal(scanner.gameLabel('dbs_fusion_world'), 'DBS Fusion World');
  assert.equal(scanner.gameLabel('union_arena'), 'Union Arena');
  assert.equal(scanner.gameLabel('gundam'), 'Gundam Card Game');
  assert.equal(scanner.gameLabel('battlespirits_saga'), 'Battle Spirits Saga');
  assert.equal(scanner.gameLabel('world_of_warcraft'), 'World of Warcraft TCG');
  assert.equal(scanner.gameLabel('fftcg'), 'Final Fantasy TCG');
  assert.equal(scanner.gameLabel('godzilla'), 'Godzilla Card Game');
  assert.equal(scanner.gameLabel('shadowverse_evolve'), 'Shadowverse: Evolve');
  assert.equal(scanner.gameLabel('universus'), 'UniVersus');
  assert.equal(scanner.gameLabel('vanguard'), 'Cardfight!! Vanguard');
  assert.equal(scanner.gameLabel('hololive'), 'hololive OCG');
  assert.equal(scanner.gameLabel('duel_masters'), 'Duel Masters');
  assert.equal(scanner.gameLabel('cookie_run'), 'CookieRun: Braverse');
  assert.equal(scanner.gameLabel('force_of_will'), 'Force of Will');
  assert.equal(scanner.gameLabel('wixoss'), 'WIXOSS');
  assert.equal(scanner.gameLabel('alpha_clash'), 'Alpha Clash');
  assert.equal(scanner.gameLabel('riftbound'), 'Riftbound TCG');
  assert.ok(scanner.languagesForGame('pokemon').some(({ value }) => value === 'kor'));
  assert.ok(scanner.languagesForGame('pokemon').some(({ value }) => value === 'spa'));
  assert.equal(scanner.normalizeLanguage('lorcana', 'jpn'), 'eng');
  assert.equal(scanner.normalizeLanguage('one_piece', 'jpn'), 'eng');
  assert.equal(scanner.normalizeLanguage('magic', 'deu'), 'deu');
  assert.equal(scanner.languagesForGame('unsupported'), scanner.LANGUAGE_OPTIONS.pokemon);
});

test('guide geometry stays finite at perfect and malformed boundaries', () => {
  assert.deepEqual(scanner.centeringMetrics({ left: 0, right: 100, top: 0, bottom: 100 }), {
    lr: '50/50',
    tb: '50/50',
  });
  assert.deepEqual(scanner.sanitizeLines({ left: 90, right: 20, top: 10, bottom: 90 }), {
    left: 10,
    right: 90,
    top: 10,
    bottom: 90,
  });
  assert.deepEqual(scanner.percentCropRect(1000, 800, {
    left: 10,
    right: 90,
    top: 10,
    bottom: 90,
  }), { x: 100, y: 80, width: 800, height: 640 });
});

test('visible cover and contain guides map back to source pixels', () => {
  const lines = { left: 10, right: 90, top: 10, bottom: 90 };
  assert.deepEqual(scanner.renderedCropRect(1600, 900, 300, 400, lines, 'cover'), {
    x: 530,
    y: 90,
    width: 540,
    height: 720,
  });
  assert.deepEqual(scanner.renderedCropRect(1600, 900, 300, 400, lines, 'contain'), {
    x: 160,
    y: 0,
    width: 1280,
    height: 900,
  });
});

test('client image validation accepts supported metadata and rejects unsafe inputs', () => {
  assert.equal(scanner.validateImageMetadata({
    type: 'image/jpeg', size: 1024, width: 1200, height: 1600,
  }), '');
  assert.equal(scanner.validateImageMetadata({
    type: '', name: 'card.WEBP', size: 1024, width: 1200, height: 1600,
  }), '');
  assert.match(scanner.validateImageMetadata({
    type: 'image/gif', name: 'card.gif', size: 1024,
  }), /JPEG, PNG, or WebP/);
  assert.match(scanner.validateImageMetadata({
    type: 'image/png', size: 1024, width: 120, height: 900,
  }), /too small/);
});

test('API-facing text and URLs are normalized safely', () => {
  assert.equal(scanner.friendlyHTTPError(429, ''), 'Too many scans were submitted. Wait a moment and retry.');
  assert.equal(scanner.friendlyHTTPError(401, 'internal auth detail'), 'Your session expired. Sign in again before scanning.');
  assert.equal(scanner.friendlyHTTPError(422, 'No cards are available for the selected TCG'), 'No cards are available for the selected TCG');
  assert.equal(scanner.friendlyHTTPError(503, 'database stack'), 'The scanner is temporarily unavailable. Your image remains available for retry.');
  assert.equal(scanner.safeImageURL('javascript:alert(1)'), '');
  assert.equal(scanner.safeImageURL('/cards/1.png', 'https://rcard.test/vault'), 'https://rcard.test/cards/1.png');
});

test('result selection and full reset clear all transient state', () => {
  const component = scanner.createCardScanner({ csrfToken: 'token' });
  component.applyScanResult({
    detected: 'Card',
    id: 'set-1',
    confidence: 250,
    needs_review: true,
    image_url: 'data:text/html,bad',
    top_matches: [{ id: 'set-2', name: 'Printing', confidence: 82 }],
  });
  assert.equal(component.confidence, 100);
  assert.equal(component.detectedImage, '');
  assert.equal(component.topMatches.length, 1);

  component.lastScanBlob = {};
  component.lines = { left: 0, right: 100, top: 0, bottom: 100 };
  component.resetAll();
  assert.equal(component.detectedID, '');
  assert.equal(component.lastScanBlob, null);
  assert.deepEqual(component.metrics, { lr: '50/50', tb: '50/50' });
});

test('cancel invalidates active work and leaves the prepared crop retryable', () => {
  const component = scanner.createCardScanner();
  let aborted = false;
  let notification = '';
  component.notify = (message) => { notification = message; };
  component.scanning = true;
  component.lastScanBlob = {};
  component.abortController = { abort: () => { aborted = true; } };

  component.cancelScan();

  assert.equal(aborted, true);
  assert.equal(component.scanning, false);
  assert.equal(component.abortController, null);
  assert.equal(component.lastScanBlob !== null, true);
  assert.match(notification, /prepared image is still available/i);
});

test('full-screen progress exposes stages, elapsed time, and long-running reassurance', () => {
  const component = scanner.createCardScanner();

  component.setScanning(true);
  component.setStatus('Uploading the crop and running detection…', 2);
  component.scanElapsedSeconds = 16;

  assert.equal(component.scanning, true);
  assert.equal(component.scanProgressPercent, 45);
  assert.equal(component.scanElapsedLabel, '0:16');
  assert.match(component.scanProgressDetail, /Still processing/);

  component.setStatus('Validating the match…', 4);
  assert.equal(component.scanProgressPercent, 90);
  assert.match(component.scanProgressDetail, /Validating/);
  component.setScanning(false);
  assert.equal(component.scanTimer, null);
});

test('one submission pipeline sends the selected TCG and language', async () => {
  const originalFetch = global.fetch;
  let request;
  const priceRequests = [];
  global.fetch = async (url, options) => {
    if (String(url).startsWith('/api/cards/price')) {
      priceRequests.push(String(url));
      return new Response(JSON.stringify({ price: 7.5, currency: 'EUR' }), {
        status: 200, headers: { 'Content-Type': 'application/json' },
      });
    }
    request = { url, options };
    return new Response(JSON.stringify({
      detected: 'Nami',
      id: 'op01-016',
      confidence: 91,
      image_url: 'https://cards.example/nami.jpg',
    }), { status: 200, headers: { 'Content-Type': 'application/json' } });
  };

  try {
    const component = scanner.createCardScanner({ csrfToken: 'csrf' });
    component.game = 'pokemon';
    component.lang = 'jpn';
    component.notify = () => {};
    const crop = new Blob(['jpeg'], { type: 'image/jpeg' });

    await component.submitPreparedBlob(crop, 'crop.jpg');
    await new Promise((resolve) => setImmediate(resolve));

    assert.equal(request.url, '/api/scan');
    assert.equal(request.options.headers['X-CSRF-Token'], 'csrf');
    assert.equal(request.options.body.get('game'), 'pokemon');
    assert.equal(request.options.body.get('lang'), 'jpn');
    assert.equal(request.options.body.get('card_image').name, 'crop.jpg');
    assert.equal(component.detectedID, 'op01-016');
    assert.equal(component.lastScanBlob, crop);
    assert.equal(component.scanning, false);
    assert.equal(priceRequests.length, 1);
    assert.match(priceRequests[0], /id=op01-016/);
    assert.equal(component.detectedPrice, 7.5);
    assert.equal(component.priceLoading, false);
  } finally {
    global.fetch = originalFetch;
  }
});

test('a scan without a stored price loads it on demand and caches the result', async () => {
  const originalFetch = global.fetch;
  let priceCalls = 0;
  global.fetch = async (url) => {
    if (String(url).startsWith('/api/cards/price')) {
      priceCalls += 1;
      return new Response(JSON.stringify({ price: 12.25, currency: 'EUR' }), {
        status: 200, headers: { 'Content-Type': 'application/json' },
      });
    }
    return new Response(JSON.stringify({ detected: 'Card', id: 'card-9', price: 0 }), {
      status: 200, headers: { 'Content-Type': 'application/json' },
    });
  };

  try {
    const component = scanner.createCardScanner({ csrfToken: 'csrf' });
    component.notify = () => {};
    component.applyScanResult({ detected: 'Card', id: 'card-9', price: 0 });
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(component.detectedPrice, 12.25);
    assert.equal(priceCalls, 1);

    component.applyScanResult({ detected: 'Card', id: 'card-9', price: 0 });
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(component.detectedPrice, 12.25);
    assert.equal(priceCalls, 1, 'the client cache must absorb the repeat lookup');
  } finally {
    global.fetch = originalFetch;
  }
});

test('an unavailable price falls back to the marker without breaking the scan result', async () => {
  const originalFetch = global.fetch;
  global.fetch = async () => new Response(JSON.stringify({ price: 0, unavailable: true }), {
    status: 200, headers: { 'Content-Type': 'application/json' },
  });

  try {
    const component = scanner.createCardScanner({ csrfToken: 'csrf' });
    component.notify = () => {};
    component.applyScanResult({ detected: 'Card', id: 'card-missing', price: 0 });
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(component.detectedPrice, 0);
    assert.equal(component.priceUnavailable, true);
    assert.equal(component.detectedID, 'card-missing');
  } finally {
    global.fetch = originalFetch;
  }
});

test('a late cancelled scan response cannot replace a newer printing selection', async () => {
  const originalFetch = global.fetch;
  let complete;
  global.fetch = (url) => (String(url).startsWith('/api/cards/price')
    ? Promise.resolve(new Response(JSON.stringify({ price: 0 }), { status: 200 }))
    : new Promise((resolve) => { complete = resolve; }));
  try {
    const component = scanner.createCardScanner();
    component.notify = () => {};
    const pending = component.submitPreparedBlob(new Blob(['jpeg']), 'card.jpg');
    component.cancelScan();
    component.applyScanResult({ detected: 'New selection', id: 'new-printing', needs_review: true });
    complete(new Response(JSON.stringify({ detected: 'Old result', id: 'old-printing' }), { status: 200 }));
    await pending;
    assert.equal(component.detectedID, 'new-printing');
    assert.equal(component.matchConfirmed, false);
  } finally {
    global.fetch = originalFetch;
  }
});

test('an uncertain printing must be inspected and explicitly confirmed before saving', async () => {
  const component = scanner.createCardScanner();
  component.notify = () => {};
  component.applyScanResult({
    detected: 'Pikachu', id: 'base-58', needs_review: true,
    set: 'Base Set', collector_number: '58', language: 'en',
    top_matches: [{ id: 'jungle-60', name: 'Pikachu', set: 'Jungle', collector_number: '60', language: 'de' }],
  });
  assert.equal(component.detectedSet, 'Base Set');
  component.selectMatch(component.topMatches[0]);
  assert.equal(component.detectedSet, 'Jungle');
  assert.equal(component.detectedNumber, '60');
  assert.equal(component.detectedLanguage, 'de');
  assert.equal(component.matchConfirmed, false);
  await component.addToCollection();
  assert.equal(component.adding, false);
  component.confirmMatch();
  assert.equal(component.matchConfirmed, true);
  component.reviewMatches();
  assert.equal(component.matchConfirmed, false);
  component.resetResult();
  assert.equal(component.detectedSet, '');
  assert.equal(component.detectedNumber, '');
  assert.equal(component.detectedLanguage, '');
});

test('the scanned photo token is sent along when the card is saved', async () => {
  const originalFetch = global.fetch;
  let request;
  global.fetch = async (url, options) => {
    request = { url, options };
    return new Response(JSON.stringify({ success: true }), { status: 200, headers: { 'Content-Type': 'application/json' } });
  };
  try {
    const component = scanner.createCardScanner({ csrfToken: 'test-csrf' });
    component.notify = () => {};
    component.applyScanResult({
      detected: 'Celebi V',
      id: 'swsh1-1',
      price: 2.55,
      scan_id: 'a1b2c3d4e5f6',
      set: 'Sword & Shield',
      collector_number: '1',
      language: 'en',
    });
    assert.equal(component.scanID, 'a1b2c3d4e5f6');
    component.confirmMatch();
    await component.addToCollection();
    assert.equal(request.options.body.get('scan_id'), 'a1b2c3d4e5f6');
    assert.equal(request.options.body.get('card_id'), 'swsh1-1');

    // A new scan must not reuse the previous photo token.
    component.resetResult();
    assert.equal(component.scanID, '');
  } finally {
    global.fetch = originalFetch;
  }
});

test('an uncataloged printing can be confirmed and added with synthetic card details', async () => {
  const originalFetch = global.fetch;
  let request;
  global.fetch = async (url, options) => {
    request = { url, options };
    return new Response(JSON.stringify({ success: true }), { status: 200, headers: { 'Content-Type': 'application/json' } });
  };
  try {
    const component = scanner.createCardScanner({ csrfToken: 'test-csrf' });
    component.game = 'pokemon';
    component.notify = () => {};
    component.applyScanResult({
      detected: 'ピジョットex',
      id: '',
      needs_review: true,
      set: 'Shiny Treasure ex',
      collector_number: '129/190',
      language: 'jpn',
    });
    assert.equal(component.detectedCard, 'ピジョットex');
    assert.equal(component.matchConfirmed, false);
    await component.addToCollection();
    assert.equal(component.added, false);
    assert.equal(request, undefined);

    component.confirmMatch();
    assert.equal(component.matchConfirmed, true);

    await component.addToCollection();
    assert.equal(component.added, true);
    assert.equal(request.url, '/portfolio/add');
    assert.equal(request.options.headers['X-CSRF-Token'], 'test-csrf');
    assert.equal(request.options.body.get('card_name'), 'ピジョットex');
    assert.equal(request.options.body.get('set_name'), 'Shiny Treasure ex');
    assert.equal(request.options.body.get('collector_number'), '129/190');
    assert.equal(request.options.body.get('language'), 'jpn');
    assert.equal(request.options.body.get('game'), 'pokemon');
  } finally {
    global.fetch = originalFetch;
  }
});

test('missing catalog preserves the selected language and crop without an automatic retry', async () => {
  const originalFetch = global.fetch;
  const requests = [];
  global.fetch = async (url, options) => {
    requests.push({ url, options });
    if (requests.length === 1) {
      return new Response('No cards are available for the selected TCG and language\n', { status: 422 });
    }
    return new Response(JSON.stringify({
      detected: 'Pikachu',
      id: 'sv1-025',
      confidence: 94,
    }), { status: 200, headers: { 'Content-Type': 'application/json' } });
  };

  try {
    const component = scanner.createCardScanner({ csrfToken: 'csrf' });
    component.game = 'pokemon';
    component.lang = 'deu';
    component.notify = () => {};
    const crop = new Blob(['jpeg'], { type: 'image/jpeg' });

    await component.submitPreparedBlob(crop, 'crop.jpg');

    assert.equal(requests.length, 1);
    assert.equal(requests[0].options.body.get('lang'), 'deu');
    assert.equal(component.lang, 'deu');
    assert.equal(component.detectedID, '');
    assert.match(component.scanError, /catalog.*language.*sync/i);
    assert.equal(component.lastScanBlob, crop);
    assert.equal(component.scanning, false);
  } finally {
    global.fetch = originalFetch;
  }
});

test('a zero-match scan reports an error instead of promising printings', async () => {
  const originalFetch = global.fetch;
  global.fetch = async () => new Response(JSON.stringify({
    detected: '', id: '', status: 'no_match', needs_review: true, top_matches: [],
  }), { status: 200, headers: { 'Content-Type': 'application/json' } });
  try {
    const component = scanner.createCardScanner({ csrfToken: 'csrf' });
    component.notify = () => {};
    await component.submitPreparedBlob(new Blob(['jpeg'], { type: 'image/jpeg' }), 'crop.jpg');
    assert.equal(component.detectedID, '');
    assert.match(component.scanError, /No confident match/);
  } finally {
    global.fetch = originalFetch;
  }
});

test('a language conflict names the printed language and clears the guess', async () => {
  const originalFetch = global.fetch;
  global.fetch = async () => new Response(JSON.stringify({
    detected: 'ピカチュウ',
    id: 'card-wrong-scope',
    status: 'language_conflict',
    needs_review: true,
    conflict: { field: 'language', selected: 'eng', detected: 'jpn' },
  }), { status: 200, headers: { 'Content-Type': 'application/json' } });
  try {
    const component = scanner.createCardScanner({ csrfToken: 'csrf' });
    component.notify = () => {};
    component.game = 'pokemon';
    component.lang = 'eng';
    await component.submitPreparedBlob(new Blob(['jpeg'], { type: 'image/jpeg' }), 'crop.jpg');
    assert.equal(component.detectedID, '', 'a conflict must not keep the wrong-scope card');
    assert.equal(component.detectedCard, '');
    assert.match(component.scanError, /printed in Japanese/);
  } finally {
    global.fetch = originalFetch;
  }
});

test('changing game or language clears the previously detected card', () => {
  const originalFetch = global.fetch;
  global.fetch = async () => new Response(JSON.stringify({ price: 0, unavailable: true }), {
    status: 200, headers: { 'Content-Type': 'application/json' },
  });
  try {
    const component = scanner.createCardScanner();
    component.notify = () => {};
    component.applyScanResult({ detected: 'Card', id: 'card-1' });
    assert.equal(component.detectedID, 'card-1');
    component.setGame('magic');
    assert.equal(component.detectedID, '');
    component.applyScanResult({ detected: 'Card', id: 'card-1' });
    component.setLanguage('jpn');
    assert.equal(component.detectedID, '');
  } finally {
    global.fetch = originalFetch;
  }
});

test('destroy stops the scanner without a missing device reader', () => {
  const component = scanner.createCardScanner();
  component.scanning = true;
  assert.doesNotThrow(() => component.destroy());
  assert.equal(component.scanning, false);
});

test('applyScanResult preserves variant and rarity on top matches', () => {
  const originalFetch = global.fetch;
  global.fetch = async () => new Response(JSON.stringify({ price: 1 }), { status: 200 });
  try {
    const component = scanner.createCardScanner();
    component.notify = () => {};
    component.applyScanResult({
      detected: 'Charizard',
      id: 'sv1-1',
      price: 10,
      top_matches: [
        { id: 'sv1-1a', name: 'Charizard', variant: 'Reverse Holofoil', rarity: 'Rare', confidence: 90 },
      ],
    });
    assert.equal(component.topMatches[0].variant, 'Reverse Holofoil');
    assert.equal(component.topMatches[0].rarity, 'Rare');
  } finally {
    global.fetch = originalFetch;
  }
});

test('startCamera stops stale streams resolved after destroy or a newer request', async (t) => {
  const originalMedia = global.navigator?.mediaDevices;
  const resolvers = [];
  let stopped = 0;
  const mediaDevices = {
    getUserMedia: () => new Promise((resolve) => resolvers.push(resolve)),
    enumerateDevices: async () => [],
  };
  Object.defineProperty(global, 'navigator', {
    value: { mediaDevices },
    configurable: true,
    writable: true,
  });
  t.after(() => {
    if (originalMedia === undefined) delete global.navigator;
    else Object.defineProperty(global, 'navigator', { value: { mediaDevices: originalMedia }, configurable: true, writable: true });
  });

  const component = scanner.createCardScanner();
  const makeStream = () => ({ getTracks: () => [{ stop: () => { stopped += 1; } }], getVideoTracks: () => [] });

  const first = component.startCamera();
  const second = component.startCamera();
  resolvers[0](makeStream());
  await first;
  assert.equal(stopped, 1, 'superseded stream must be stopped');

  component.destroy();
  resolvers[1](makeStream());
  await second;
  assert.equal(stopped, 2, 'stream resolved after destroy must be stopped');
});
