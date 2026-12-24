(function registerRcardScanner(root, factory) {
  const api = factory();

  if (typeof module === 'object' && module.exports) {
    module.exports = api;
  }

  root.RcardScanner = api;

  if (root.document) {
    root.document.addEventListener('alpine:init', () => {
      root.Alpine.data('cardScanner', (config = {}) => api.createCardScanner(config));
    });
  }
}(typeof globalThis !== 'undefined' ? globalThis : window, () => {
  'use strict';

  const AUTO_LANGUAGE = 'eng+jpn+deu+fra+chi_sim+chi_tra+kor+spa';
  const DEFAULT_LINES = Object.freeze({ left: 10, right: 90, top: 10, bottom: 90 });
  const MAX_FILE_BYTES = 15 * 1024 * 1024;
  const MAX_SOURCE_DIMENSION = 12000;
  const MIN_SOURCE_DIMENSION = 180;
  const MAX_OUTPUT_DIMENSION = 2200;
  // A portrait card only fills a fraction of a landscape camera frame, so ask
  // for more than 1080p: the printed kana and collector number stay readable.
  const VIDEO_CONSTRAINTS = Object.freeze({ width: { ideal: 2560 }, height: { ideal: 1440 } });
  const SCAN_PROGRESS_STEPS = 5;
  const NO_CARDS_FOR_LANGUAGE = 'No cards are available for the selected TCG and language';
  const ALLOWED_IMAGE_TYPES = new Set(['image/jpeg', 'image/png', 'image/webp']);

  const LANGUAGE_METADATA = Object.freeze({
    eng: Object.freeze({ flag: '🇺🇸', code: 'EN' }),
    jpn: Object.freeze({ flag: '🇯🇵', code: 'JP' }),
    deu: Object.freeze({ flag: '🇩🇪', code: 'DE' }),
    fra: Object.freeze({ flag: '🇫🇷', code: 'FR' }),
    spa: Object.freeze({ flag: '🇪🇸', code: 'ES' }),
    ita: Object.freeze({ flag: '🇮🇹', code: 'IT' }),
    chi_sim: Object.freeze({ flag: '🇨🇳', code: '简' }),
    chi_tra: Object.freeze({ flag: '🇹🇼', code: '繁' }),
    kor: Object.freeze({ flag: '🇰🇷', code: 'KO' }),
    [AUTO_LANGUAGE]: Object.freeze({ flag: '🌐', code: 'AUTO' }),
  });

  const LANGUAGE_OPTIONS = Object.freeze({
    pokemon: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
      { value: 'jpn', label: 'Japanese', flag: '🇯🇵', code: 'JP' },
      { value: 'deu', label: 'German', flag: '🇩🇪', code: 'DE' },
      { value: 'fra', label: 'French', flag: '🇫🇷', code: 'FR' },
      { value: 'spa', label: 'Spanish', flag: '🇪🇸', code: 'ES' },
      { value: 'chi_sim', label: 'Chinese (Simplified)', flag: '🇨🇳', code: '简' },
      { value: 'chi_tra', label: 'Chinese (Traditional)', flag: '🇹🇼', code: '繁' },
      { value: 'kor', label: 'Korean', flag: '🇰🇷', code: 'KO' },
      { value: AUTO_LANGUAGE, label: 'Auto detect', flag: '🌐', code: 'AUTO' },
    ]),
    magic: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
      { value: 'jpn', label: 'Japanese', flag: '🇯🇵', code: 'JP' },
      { value: 'deu', label: 'German', flag: '🇩🇪', code: 'DE' },
      { value: 'fra', label: 'French', flag: '🇫🇷', code: 'FR' },
      { value: 'spa', label: 'Spanish', flag: '🇪🇸', code: 'ES' },
      { value: 'chi_sim', label: 'Chinese (Simplified)', flag: '🇨🇳', code: '简' },
      { value: 'chi_tra', label: 'Chinese (Traditional)', flag: '🇹🇼', code: '繁' },
      { value: 'kor', label: 'Korean', flag: '🇰🇷', code: 'KO' },
      { value: AUTO_LANGUAGE, label: 'Auto detect', flag: '🌐', code: 'AUTO' },
    ]),
    lorcana: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
      { value: 'deu', label: 'German', flag: '🇩🇪', code: 'DE' },
      { value: 'fra', label: 'French', flag: '🇫🇷', code: 'FR' },
      { value: AUTO_LANGUAGE, label: 'Auto detect', flag: '🌐', code: 'AUTO' },
    ]),
    one_piece: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    weiss_schwarz: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    yugioh: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    star_wars_unlimited: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    flesh_and_blood: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    digimon: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    grand_archive: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    altered: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
      { value: 'fra', label: 'French', flag: '🇫🇷', code: 'FR' },
      { value: 'deu', label: 'German', flag: '🇩🇪', code: 'DE' },
      { value: 'ita', label: 'Italian', flag: '🇮🇹', code: 'IT' },
      { value: 'spa', label: 'Spanish', flag: '🇪🇸', code: 'ES' },
    ]),
    sorcery: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    dragon_ball_super: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    dbs_fusion_world: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    union_arena: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    gundam: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    battlespirits_saga: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    world_of_warcraft: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    fftcg: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
      { value: 'deu', label: 'German', flag: '🇩🇪', code: 'DE' },
      { value: 'fra', label: 'French', flag: '🇫🇷', code: 'FR' },
      { value: 'spa', label: 'Spanish', flag: '🇪🇸', code: 'ES' },
      { value: 'ita', label: 'Italian', flag: '🇮🇹', code: 'IT' },
    ]),
    godzilla: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    shadowverse_evolve: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    universus: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    vanguard: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    hololive: Object.freeze([
      { value: 'jpn', label: 'Japanese', flag: '🇯🇵', code: 'JP' },
    ]),
    duel_masters: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    cookie_run: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    force_of_will: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    wixoss: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    alpha_clash: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
    riftbound: Object.freeze([
      { value: 'eng', label: 'English', flag: '🇺🇸', code: 'EN' },
    ]),
  });

  const GAMES = Object.freeze([
    { id: 'pokemon', label: 'Pokémon' },
    { id: 'magic', label: 'Magic: The Gathering' },
    { id: 'one_piece', label: 'One Piece' },
    { id: 'lorcana', label: 'Disney Lorcana' },
    { id: 'weiss_schwarz', label: 'Weiss Schwarz' },
    { id: 'yugioh', label: 'Yu-Gi-Oh!' },
    { id: 'star_wars_unlimited', label: 'Star Wars: Unlimited' },
    { id: 'flesh_and_blood', label: 'Flesh and Blood' },
    { id: 'digimon', label: 'Digimon Card Game' },
    { id: 'grand_archive', label: 'Grand Archive TCG' },
    { id: 'altered', label: 'Altered' },
    { id: 'sorcery', label: 'Sorcery: Contested Realm' },
    { id: 'dragon_ball_super', label: 'Dragon Ball Super' },
    { id: 'dbs_fusion_world', label: 'DBS Fusion World' },
    { id: 'union_arena', label: 'Union Arena' },
    { id: 'gundam', label: 'Gundam Card Game' },
    { id: 'battlespirits_saga', label: 'Battle Spirits Saga' },
    { id: 'world_of_warcraft', label: 'World of Warcraft TCG' },
    { id: 'fftcg', label: 'Final Fantasy TCG' },
    { id: 'godzilla', label: 'Godzilla Card Game' },
    { id: 'shadowverse_evolve', label: 'Shadowverse: Evolve' },
    { id: 'universus', label: 'UniVersus' },
    { id: 'vanguard', label: 'Cardfight!! Vanguard' },
    { id: 'hololive', label: 'hololive OCG' },
    { id: 'duel_masters', label: 'Duel Masters' },
    { id: 'cookie_run', label: 'CookieRun: Braverse' },
    { id: 'force_of_will', label: 'Force of Will' },
    { id: 'wixoss', label: 'WIXOSS' },
    { id: 'alpha_clash', label: 'Alpha Clash' },
    { id: 'riftbound', label: 'Riftbound TCG' },
  ]);
  const GAME_LABELS = Object.freeze(Object.fromEntries(GAMES.map((g) => [g.id, g.label])));

  const STORAGE_KEYS = Object.freeze({
    game: 'pokget_scan_game',
    language: 'pokget_scan_lang',
    camera: 'pokget_scan_camera',
  });

  function cloneDefaultLines() {
    return { ...DEFAULT_LINES };
  }

  function clamp(value, minimum, maximum) {
    return Math.max(minimum, Math.min(value, maximum));
  }

  function languagesForGame(game) {
    return LANGUAGE_OPTIONS[game] || LANGUAGE_OPTIONS.pokemon;
  }

  function normalizeLanguage(game, language) {
    const options = languagesForGame(game);
    return options.some((option) => option.value === language) ? language : options[0].value;
  }

  function sanitizeLines(value) {
    if (!value || typeof value !== 'object') return cloneDefaultLines();

    const lines = {
      left: clamp(Number(value.left), 0, 95),
      right: clamp(Number(value.right), 5, 100),
      top: clamp(Number(value.top), 0, 95),
      bottom: clamp(Number(value.bottom), 5, 100),
    };

    if (!Object.values(lines).every(Number.isFinite)
      || lines.right - lines.left < 5
      || lines.bottom - lines.top < 5) {
      return cloneDefaultLines();
    }

    return lines;
  }

  function centeringMetrics(linesValue) {
    const lines = sanitizeLines(linesValue);
    const horizontalTotal = lines.left + (100 - lines.right);
    const verticalTotal = lines.top + (100 - lines.bottom);
    const left = horizontalTotal > 0 ? Math.round((lines.left / horizontalTotal) * 100) : 50;
    const top = verticalTotal > 0 ? Math.round((lines.top / verticalTotal) * 100) : 50;

    return {
      lr: `${left}/${100 - left}`,
      tb: `${top}/${100 - top}`,
    };
  }

  function percentCropRect(width, height, linesValue) {
    const lines = sanitizeLines(linesValue);
    const x = Math.round(width * lines.left / 100);
    const y = Math.round(height * lines.top / 100);
    const right = Math.round(width * lines.right / 100);
    const bottom = Math.round(height * lines.bottom / 100);

    return {
      x: clamp(x, 0, Math.max(0, width - 1)),
      y: clamp(y, 0, Math.max(0, height - 1)),
      width: Math.max(1, right - x),
      height: Math.max(1, bottom - y),
    };
  }

  function renderedCropRect(sourceWidth, sourceHeight, containerWidth, containerHeight, linesValue, objectFit) {
    if (![sourceWidth, sourceHeight, containerWidth, containerHeight].every((value) => Number(value) > 0)) {
      throw new Error('Image dimensions are unavailable.');
    }

    const fit = objectFit === 'contain' ? 'contain' : 'cover';
    const scale = fit === 'contain'
      ? Math.min(containerWidth / sourceWidth, containerHeight / sourceHeight)
      : Math.max(containerWidth / sourceWidth, containerHeight / sourceHeight);
    const renderedWidth = sourceWidth * scale;
    const renderedHeight = sourceHeight * scale;
    const offsetX = (containerWidth - renderedWidth) / 2;
    const offsetY = (containerHeight - renderedHeight) / 2;
    const guide = percentCropRect(containerWidth, containerHeight, linesValue);
    const x = clamp((guide.x - offsetX) / scale, 0, sourceWidth - 1);
    const y = clamp((guide.y - offsetY) / scale, 0, sourceHeight - 1);
    const right = clamp((guide.x + guide.width - offsetX) / scale, x + 1, sourceWidth);
    const bottom = clamp((guide.y + guide.height - offsetY) / scale, y + 1, sourceHeight);

    return {
      x: Math.round(x),
      y: Math.round(y),
      width: Math.max(1, Math.round(right - x)),
      height: Math.max(1, Math.round(bottom - y)),
    };
  }

  function validateImageMetadata({ type, name, size, width, height }) {
    const normalizedType = String(type || '').toLowerCase();
    const extension = String(name || '').toLowerCase().match(/\.([a-z0-9]+)$/)?.[1] || '';
    const inferredType = ({ jpg: 'image/jpeg', jpeg: 'image/jpeg', png: 'image/png', webp: 'image/webp' })[extension];
    const effectiveType = normalizedType || inferredType;
    if (!ALLOWED_IMAGE_TYPES.has(effectiveType)) {
      return 'Choose a JPEG, PNG, or WebP card image.';
    }
    if (!Number.isFinite(size) || size <= 0) return 'The selected image is empty.';
    if (size > MAX_FILE_BYTES) return 'The selected image is larger than 15 MB.';
    if (width !== undefined && height !== undefined) {
      if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
        return 'The selected image could not be decoded.';
      }
      if (Math.min(width, height) < MIN_SOURCE_DIMENSION) {
        return 'The selected image is too small. Use an image at least 180 pixels on each side.';
      }
      if (Math.max(width, height) > MAX_SOURCE_DIMENSION) {
        return 'The selected image dimensions are too large.';
      }
    }
    return '';
  }

  function friendlyHTTPError(status, body) {
    const safeBody = String(body || '').replace(/\s+/g, ' ').trim().slice(0, 180);
    if (status === 422 && safeBody === NO_CARDS_FOR_LANGUAGE) {
      return 'The catalog has no cards for this game and language. Ask the administrator to sync this language, then retry your saved image.';
    }
    const known = {
      400: 'The image or scan options were not accepted.',
      401: 'Your session expired. Sign in again before scanning.',
      403: 'The scan was blocked. Refresh the page and try again.',
      404: 'The scanner endpoint is unavailable.',
      408: 'The scan timed out. Your image remains available for retry.',
      504: 'The scan timed out. Your image remains available for retry.',
      413: 'The prepared image is still too large.',
      415: 'That image format is not supported.',
      422: 'The card could not be read from this image.',
      429: 'Too many scans were submitted. Wait a moment and retry.',
    };
    if ([400, 408, 409, 422].includes(status) && safeBody && !safeBody.startsWith('<')) {
      return safeBody;
    }
    if (known[status]) return known[status];
    if (status >= 500) return 'The scanner is temporarily unavailable. Your image remains available for retry.';
    return safeBody || `The scan failed with status ${status}.`;
  }

  function safeImageURL(value, baseURL) {
    if (!value) return '';
    try {
      const base = baseURL || (typeof location !== 'undefined' ? location.href : 'https://rcard.invalid/');
      const parsed = new URL(String(value), base);
      if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') return '';
      return parsed.href;
    } catch {
      return '';
    }
  }

  function storageGet(key) {
    try {
      return localStorage.getItem(key) || '';
    } catch {
      return '';
    }
  }

  function storageSet(key, value) {
    try {
      localStorage.setItem(key, value);
    } catch {
      // Storage can be unavailable in private browsing or hardened contexts.
    }
  }

  function stopStream(stream) {
    if (!stream || typeof stream.getTracks !== 'function') return;
    stream.getTracks().forEach((track) => track.stop());
  }

  function canvasBlob(canvas, type = 'image/jpeg', quality = 0.9) {
    return new Promise((resolve, reject) => {
      canvas.toBlob((blob) => {
        if (blob) resolve(blob);
        else reject(new Error('The browser could not prepare the image.'));
      }, type, quality);
    });
  }

  async function renderCrop(source, crop, rotation = 0) {
    const scale = Math.min(1, MAX_OUTPUT_DIMENSION / Math.max(crop.width, crop.height));
    const outputWidth = Math.max(1, Math.round(crop.width * scale));
    const outputHeight = Math.max(1, Math.round(crop.height * scale));
    const normalizedRotation = ((Number(rotation) % 360) + 360) % 360;
    const swapDimensions = normalizedRotation === 90 || normalizedRotation === 270;
    const canvas = document.createElement('canvas');
    canvas.width = swapDimensions ? outputHeight : outputWidth;
    canvas.height = swapDimensions ? outputWidth : outputHeight;
    const context = canvas.getContext('2d', { alpha: false });
    if (!context) throw new Error('Canvas rendering is unavailable.');

    context.fillStyle = '#111111';
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.translate(canvas.width / 2, canvas.height / 2);
    context.rotate(normalizedRotation * Math.PI / 180);
    context.drawImage(
      source,
      crop.x,
      crop.y,
      crop.width,
      crop.height,
      -outputWidth / 2,
      -outputHeight / 2,
      outputWidth,
      outputHeight,
    );

    return canvasBlob(canvas);
  }

  function imageDataURL(blob) {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result));
      reader.onerror = () => reject(reader.error || new Error('The local preview could not be read.'));
      reader.readAsDataURL(blob);
    });
  }

  async function decodeImage(file) {
    if (typeof createImageBitmap === 'function') {
      const bitmap = await createImageBitmap(file);
      return {
        source: bitmap,
        width: bitmap.width,
        height: bitmap.height,
        close: () => bitmap.close(),
      };
    }

    const image = new Image();
    image.decoding = 'async';
    image.src = await imageDataURL(file);
    await image.decode();
    return {
      source: image,
      width: image.naturalWidth,
      height: image.naturalHeight,
      close: () => { image.src = ''; },
    };
  }

  function createCardScanner(config = {}) {
    return {
      scanning: false,
      scanStatus: '',
      scanPreviewURL: '',
      scanStep: 0,
      scanError: '',
      scanStartedAt: 0,
      scanElapsedSeconds: 0,
      scanTimer: null,
      scanReturnFocus: null,
      lines: cloneDefaultLines(),
      metrics: centeringMetrics(DEFAULT_LINES),
      dragging: null,
      result: '',
      detectedCard: '',
      detectedID: '',
      // Token of the photo the scan endpoint staged; the server attaches that
      // photo to the collection card when the collector saves it.
      scanID: '',
      detectedPrice: '',
      priceLoading: false,
      priceUnavailable: false,
      priceCache: {},
      detectedImage: '',
      confidence: 0,
      needsReview: false,
      matchConfirmed: false,
      detectedSet: '',
      detectedNumber: '',
      detectedLanguage: '',
      topMatches: [],
      adding: false,
      added: false,
      lang: 'eng',
      game: 'pokemon',
      cameraError: '',
      cameras: [],
      currentCamera: '',
      activeStream: null,
      torchAvailable: false,
      torchOn: false,
      abortController: null,
      operationID: 0,
      requestID: 0,
      pendingFile: null,
      previewBlob: null,
      previewURL: '',
      previewGeneration: 0,
      previewRotation: 0,
      lastScanBlob: null,
      lastScanName: '',
      csrfToken: String(config.csrfToken || ''),
      showLangPopover: false,
      showGamePopover: false,
      games: GAMES,
      destroyed: false,
      cameraEpoch: 0,

      currentLangFlag(l) {
        return (LANGUAGE_METADATA[l] || LANGUAGE_METADATA[this.lang])?.flag || '🌐';
      },

      currentLangCode(l) {
        return (LANGUAGE_METADATA[l] || LANGUAGE_METADATA[this.lang])?.code || 'AUTO';
      },

      gameDisplayName(g) {
        const labels = {
          pokemon: 'Pokémon',
          magic: 'Magic: The Gathering',
          one_piece: 'One Piece',
          lorcana: 'Disney Lorcana',
          weiss_schwarz: 'Weiss Schwarz',
          yugioh: 'Yu-Gi-Oh!',
          star_wars_unlimited: 'Star Wars: Unlimited',
          flesh_and_blood: 'Flesh and Blood',
          digimon: 'Digimon Card Game',
          grand_archive: 'Grand Archive TCG',
          altered: 'Altered',
          sorcery: 'Sorcery: Contested Realm',
          dragon_ball_super: 'Dragon Ball Super',
          dbs_fusion_world: 'DBS Fusion World',
          union_arena: 'Union Arena',
          gundam: 'Gundam Card Game',
          battlespirits_saga: 'Battle Spirits Saga',
          world_of_warcraft: 'World of Warcraft TCG',
          fftcg: 'Final Fantasy TCG',
          godzilla: 'Godzilla Card Game',
          shadowverse_evolve: 'Shadowverse: Evolve',
          universus: 'UniVersus',
          vanguard: 'Cardfight!! Vanguard',
          hololive: 'hololive OCG',
          duel_masters: 'Duel Masters',
          cookie_run: 'CookieRun: Braverse',
          force_of_will: 'Force of Will',
          wixoss: 'WIXOSS',
          alpha_clash: 'Alpha Clash',
          riftbound: 'Riftbound TCG',
        };
        return labels[g || this.game] || 'Pokémon';
      },

      gameLabel(g) {
        return this.gameDisplayName(g);
      },

      setLanguage(val) {
        const next = normalizeLanguage(this.game, val);
        if (next !== this.lang) {
          if (this.scanning) this.cancelScan('reset');
          this.resetResult();
        }
        this.lang = next;
        this.showLangPopover = false;
      },

      setGame(val) {
        if (val !== this.game) {
          if (this.scanning) this.cancelScan('reset');
          this.resetResult();
        }
        this.game = val;
        this.showGamePopover = false;
      },

      deviceChangeHandler: null,

      get availableLanguages() {
        return languagesForGame(this.game);
      },

      get scanProgressPercent() {
        return [0, 12, 45, 75, 90, 100][clamp(Math.round(this.scanStep), 0, SCAN_PROGRESS_STEPS)];
      },

      get scanElapsedLabel() {
        const seconds = Math.max(0, Math.floor(this.scanElapsedSeconds));
        const minutes = Math.floor(seconds / 60);
        return `${minutes}:${String(seconds % 60).padStart(2, '0')}`;
      },

      get scanProgressDetail() {
        // Device OCR is not offered, so its state is never surfaced: the phone
        // only ever shows what the server detection is doing.
        if (this.scanStep <= 1) return 'Preparing the image on this device.';
        if (this.scanStep === 2 && this.scanElapsedSeconds < 15) {
          return 'Uploading securely, then reading the card artwork, name and collector number.';
        }
        if (this.scanStep === 2) {
          return 'Still processing. Keep this page open while the card is checked. You can cancel at any time.';
        }
        if (this.scanStep === 3) return 'The server replied. Checking the response now.';
        if (this.scanStep === 4) return 'Validating the best printing and confidence.';
        if (this.scanStep >= 5) return 'Match ready.';
        return 'Starting the scanner.';
      },

      init() {
        const storedGame = storageGet(STORAGE_KEYS.game);
        this.game = LANGUAGE_OPTIONS[storedGame]
          ? storedGame
          : 'pokemon';
        this.lang = normalizeLanguage(this.game, storageGet(STORAGE_KEYS.language) || 'eng');
        this.currentCamera = storageGet(STORAGE_KEYS.camera);

        this.$watch('game', (game) => {
          this.lang = normalizeLanguage(game, this.lang);
          storageSet(STORAGE_KEYS.game, game);
          storageSet(STORAGE_KEYS.language, this.lang);
        });
        this.$watch('lang', (language) => storageSet(STORAGE_KEYS.language, language));
        this.setupScanner();
      },

      destroy() {
        this.destroyed = true;
        this.cameraEpoch += 1;
        this.cancelScan('destroyed');
        this.setScanning(false);
        stopStream(this.activeStream);
        this.activeStream = null;
        this.torchAvailable = false;
        this.torchOn = false;
        this.clearPreview();
        if (this.deviceChangeHandler
          && typeof navigator.mediaDevices?.removeEventListener === 'function') {
          navigator.mediaDevices.removeEventListener('devicechange', this.deviceChangeHandler);
        }
      },

      notify(message, type = 'info') {
        window.dispatchEvent(new CustomEvent('notify', { detail: { msg: message, type } }));
      },

      setStatus(message, step) {
        this.scanStatus = message;
        this.scanStep = clamp(Number(step) || 0, 0, SCAN_PROGRESS_STEPS);
      },

      setScanning(active) {
        const next = Boolean(active);
        if (!next) this.scanPreviewURL = '';
        if (this.scanning === next) return;
        this.scanning = next;

        if (next) {
          this.scanStartedAt = Date.now();
          this.scanElapsedSeconds = 0;
          if (this.scanTimer !== null) clearInterval(this.scanTimer);
          this.scanTimer = setInterval(() => {
            this.scanElapsedSeconds = Math.floor((Date.now() - this.scanStartedAt) / 1000);
          }, 1000);
          if (typeof document !== 'undefined') {
            this.scanReturnFocus = document.activeElement;
            document.documentElement.classList.add('scan-progress-open');
          }
          const focusCancel = () => {
            if (!this.scanning || typeof document === 'undefined') return;
            const control = document.querySelector('[data-testid="scan-progress-cancel"]');
            if (control && control.getClientRects().length > 0) control.focus({ preventScroll: true });
          };
          if (typeof this.$nextTick === 'function') {
            this.$nextTick(focusCancel);
          }
          setTimeout(focusCancel, 0);
          setTimeout(focusCancel, 50);
          setTimeout(focusCancel, 250);
          return;
        }

        if (this.scanTimer !== null) clearInterval(this.scanTimer);
        this.scanTimer = null;
        if (typeof document !== 'undefined') {
          document.documentElement.classList.remove('scan-progress-open');
          if (this.scanReturnFocus?.isConnected) this.scanReturnFocus.focus?.();
        }
        this.scanReturnFocus = null;
      },

      resetResult() {
        this.result = '';
        this.detectedCard = '';
        this.detectedID = '';
        this.detectedPrice = '';
        this.priceLoading = false;
        this.priceUnavailable = false;
        this.detectedImage = '';
        this.scanID = '';
        this.confidence = 0;
        this.needsReview = false;
        this.matchConfirmed = false;
        this.detectedSet = '';
        this.detectedNumber = '';
        this.detectedLanguage = '';
        this.topMatches = [];
        this.added = false;
        this.scanError = '';
        this.showLangPopover = false;
        this.showGamePopover = false;
      },

      resetAll() {
        this.cancelScan('reset');
        this.lines = cloneDefaultLines();
        this.updateMetrics();
        this.resetResult();
        this.clearPreview();
        this.lastScanBlob = null;
        this.lastScanName = '';
        this.scanStatus = '';
        this.scanStep = 0;
      },

      async setupScanner() {
        if (!navigator.mediaDevices || typeof navigator.mediaDevices.getUserMedia !== 'function') {
          this.cameraError = window.isSecureContext
            ? 'This browser does not provide camera access. Upload a photo instead.'
            : 'Camera access requires HTTPS or localhost. Upload a photo instead.';
          return;
        }

        if (typeof navigator.mediaDevices.addEventListener === 'function') {
          this.deviceChangeHandler = () => this.loadCameras();
          navigator.mediaDevices.addEventListener('devicechange', this.deviceChangeHandler);
        }
        await this.startCamera();
      },

      async loadCameras() {
        if (!navigator.mediaDevices || typeof navigator.mediaDevices.enumerateDevices !== 'function') return;
        try {
          const devices = await navigator.mediaDevices.enumerateDevices();
          this.cameras = devices.filter((device) => device.kind === 'videoinput');
          const activeDevice = this.activeStream?.getVideoTracks?.()[0]?.getSettings?.().deviceId;
          if (activeDevice) this.currentCamera = activeDevice;
        } catch (error) {
          console.warn('Unable to enumerate cameras', error);
        }
      },

      async startCamera() {
        if (this.destroyed || !navigator.mediaDevices || typeof navigator.mediaDevices.getUserMedia !== 'function') return;
        const epoch = ++this.cameraEpoch;
        this.cameraError = '';
        const requestedCamera = this.currentCamera;
        const preferred = requestedCamera
          ? { deviceId: { exact: requestedCamera }, ...VIDEO_CONSTRAINTS }
          : { facingMode: { ideal: 'environment' }, ...VIDEO_CONSTRAINTS };

        stopStream(this.activeStream);
        this.activeStream = null;
        this.torchAvailable = false;
        this.torchOn = false;

        try {
          let stream;
          try {
            stream = await navigator.mediaDevices.getUserMedia({ video: preferred, audio: false });
          } catch (error) {
            if (this.destroyed || epoch !== this.cameraEpoch) return;
            if (!requestedCamera || error.name === 'NotAllowedError') throw error;
            this.currentCamera = '';
            stream = await navigator.mediaDevices.getUserMedia({
              video: { facingMode: { ideal: 'environment' } },
              audio: false,
            });
          }

          if (this.destroyed || epoch !== this.cameraEpoch) {
            stopStream(stream);
            return;
          }
          this.activeStream = stream;
          this.$refs.video.srcObject = stream;
          await this.$refs.video.play().catch(() => {});
          if (this.destroyed || epoch !== this.cameraEpoch) {
            stopStream(stream);
            if (this.activeStream === stream) this.activeStream = null;
            return;
          }
          const track = stream.getVideoTracks()[0];
          const actualCamera = track?.getSettings?.().deviceId || '';
          try {
            this.torchAvailable = Boolean(track?.getCapabilities?.().torch);
          } catch (_) {
            this.torchAvailable = false;
          }
          if (actualCamera) {
            this.currentCamera = actualCamera;
            storageSet(STORAGE_KEYS.camera, actualCamera);
          }
          await this.loadCameras();
        } catch (error) {
          if (this.destroyed || epoch !== this.cameraEpoch) return;
          console.warn('Camera unavailable', error);
          if (error.name === 'NotAllowedError' || error.name === 'SecurityError') {
            this.cameraError = 'Camera permission was denied. Allow it in browser settings or upload a photo.';
          } else if (error.name === 'NotFoundError') {
            this.cameraError = 'No camera was found. Upload a photo instead.';
          } else {
            this.cameraError = 'The camera could not start. Upload a photo or choose another camera.';
          }
        }
      },

      async switchCamera() {
        storageSet(STORAGE_KEYS.camera, this.currentCamera);
        await this.startCamera();
      },

      async toggleTorch() {
        const track = this.activeStream?.getVideoTracks?.()[0];
        if (!track || !this.torchAvailable) return;
        const next = !this.torchOn;
        try {
          await track.applyConstraints({ advanced: [{ torch: next }] });
          this.torchOn = next;
        } catch (error) {
          console.warn('Flashlight unavailable', error);
          this.torchAvailable = false;
          this.torchOn = false;
          this.notify('This camera cannot control the flashlight.', 'info');
        }
      },

      startGuideDrag(edge, event) {
        if (this.scanning) return;
        this.dragging = edge;
        event.currentTarget?.setPointerCapture?.(event.pointerId);
      },

      handleMove(event) {
        if (!this.dragging) return;
        const rect = this.$refs.container.getBoundingClientRect();
        if (!rect.width || !rect.height) return;
        const x = clamp(((event.clientX - rect.left) / rect.width) * 100, 0, 100);
        const y = clamp(((event.clientY - rect.top) / rect.height) * 100, 0, 100);
        if (this.dragging === 'left') this.lines.left = Math.min(x, this.lines.right - 5);
        if (this.dragging === 'right') this.lines.right = Math.max(x, this.lines.left + 5);
        if (this.dragging === 'top') this.lines.top = Math.min(y, this.lines.bottom - 5);
        if (this.dragging === 'bottom') this.lines.bottom = Math.max(y, this.lines.top + 5);
        this.updateMetrics();
      },

      finishGuideDrag() {
        this.dragging = null;
      },

      nudgeGuide(edge, delta) {
        if (this.scanning) return;
        if (edge === 'left') this.lines.left = clamp(this.lines.left + delta, 0, this.lines.right - 5);
        if (edge === 'right') this.lines.right = clamp(this.lines.right + delta, this.lines.left + 5, 100);
        if (edge === 'top') this.lines.top = clamp(this.lines.top + delta, 0, this.lines.bottom - 5);
        if (edge === 'bottom') this.lines.bottom = clamp(this.lines.bottom + delta, this.lines.top + 5, 100);
        this.updateMetrics();
      },

      updateMetrics() {
        this.lines = sanitizeLines(this.lines);
        this.metrics = centeringMetrics(this.lines);
      },

      async capture() {
        if (this.scanning) return;
        const video = this.$refs.video;
        if (!video?.videoWidth || !video?.videoHeight) {
          this.notify('Camera not ready. Wait a moment or upload a photo.', 'error');
          return;
        }

        this.resetResult();
        const operationID = ++this.operationID;
        this.setScanning(true);
        this.setStatus('Preparing the guide crop…', 1);
        try {
          const rect = this.$refs.container.getBoundingClientRect();
          const objectFit = getComputedStyle(video).objectFit;
          const crop = renderedCropRect(
            video.videoWidth,
            video.videoHeight,
            rect.width,
            rect.height,
            this.lines,
            objectFit,
          );
          const blob = await renderCrop(video, crop);
          if (operationID !== this.operationID) return;
          await this.submitPreparedBlob(blob, 'camera-crop.jpg');
        } catch (error) {
          if (operationID === this.operationID) this.handleScanError(error);
        }
      },

      async handleFileUpload(event) {
        const file = event.target.files?.[0];
        event.target.value = '';
        if (!file || this.scanning) return;

        this.scanError = '';
        const basicError = validateImageMetadata(file);
        if (basicError) {
          this.scanError = basicError;
          this.notify(basicError, 'error');
          return;
        }

        let decoded;
        const operationID = ++this.operationID;
        this.setScanning(true);
        this.setStatus('Preparing a private local preview…', 1);
        try {
          decoded = await decodeImage(file);
          const metadataError = validateImageMetadata({
            type: file.type,
            size: file.size,
            width: decoded.width,
            height: decoded.height,
          });
          if (metadataError) throw new Error(metadataError);

          const previewBlob = await renderCrop(decoded.source, {
            x: 0,
            y: 0,
            width: decoded.width,
            height: decoded.height,
          });
          if (operationID !== this.operationID) return;
          if (!await this.setPreviewBlob(previewBlob, operationID)) return;
          this.pendingFile = file;
          this.previewRotation = 0;
          this.resetResult();
          this.notify('Photo ready. Adjust the guides, rotate if needed, then scan.', 'info');
        } catch (error) {
          if (operationID === this.operationID) {
            this.clearPreview();
            this.resetResult();
            this.scanError = error.message || 'The selected image could not be opened.';
            this.notify(this.scanError, 'error');
          }
        } finally {
          decoded?.close();
          if (operationID === this.operationID) {
            this.setScanning(false);
            this.scanStatus = '';
            this.scanStep = 0;
          }
        }
      },

      async rotatePreview() {
        if (!this.pendingFile || this.scanning) return;
        let decoded;
        const operationID = ++this.operationID;
        this.setScanning(true);
        this.setStatus('Rotating the local preview…', 1);
        try {
          decoded = await decodeImage(this.pendingFile);
          const rotation = (this.previewRotation + 90) % 360;
          const previewBlob = await renderCrop(decoded.source, {
            x: 0,
            y: 0,
            width: decoded.width,
            height: decoded.height,
          }, rotation);
          if (operationID !== this.operationID) return;
          if (!await this.setPreviewBlob(previewBlob, operationID)) return;
          this.previewRotation = rotation;
        } catch (error) {
          if (operationID === this.operationID) {
            this.scanError = error.message || 'The preview could not be rotated.';
            this.notify(this.scanError, 'error');
          }
        } finally {
          decoded?.close();
          if (operationID === this.operationID) {
            this.setScanning(false);
            this.scanStatus = '';
            this.scanStep = 0;
          }
        }
      },

      async setPreviewBlob(blob, operationID = this.operationID) {
        const generation = ++this.previewGeneration;
        // Encode the bounded, prepared JPEG; retain the previous photo until
        // this replacement is ready. Data images are permitted by our CSP.
        const dataURL = await imageDataURL(blob);
        if (generation !== this.previewGeneration || operationID !== this.operationID) return false;
        this.previewBlob = blob;
        this.previewURL = dataURL;
        return true;
      },

      clearPreview() {
        this.previewGeneration += 1;
        this.previewBlob = null;
        this.previewURL = '';
        this.previewRotation = 0;
        this.pendingFile = null;
      },

      async scanUpload() {
        if (!this.previewBlob || this.scanning) return;
        this.resetResult();
        const operationID = ++this.operationID;
        this.setScanning(true);
        this.setStatus('Preparing the guide crop…', 1);
        let decoded;
        try {
          decoded = await decodeImage(this.previewBlob);
          const rect = this.$refs.container.getBoundingClientRect();
          const crop = renderedCropRect(
            decoded.width,
            decoded.height,
            rect.width,
            rect.height,
            this.lines,
            'contain',
          );
          const blob = await renderCrop(decoded.source, crop);
          if (operationID !== this.operationID) return;
          await this.submitPreparedBlob(blob, 'upload-crop.jpg');
        } catch (error) {
          if (operationID === this.operationID) this.handleScanError(error);
        } finally {
          decoded?.close();
        }
      },

      async submitPreparedBlob(blob, filename, remember = true) {
        // A second click while a request is in flight used to return silently
        // after the overlay opened. Supersede the old request instead.
        if (this.abortController) this.cancelScan('reset');
        if (remember) {
          this.lastScanBlob = blob;
          this.lastScanName = filename;
        }

        this.setScanning(true);
        this.scanError = '';
        const requestID = ++this.requestID;
        const scanID = globalThis.crypto?.randomUUID?.() || `scan-${Date.now()}-${Math.random().toString(36).slice(2, 12)}`;
        const controller = new AbortController();
        this.abortController = controller;
        let resultReceived = false;
        // The loading preview is the exact local crop sent in this request.
        // Reading it never delays detection; stale reads cannot replace a newer scan.
        imageDataURL(blob).then((dataURL) => {
          if (this.scanning && requestID === this.requestID && !controller.signal.aborted) {
            this.scanPreviewURL = dataURL;
          }
        }).catch(() => { /* Keep the scanner icon if the thumbnail cannot be read. */ });

        try {
          const language = normalizeLanguage(this.game, this.lang);
          const game = this.game;
          if (requestID !== this.requestID || controller.signal.aborted) return;
          this.setStatus('Uploading the crop and running detection…', 2);
          const formData = new FormData();
          formData.append('card_image', blob, filename);
          formData.append('lang', language);
          formData.append('game', game);
          const response = await fetch('/api/scan', {
            method: 'POST',
            headers: { 'X-CSRF-Token': this.csrfToken, 'X-Scan-ID': scanID },
            body: formData,
            signal: controller.signal,
          });
          if (requestID !== this.requestID || controller.signal.aborted) return;
          if (!response.ok) {
            const body = await response.text();
            if (requestID !== this.requestID || controller.signal.aborted) return;
            const error = new Error(friendlyHTTPError(response.status, body));
            error.status = response.status;
            throw error;
          }

          this.setStatus('Reading the scanner response…', 3);
          let data;
          try {
            data = await response.json();
          } catch {
            throw new Error('The scanner returned an unreadable response. Retry the same photo.');
          }
          if (requestID !== this.requestID || controller.signal.aborted) return;
          const status = String(data.status || '');
          if (status === 'language_conflict' || status === 'game_conflict') {
            const conflict = data.conflict && typeof data.conflict === 'object' ? data.conflict : {};
            const isoLanguages = {
              eng: 'English', jpn: 'Japanese', deu: 'German', fra: 'French',
              ita: 'Italian', spa: 'Spanish', kor: 'Korean',
              'zh-cn': 'Simplified Chinese', 'zh-tw': 'Traditional Chinese',
            };
            const detected = conflict.field === 'language'
              ? (isoLanguages[conflict.detected] || conflict.detected || 'another language')
              : this.gameDisplayName(conflict.detected);
            this.resetResult();
            this.scanError = conflict.field === 'language'
              ? `This card is printed in ${detected}. Select ${detected} and scan again.`
              : `This card belongs to ${detected}. Select that TCG and scan again.`;
            this.notify(this.scanError, 'error');
            return;
          }
          this.setStatus('Validating the match…', 4);
          this.applyScanResult(data);
          resultReceived = true;
          this.setStatus('Scan complete', 5);

          if (status === 'no_match') {
            this.scanError = 'No confident match was found. Adjust the guides, retry, or enter a card ID.';
            this.notify(this.scanError, 'error');
          } else if (this.needsReview || status === 'needs_review') {
            this.notify('Review the possible printings before adding the card.', 'info');
          } else if (this.detectedID || this.detectedCard) {
            this.notify('Card detected.', 'success');
          } else {
            this.scanError = 'No confident match was found. Adjust the guides, retry, or enter a card ID.';
            this.notify(this.scanError, 'error');
          }
        } catch (error) {
          if (requestID === this.requestID) {
            this.handleScanError(error, controller.rcardReason || '');
          }
        } finally {
          if (requestID === this.requestID) {
            this.abortController = null;
            this.setScanning(false);
            if (resultReceived) this.focusScanResult();
          }
        }
      },

      handleScanError(error, abortReason = '') {
        if (abortReason === 'destroyed' || abortReason === 'reset') {
          this.scanError = '';
          this.scanStatus = '';
          this.scanStep = 0;
          this.setScanning(false);
          return;
        }
        if (error?.name === 'AbortError') {
          this.scanError = 'Scan cancelled. The prepared image is still available.';
        } else {
          this.scanError = error?.message || 'The scan failed. Retry the prepared image.';
        }
        this.scanStatus = '';
        this.scanStep = 0;
        this.setScanning(false);
        // The inline alert is persistent and leaves scanner navigation visible.
        if (typeof this.$nextTick === 'function') {
          const message = this.scanError;
          this.$nextTick(() => requestAnimationFrame(() => {
            const alert = this.$refs?.scanError;
            if (!this.scanning && this.scanError === message && alert?.isConnected && alert.getClientRects().length) {
              alert.focus();
            }
          }));
        }
      },

      cancelScan(reason = 'cancelled') {
        this.operationID += 1;
        this.requestID += 1;
        const controller = this.abortController;
        this.abortController = null;
        if (controller) {
          controller.rcardReason = reason;
          controller.abort();
        }
        if (!this.scanning) return;
        this.setScanning(false);
        this.scanStatus = '';
        this.scanStep = 0;
        if (reason === 'cancelled') {
          this.scanError = controller
            ? 'Scan cancelled. The prepared image is still available.'
            : 'Image preparation cancelled.';
          this.notify(this.scanError, 'info');
        }
      },

      applyScanResult(data) {
        const payload = data && typeof data === 'object' ? data : {};
        this.result = String(payload.text || '');
        this.scanID = String(payload.scan_id || '');
        this.detectedCard = String(payload.detected || '');
        this.detectedID = String(payload.id || '');
        this.detectedPrice = payload.price ?? '';
        this.detectedImage = safeImageURL(payload.image_url);
        this.detectedSet = String(payload.set || '');
        this.detectedNumber = String(payload.collector_number || '');
        this.detectedLanguage = String(payload.language || '');
        this.priceLoading = false;
        this.priceUnavailable = false;
        if (this.detectedID && !(parseFloat(this.detectedPrice) > 0)) this.loadPrice(this.detectedID);
        this.confidence = clamp(Number(payload.confidence) || 0, 0, 100);
        this.needsReview = Boolean(payload.needs_review);
        this.matchConfirmed = !this.needsReview;
        this.topMatches = Array.isArray(payload.top_matches)
          ? payload.top_matches.slice(0, 8).map((match) => ({
            id: String(match.id || ''),
            name: String(match.name || match.id || 'Unknown printing'),
            price: match.price ?? '',
            image_url: safeImageURL(match.image_url),
            set: String(match.set || ''),
            collector_number: String(match.collector_number || ''),
            variant: String(match.variant || ''),
            rarity: String(match.rarity || ''),
            language: String(match.language || ''),
            confidence: clamp(Number(match.confidence) || 0, 0, 100),
          })).filter((match) => match.id)
          : [];
        if (payload.bounds) {
          this.lines = sanitizeLines(payload.bounds);
          this.updateMetrics();
        }
        if (!this.scanning) this.focusScanResult();
      },

      focusScanResult() {
        if (!this.detectedCard || typeof this.$nextTick !== 'function') return;
        const id = this.detectedID;
        this.$nextTick(() => requestAnimationFrame(() => {
          const result = this.$refs?.scanResult;
          if (!this.scanning && this.detectedID === id && result?.isConnected && result.getClientRects().length) {
            result.focus();
          }
        }));
      },

      async loadPrice(cardId) {
        const id = String(cardId || this.detectedID || '');
        if (!id) return;
        if (!this.priceCache || typeof this.priceCache !== 'object') this.priceCache = {};
        const cached = this.priceCache[id];
        if (cached && Number(cached.value) > 0 && Date.now() - Number(cached.at) < 60000) {
          if (this.detectedID === id) this.detectedPrice = cached.value;
          return;
        }
        this.priceLoading = true;
        this.priceUnavailable = false;
        const controller = new AbortController();
        const timer = setTimeout(() => controller.abort(), 12000);
        try {
          const response = await fetch('/api/cards/price?id=' + encodeURIComponent(id), {
            headers: { Accept: 'application/json' },
            credentials: 'same-origin',
            signal: controller.signal,
          });
          if (!response.ok) throw new Error('price lookup failed with ' + response.status);
          const data = await response.json();
          if (this.detectedID !== id) return;
          const value = Number(data && data.price);
          if (Number.isFinite(value) && value > 0) {
            this.priceCache[id] = { value, at: Date.now() };
            this.detectedPrice = value;
            this.priceUnavailable = false;
          } else {
            this.priceUnavailable = true;
          }
        } catch {
          if (this.detectedID === id) this.priceUnavailable = true;
        } finally {
          clearTimeout(timer);
          if (this.detectedID === id) this.priceLoading = false;
        }
      },

      selectMatch(match) {
        if (this.scanning) return;
        this.detectedCard = match.name;
        this.detectedID = match.id;
        this.detectedPrice = match.price;
        this.detectedImage = match.image_url;
        this.confidence = match.confidence;
        this.detectedSet = match.set || '';
        this.detectedNumber = match.collector_number || '';
        this.detectedLanguage = match.language || '';
        this.priceLoading = false;
        this.priceUnavailable = false;
        if (this.detectedID && !(parseFloat(this.detectedPrice) > 0)) this.loadPrice(this.detectedID);
        this.needsReview = true;
        this.matchConfirmed = false;
        this.added = false;
      },

      confirmMatch() {
        if (this.scanning || (!this.detectedID && !this.detectedCard)) return;
        this.matchConfirmed = true;
      },

      reviewMatches() {
        if (this.scanning || this.adding || this.added) return;
        this.needsReview = true;
        this.matchConfirmed = false;
      },

      async addToCollection() {
        if (this.scanning || (!this.detectedID && !this.detectedCard) || this.adding || this.added) return;
        if (this.needsReview && !this.matchConfirmed) {
          this.notify('Confirm the intended printing before adding it.', 'error');
          return;
        }

        this.adding = true;
        try {
          const formData = new FormData();
          formData.append('card_id', this.detectedID || '');
          if (this.scanID) formData.append('scan_id', this.scanID);
          if (this.detectedCard) formData.append('card_name', this.detectedCard);
          if (this.detectedSet) formData.append('set_name', this.detectedSet);
          if (this.detectedNumber) formData.append('collector_number', this.detectedNumber);
          if (this.detectedLanguage) formData.append('language', this.detectedLanguage);
          if (this.game) formData.append('game', this.game);
          const response = await fetch('/portfolio/add', {
            method: 'POST',
            headers: { 'X-CSRF-Token': this.csrfToken },
            body: formData,
          });
          if (!response.ok) {
            throw new Error(friendlyHTTPError(response.status, await response.text()));
          }
          this.added = true;
          this.notify('Added to collection.', 'success');
        } catch (error) {
          this.notify(error.message || 'The card could not be added.', 'error');
        } finally {
          this.adding = false;
        }
      },
    };
  }

  return Object.freeze({
    AUTO_LANGUAGE,
    DEFAULT_LINES,
    GAMES,
    LANGUAGE_METADATA,
    LANGUAGE_OPTIONS,
    MAX_FILE_BYTES,
    centeringMetrics,
    createCardScanner,
    friendlyHTTPError,
    gameLabel: (g) => GAME_LABELS[g] || 'Pokémon',
    languagesForGame,
    normalizeLanguage,
    percentCropRect,
    renderedCropRect,
    safeImageURL,
    sanitizeLines,
    validateImageMetadata,
  });
}));
