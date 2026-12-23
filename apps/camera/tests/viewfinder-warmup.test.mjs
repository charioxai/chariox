import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const UI_DIR = path.resolve(HERE, '../ui');

// 1x1 opaque dark-blue PNG for proving valid decoded frame transition (naturalWidth === 1).
const VALID_PNG_BASE64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.svg': 'image/svg+xml',
};

function findChromeBinary() {
  const candidates = [
    process.env.CHARIOX_CHROME_BIN,
    '/opt/google/chrome/chrome',
    '/opt/bfr11-pw/chromium-1243/chrome-linux64/chrome',
    '/usr/bin/chromium',
    '/usr/bin/google-chrome',
  ].filter(Boolean);
  for (const bin of candidates) {
    if (fs.existsSync(bin)) return bin;
  }
  return null;
}

async function loadPlaywright() {
  const candidates = [
    process.env.PLAYWRIGHT_CORE_PATH,
    path.resolve(HERE, '../../../node_modules/playwright-core/index.mjs'),
    path.resolve(HERE, '../../../node_modules/playwright-core/index.js'),
    path.resolve(HERE, '../../../../chariox-cloud/node_modules/playwright-core/index.js'),
  ].filter(Boolean);
  for (const modPath of candidates) {
    if (fs.existsSync(modPath)) {
      const mod = await import(pathToFileURL(modPath).href);
      return mod.default ?? mod;
    }
  }
  try {
    const mod = await import('playwright-core');
    return mod.default ?? mod;
  } catch {
    return null;
  }
}

function startUiServer() {
  const server = http.createServer((req, res) => {
    const reqPath = (req.url || '/').split('?')[0];
    const rel = reqPath === '/' ? 'index.html' : reqPath.replace(/^\/+/, '');
    const full = path.resolve(UI_DIR, rel);
    if (!full.startsWith(UI_DIR) || !fs.existsSync(full) || fs.statSync(full).isDirectory()) {
      res.writeHead(404);
      res.end('not found');
      return;
    }
    const ext = path.extname(full);
    res.writeHead(200, { 'content-type': MIME[ext] || 'application/octet-stream' });
    fs.createReadStream(full).pipe(res);
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address();
      resolve({ server, url: `http://127.0.0.1:${addr.port}` });
    });
  });
}

describe('L22 §7.3: Camera warm-up hides unloaded viewfinder <img> until first frame decodes', () => {
  it('marks #viewfinder-img hidden in index.html so zero broken-image icon renders before frame #1', () => {
    const html = fs.readFileSync(path.join(UI_DIR, 'index.html'), 'utf8');
    assert.match(
      html,
      /<img\s+[^>]*id="viewfinder-img"[^>]*class="[^"]*\bhidden\b[^"]*"[^>]*>/,
      '#viewfinder-img must start hidden until the first frame decodes',
    );
  });

  it('proves at 360x780 in Chromium that unloaded #viewfinder-img is hidden during "Starting camera…" and reveals after frame #1 loads', async (t) => {
    const chromeBin = findChromeBinary();
    const pw = await loadPlaywright();
    if (!chromeBin || !pw) {
      t.skip('headless Chrome / playwright-core not installed in this environment');
      return;
    }

    const { server, url } = await startUiServer();
    t.after(() => server.close());

    const browser = await pw.chromium.launch({ executablePath: chromeBin, headless: true });
    t.after(() => browser.close());

    const ctx = await browser.newContext({ viewport: { width: 360, height: 780 } });
    const page = await ctx.newPage();
    const pageErrors = [];
    page.on('pageerror', (err) => pageErrors.push(String(err)));

    await page.addInitScript((validPng) => {
      window.__cameraControl = {
        resolveFrame: null,
        validPng,
      };
      const baseState = {
        revision: 1,
        viewfinder_open: true,
        active: { in_use: true, recording: false, actor: 'person' },
        cameras: [
          {
            id: 'back',
            name: 'Back Camera',
            facing: 'back',
            has_flash: true,
            min_zoom_tenths: 10,
            max_zoom_tenths: 40,
            resolutions: [{ width: 1280, height: 720 }],
          },
        ],
        settings: {
          camera_id: 'back',
          mode: 'photo',
          resolution: { width: 1280, height: 720 },
          flash: 'off',
          timer_seconds: 0,
          zoom_tenths: 10,
        },
        policy: { allow_agents: 'ask' },
        gallery: [],
        save_dir: '/Pictures/Camera',
      };
      window.chariox = {
        call(tool) {
          if (tool === 'camera_viewfinder_start' || tool === 'camera_status') {
            return Promise.resolve({ state: baseState });
          }
          if (tool === 'camera_preview_frame') {
            return new Promise((resolve) => {
              window.__cameraControl.resolveFrame = resolve;
            });
          }
          return Promise.resolve({ state: baseState });
        },
        changes() {
          return new Promise(() => {});
        },
      };
    }, VALID_PNG_BASE64);

    await page.goto(url, { waitUntil: 'domcontentloaded' });
    await page.waitForFunction(() => Boolean(window.__cameraControl?.resolveFrame));

    // Phase 1: Warm-up ("Starting camera…") before frame #1 arrives -> <img> must be hidden (no broken-image icon!).
    const warmup = await page.evaluate(() => {
      const img = document.getElementById('viewfinder-img');
      const empty = document.getElementById('viewfinder-empty');
      const emptyText = document.getElementById('viewfinder-empty-text');
      const imgStyle = getComputedStyle(img);
      const imgRect = img.getBoundingClientRect();
      const emptyStyle = getComputedStyle(empty);
      return {
        naturalWidth: img.naturalWidth,
        imgDisplay: imgStyle.display,
        imgVisibility: imgStyle.visibility,
        imgOpacity: parseFloat(imgStyle.opacity),
        imgWidth: imgRect.width,
        imgHeight: imgRect.height,
        imgHiddenClass: img.classList.contains('hidden'),
        emptyDisplay: emptyStyle.display,
        emptyText: emptyText.textContent.trim(),
        overflowX: document.documentElement.scrollWidth - window.innerWidth,
      };
    });

    assert.equal(warmup.naturalWidth, 0, 'no frame decoded yet during warm-up');
    assert.equal(warmup.emptyText, 'Starting camera…', 'warm-up shows "Starting camera…"');
    assert.notEqual(warmup.emptyDisplay, 'none', 'warm-up placeholder is visible');
    assert.ok(
      warmup.imgDisplay === 'none' || warmup.imgVisibility === 'hidden' || warmup.imgOpacity === 0,
      `unloaded #viewfinder-img must stay hidden during warm-up (display=${warmup.imgDisplay}, visibility=${warmup.imgVisibility}, opacity=${warmup.imgOpacity})`,
    );
    assert.equal(warmup.imgWidth, 0, 'unloaded #viewfinder-img must not paint a broken-image box');
    assert.ok(warmup.overflowX <= 0, `camera warm-up has zero horizontal overflow (got ${warmup.overflowX})`);

    // Phase 2: Corrupt/unreadable frame arrives -> decode fails, naturalWidth === 0, <img> must stay hidden!
    await page.evaluate(() => {
      const resolve = window.__cameraControl.resolveFrame;
      window.__cameraControl.resolveFrame = null;
      resolve({
        kind: 'preview_frame',
        frame: { camera_id: 'back', mime_type: 'image/png', data_base64: 'NOT_VALID_BASE64', width: 360, height: 640, timestamp_ms: 100, revision: 1 },
      });
    });
    await page.waitForFunction(() => Boolean(window.__cameraControl?.resolveFrame));
    const afterCorrupt = await page.evaluate(() => {
      const img = document.getElementById('viewfinder-img');
      return {
        naturalWidth: img.naturalWidth,
        imgDisplay: getComputedStyle(img).display,
        emptyDisplay: getComputedStyle(document.getElementById('viewfinder-empty')).display,
      };
    });
    assert.equal(afterCorrupt.naturalWidth, 0, 'corrupt frame leaves naturalWidth === 0');
    assert.equal(afterCorrupt.imgDisplay, 'none', 'corrupt frame keeps #viewfinder-img hidden');
    assert.notEqual(afterCorrupt.emptyDisplay, 'none', 'placeholder stays visible when frame failed to decode');

    // Phase 3: First valid frame arrives and decodes -> #viewfinder-img becomes visible and placeholder hides!
    await page.evaluate(() => {
      const resolve = window.__cameraControl.resolveFrame;
      window.__cameraControl.resolveFrame = null;
      resolve({
        kind: 'preview_frame',
        frame: {
          camera_id: 'back',
          mime_type: 'image/png',
          data_base64: window.__cameraControl.validPng,
          width: 360,
          height: 640,
          timestamp_ms: 200,
          revision: 1,
        },
      });
    });
    await page.waitForFunction(() => {
      const img = document.getElementById('viewfinder-img');
      return img.naturalWidth > 0 && getComputedStyle(img).display !== 'none';
    });

    const loaded = await page.evaluate(() => {
      const img = document.getElementById('viewfinder-img');
      const empty = document.getElementById('viewfinder-empty');
      const r = img.getBoundingClientRect();
      return {
        naturalWidth: img.naturalWidth,
        imgDisplay: getComputedStyle(img).display,
        imgWidth: r.width,
        imgHeight: r.height,
        emptyDisplay: getComputedStyle(empty).display,
      };
    });
    assert.ok(loaded.naturalWidth > 0, 'valid frame decoded');
    assert.notEqual(loaded.imgDisplay, 'none', 'loaded #viewfinder-img is visible');
    assert.ok(loaded.imgWidth > 200 && loaded.imgHeight > 200, `loaded viewfinder fills stage (${loaded.imgWidth}x${loaded.imgHeight})`);
    assert.equal(loaded.emptyDisplay, 'none', '"Starting camera…" hides once first frame paints');
    assert.deepEqual(pageErrors, [], 'zero page errors');

    await ctx.close();
  });
});
