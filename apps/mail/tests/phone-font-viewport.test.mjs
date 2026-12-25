import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { buildReaderIframeSpec } from '../ui/components/utils.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const UI_DIR = path.resolve(HERE, '../ui');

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

describe('Row 1158: Mail phone font-size floor (phone readable >=14-16px, desktop unchanged)', () => {
  it('sets mobile type-scale floor in phone.css without changing desktop styles.css tokens', () => {
    const phoneCss = fs.readFileSync(path.join(UI_DIR, 'phone.css'), 'utf8');
    const stylesCss = fs.readFileSync(path.join(UI_DIR, 'styles.css'), 'utf8');

    const mediaIdx = phoneCss.indexOf('@media (max-width: 767px)');
    assert.ok(mediaIdx >= 0, 'phone.css defines @media (max-width: 767px)');
    const mobileBlock = phoneCss.slice(mediaIdx);

    const readToken = (css, name) => {
      const match = css.match(new RegExp(`${name}:\\s*(\\d+(?:\\.\\d+)?)px`));
      assert.ok(match, `expected ${name} token in stylesheet`);
      return Number(match[1]);
    };

    assert.ok(readToken(mobileBlock, '--text-2xs') >= 14, 'phone --text-2xs >= 14px');
    assert.ok(readToken(mobileBlock, '--text-xs') >= 14, 'phone --text-xs >= 14px');
    assert.ok(readToken(mobileBlock, '--text-sm') >= 15, 'phone --text-sm >= 15px');
    assert.ok(readToken(mobileBlock, '--text-md') >= 16, 'phone --text-md >= 16px');
    assert.ok(readToken(mobileBlock, '--text-lg') >= 17, 'phone --text-lg >= 17px');
    assert.ok(readToken(mobileBlock, '--text-xl') >= 20, 'phone --text-xl >= 20px');

    // Desktop type scale stays untouched.
    assert.equal(readToken(stylesCss, '--text-md'), 13, 'desktop --text-md stays 13px');
    assert.equal(readToken(stylesCss, '--text-sm'), 12, 'desktop --text-sm stays 12px');
    assert.equal(readToken(stylesCss, '--text-xs'), 11, 'desktop --text-xs stays 11px');
  });

  it('scales reader HTML iframe base font to 16px on phone while keeping 14px on desktop', () => {
    const desktopSpec = buildReaderIframeSpec('<p>Hello desktop</p>', { zoomPercent: 100 });
    const phoneSpec = buildReaderIframeSpec('<p>Hello phone</p>', { zoomPercent: 100, baseFontSizePx: 16 });

    const decodeCss = (spec) => {
      const match = spec.srcdoc.match(/data:text\/css;base64,([^"]+)/);
      assert.ok(match, 'expected base64 stylesheet in srcdoc');
      return Buffer.from(match[1], 'base64').toString('utf8');
    };

    const desktopCss = decodeCss(desktopSpec);
    const phoneCss = decodeCss(phoneSpec);
    assert.match(desktopCss, /font-size:14px;/, 'desktop reader iframe stays 14px');
    assert.match(desktopCss, /\.chx-blocked-img-note\{[^}]*font-size:11px;/, 'desktop blocked-img note stays 11px');
    assert.match(phoneCss, /font-size:16px;/, 'phone reader iframe uses 16px base font');
    assert.match(phoneCss, /\.chx-blocked-img-note\{[^}]*font-size:14px;/, 'phone blocked-img note uses 14px');
  });

  it('proves real computed font sizes and zero clipping/overlap at 360x760 phone and 1280x800 desktop', async (t) => {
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

    const seedFixture = async (page, isPhone) => {
      await page.route('**/app.mjs', (route) => route.fulfill({ status: 200, contentType: 'text/javascript', body: '' }));
      await page.goto(url, { waitUntil: 'domcontentloaded' });
      const iframeSpec = buildReaderIframeSpec(
        '<p>This is a real HTML message body rendered inside the sandboxed reader frame.</p>',
        { zoomPercent: 100, baseFontSizePx: isPhone ? 16 : 14 },
      );
      await page.evaluate((srcdoc) => {
        const list = document.getElementById('message-list');
        if (list) {
          list.innerHTML = `
            <div class="msg-row unread selected" data-message-id="m1">
              <div class="msg-row-top">
                <span class="msg-sender">Elena Martinez</span>
                <span class="msg-date">10:42</span>
              </div>
              <div class="msg-subject-line">
                <span class="msg-subject">Quarterly phone typography verification</span>
                <button type="button" class="star-btn" aria-label="Star">★</button>
              </div>
              <div class="msg-preview">Checking readable 16px list and body sizes on a 360px viewport.</div>
            </div>`;
        }
        const readerEmpty = document.getElementById('reader-empty');
        const readerShell = document.getElementById('reader-shell');
        if (readerEmpty) readerEmpty.classList.add('hidden');
        if (readerShell) {
          readerShell.classList.remove('hidden');
          const subj = document.getElementById('reader-subject');
          if (subj) subj.textContent = 'Quarterly phone typography verification';
          const threadList = document.getElementById('reader-thread-list');
          if (threadList) {
            threadList.innerHTML = `
              <article class="thread-card">
                <div class="reader-body-text">Plain text paragraph rendered at body scale.</div>
                <iframe id="test-reader-frame" class="reader-html-frame" style="width:100%;height:140px;border:0"></iframe>
              </article>`;
            document.getElementById('test-reader-frame').srcdoc = srcdoc;
          }
        }
        const outboxSub = document.querySelector('.outbox-sub');
        if (outboxSub) outboxSub.textContent = '0 queued';
      }, iframeSpec.srcdoc);
      await page.waitForTimeout(100);
    };

    // 1) Phone viewport: 360x760
    const phoneCtx = await browser.newContext({ viewport: { width: 360, height: 760 } });
    const phonePage = await phoneCtx.newPage();
    await seedFixture(phonePage, true);

    const phoneMetrics = await phonePage.evaluate(() => {
      const px = (sel) => {
        const el = document.querySelector(sel);
        return el ? parseFloat(getComputedStyle(el).fontSize) : null;
      };
      const shell = document.getElementById('mail-shell');
      const checkPane = (paneName) => {
        shell.dataset.mobilePane = paneName;
        const overflowX = document.documentElement.scrollWidth - window.innerWidth;
        const searchRow = document.querySelector('.search-row');
        const searchRects = paneName === 'list' && searchRow
          ? [...searchRow.children]
              .filter((el) => getComputedStyle(el).display !== 'none')
              .map((el) => {
                const r = el.getBoundingClientRect();
                return { id: el.id || el.className, left: r.left, right: r.right, width: r.width, height: r.height };
              })
          : [];
        return { overflowX, searchRects };
      };

      const drawer = checkPane('drawer');
      const railFont = px('#btn-unified-inbox');
      const outboxSubFont = px('.outbox-sub');
      const composeBtnFont = px('#btn-compose');

      const list = checkPane('list');
      const bodyFont = px('body');
      const searchInputFont = px('#search-input');
      const pillFont = px('.pill-btn');
      const senderFont = px('.msg-sender');
      const subjectFont = px('.msg-subject');
      const previewFont = px('.msg-preview');
      const dateFont = px('.msg-date');

      const reader = checkPane('reader');
      const readerSubjectFont = px('#reader-subject');
      const readerBodyFont = px('.reader-body-text');

      // Also verify full-screen phone composer modal has readable fonts and zero horizontal overflow at 360px.
      const composeModal = document.getElementById('compose-modal');
      composeModal?.classList.remove('hidden');
      const composeOverflowX = document.documentElement.scrollWidth - window.innerWidth;
      const composeTitleFont = px('#compose-title');
      const composeInputFont = px('#cmp-to-input');
      composeModal?.classList.add('hidden');

      return {
        drawer, list, reader, composeOverflowX,
        fonts: {
          bodyFont, searchInputFont, pillFont, senderFont, subjectFont, previewFont, dateFont,
          railFont, outboxSubFont, composeBtnFont, readerSubjectFont, readerBodyFont,
          composeTitleFont, composeInputFont,
        },
      };
    });

    const phoneIframeFont = await phonePage.frameLocator('#test-reader-frame').locator('body').evaluate(
      (el) => parseFloat(getComputedStyle(el).fontSize),
    );
    await phoneCtx.close();

    assert.ok(phoneMetrics.fonts.bodyFont >= 16, `phone body font >= 16px (got ${phoneMetrics.fonts.bodyFont})`);
    assert.ok(phoneMetrics.fonts.senderFont >= 15, `phone sender font >= 15px (got ${phoneMetrics.fonts.senderFont})`);
    assert.ok(phoneMetrics.fonts.subjectFont >= 15, `phone subject font >= 15px (got ${phoneMetrics.fonts.subjectFont})`);
    assert.ok(phoneMetrics.fonts.railFont >= 15, `phone rail item font >= 15px (got ${phoneMetrics.fonts.railFont})`);
    assert.ok(phoneMetrics.fonts.composeBtnFont >= 15, `phone compose button font >= 15px (got ${phoneMetrics.fonts.composeBtnFont})`);
    assert.ok(phoneMetrics.fonts.searchInputFont >= 15, `phone search input font >= 15px (got ${phoneMetrics.fonts.searchInputFont})`);
    assert.ok(phoneMetrics.fonts.readerBodyFont >= 16, `phone plain reader body >= 16px (got ${phoneMetrics.fonts.readerBodyFont})`);
    assert.ok(phoneMetrics.fonts.readerSubjectFont >= 18, `phone reader subject >= 18px (got ${phoneMetrics.fonts.readerSubjectFont})`);
    assert.ok(phoneIframeFont >= 16, `phone HTML iframe body >= 16px (got ${phoneIframeFont})`);
    assert.ok(phoneMetrics.fonts.previewFont >= 14, `phone preview font >= 14px (got ${phoneMetrics.fonts.previewFont})`);
    assert.ok(phoneMetrics.fonts.dateFont >= 14, `phone date font >= 14px (got ${phoneMetrics.fonts.dateFont})`);
    assert.ok(phoneMetrics.fonts.pillFont >= 14, `phone filter pill font >= 14px (got ${phoneMetrics.fonts.pillFont})`);
    assert.ok(phoneMetrics.fonts.outboxSubFont >= 14, `phone outbox sub font >= 14px (got ${phoneMetrics.fonts.outboxSubFont})`);
    assert.ok(phoneMetrics.fonts.composeTitleFont >= 17, `phone compose title >= 17px (got ${phoneMetrics.fonts.composeTitleFont})`);
    assert.ok(phoneMetrics.fonts.composeInputFont >= 15, `phone compose input >= 15px (got ${phoneMetrics.fonts.composeInputFont})`);

    assert.ok(phoneMetrics.drawer.overflowX <= 0, `drawer has zero horizontal overflow at 360px (got ${phoneMetrics.drawer.overflowX})`);
    assert.ok(phoneMetrics.list.overflowX <= 0, `list has zero horizontal overflow at 360px (got ${phoneMetrics.list.overflowX})`);
    assert.ok(phoneMetrics.reader.overflowX <= 0, `reader has zero horizontal overflow at 360px (got ${phoneMetrics.reader.overflowX})`);
    assert.ok(phoneMetrics.composeOverflowX <= 0, `compose modal has zero horizontal overflow at 360px (got ${phoneMetrics.composeOverflowX})`);

    // Search row controls stay inside 360px with zero overlap and usable search box width.
    const rects = phoneMetrics.list.searchRects;
    assert.ok(rects.length >= 2, `expected visible search-row controls (got ${rects.length})`);
    for (let i = 0; i < rects.length; i++) {
      assert.ok(rects[i].left >= 0 && rects[i].right <= 360.5, `control ${rects[i].id} stays within 360px (${rects[i].left}..${rects[i].right})`);
      if (i > 0) {
        assert.ok(rects[i].left >= rects[i - 1].right - 0.5, `controls ${rects[i - 1].id} and ${rects[i].id} do not overlap`);
      }
    }

    // 2) Desktop viewport: 1280x800 (unchanged)
    const deskCtx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const deskPage = await deskCtx.newPage();
    await seedFixture(deskPage, false);

    const deskMetrics = await deskPage.evaluate(() => ({
      bodyFont: parseFloat(getComputedStyle(document.body).fontSize),
      senderFont: parseFloat(getComputedStyle(document.querySelector('.msg-sender')).fontSize),
      dateFont: parseFloat(getComputedStyle(document.querySelector('.msg-date')).fontSize),
      overflowX: document.documentElement.scrollWidth - window.innerWidth,
    }));
    const deskIframeFont = await deskPage.frameLocator('#test-reader-frame').locator('body').evaluate(
      (el) => parseFloat(getComputedStyle(el).fontSize),
    );
    await deskCtx.close();

    assert.equal(deskMetrics.bodyFont, 13, 'desktop body remains 13px');
    assert.ok(deskMetrics.senderFont <= 13 && deskMetrics.senderFont < phoneMetrics.fonts.senderFont, `desktop sender stays compact (${deskMetrics.senderFont}px < ${phoneMetrics.fonts.senderFont}px)`);
    assert.ok(deskMetrics.dateFont <= 12 && deskMetrics.dateFont < phoneMetrics.fonts.dateFont, `desktop date stays compact (${deskMetrics.dateFont}px < ${phoneMetrics.fonts.dateFont}px)`);
    assert.equal(deskIframeFont, 14, 'desktop HTML iframe remains 14px');
    assert.ok(deskMetrics.overflowX <= 0, `desktop has zero horizontal overflow (got ${deskMetrics.overflowX})`);
  });

  it('L22 §7.2: renders all Mail quick-filter pills at 360x780 with zero clipped text next to the ... button', async (t) => {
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
    await page.route('**/app.mjs', (route) => route.fulfill({ status: 200, contentType: 'text/javascript', body: '' }));
    await page.goto(url, { waitUntil: 'domcontentloaded' });

    const measureFilterBar = async (activeFilter) => page.evaluate((filter) => {
      const shell = document.getElementById('mail-shell');
      shell.dataset.mobilePane = 'list';
      const bar = document.getElementById('quick-filter-bar');
      const moreBtn = document.getElementById('btn-folder-menu');
      for (const btn of bar.querySelectorAll('button[data-filter]')) {
        btn.classList.toggle('active', btn.dataset.filter === filter);
      }
      const barRect = bar.getBoundingClientRect();
      const moreRect = moreBtn.getBoundingClientRect();
      const pills = [...bar.querySelectorAll('button[data-filter]')]
        .filter((el) => getComputedStyle(el).display !== 'none')
        .map((el) => {
          const r = el.getBoundingClientRect();
          return {
            filter: el.dataset.filter,
            text: el.textContent.trim(),
            fontSize: parseFloat(getComputedStyle(el).fontSize),
            scrollWidth: el.scrollWidth,
            clientWidth: el.clientWidth,
            left: Number(r.left.toFixed(2)),
            right: Number(r.right.toFixed(2)),
            width: Number(r.width.toFixed(2)),
          };
        });
      return {
        overflowX: document.documentElement.scrollWidth - window.innerWidth,
        barScrollWidth: bar.scrollWidth,
        barClientWidth: bar.clientWidth,
        barLeft: Number(barRect.left.toFixed(2)),
        barRight: Number(barRect.right.toFixed(2)),
        moreLeft: Number(moreRect.left.toFixed(2)),
        moreRight: Number(moreRect.right.toFixed(2)),
        pills,
      };
    }, activeFilter);

    for (const activeFilter of ['all', 'attachments']) {
      const m = await measureFilterBar(activeFilter);
      assert.ok(m.overflowX <= 0, `active=${activeFilter}: zero horizontal page overflow (got ${m.overflowX})`);
      assert.ok(m.moreRight <= 360.5, `active=${activeFilter}: ... button stays within 360px (right=${m.moreRight})`);
      assert.ok(
        m.barScrollWidth <= m.barClientWidth,
        `active=${activeFilter}: #quick-filter-bar clips horizontally (scrollWidth=${m.barScrollWidth} > clientWidth=${m.barClientWidth})`,
      );
      for (const pill of m.pills) {
        assert.ok(pill.fontSize >= 14, `active=${activeFilter}: pill "${pill.text}" keeps >=14px font (got ${pill.fontSize})`);
        assert.ok(
          pill.scrollWidth <= pill.clientWidth,
          `active=${activeFilter}: pill "${pill.text}" text clips internally (scrollWidth=${pill.scrollWidth} > clientWidth=${pill.clientWidth})`,
        );
        assert.ok(
          pill.left >= m.barLeft - 0.5 && pill.right <= m.barRight + 0.5,
          `active=${activeFilter}: pill "${pill.text}" clips outside filter bar (${pill.left}..${pill.right} vs ${m.barLeft}..${m.barRight})`,
        );
        assert.ok(
          pill.right <= m.moreLeft + 0.5,
          `active=${activeFilter}: pill "${pill.text}" overlaps ... button (${pill.right} > ${m.moreLeft})`,
        );
      }
    }

    await ctx.close();
  });
});

describe('Row 1877: an empty list', () => {
  it('has every line in the middle', async (t) => {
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
    for (const viewport of [{ width: 390, height: 760 }, { width: 1280, height: 800 }]) {
      const page = await browser.newPage({ viewport });
      await page.route('**/app.mjs', (route) => route.fulfill({ status: 200, contentType: 'text/javascript', body: '' }));
      await page.goto(url, { waitUntil: 'domcontentloaded' });
      const lines = await page.evaluate(async () => {
        const { createMessageListView } = await import('/components/message-list.mjs');
        const listEl = document.createElement('ul');
        listEl.style.cssText = 'width:340px;margin:0;padding:0';
        document.body.replaceChildren(listEl);
        const found = [];
        for (const accounts of [[{ id: 'a', email: 'anna@example.test', status: 'syncing' }], []]) {
          createMessageListView({ listEl, statusEl: document.createElement('span'), callbacks: {} }).render({
            accounts, messages: [], selectedIds: new Set(), selectedFolder: 'inbox', unifiedInbox: true, selectedAccountId: null,
            searchFilters: { rawQuery: '', includeServer: false }, quickFilter: 'all', preferences: {}, uiPrefs: { threadedView: true },
            sortBy: 'date', sortDir: 'desc', syncing: false,
          });
          const box = listEl.getBoundingClientRect();
          for (const line of listEl.querySelectorAll('.list-empty > *')) {
            const own = line.getBoundingClientRect();
            found.push([line.textContent, Math.round(own.left + own.width / 2 - box.left - box.width / 2)]);
          }
        }
        return found;
      });
      assert.ok(lines.some(([text]) => text.startsWith('Your messages will appear')));
      assert.deepEqual(lines.filter(([, off]) => Math.abs(off) > 1), [], `${viewport.width} px wide`);
      await page.close();
    }
  });
});
