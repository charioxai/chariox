import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { inChrome, startPackedMail } from './app-host.mjs';

// No script, frame or form of an email ever works. Each hostile email goes in twice: through Mail's cleaning, and past it,
// so that the rules of the browser are tested alone. The only script they let run is Chariox's link reporter. Whatever runs says so to every window above it.
const ran = (name) => `for(const w of [parent,parent.parent,top])w.postMessage('RAN ${name}','*')`;
const hostile = {
  'script tag': `<script>${ran('script tag')}</script>`,
  'script from a data address': `<script src="data:text/javascript,${encodeURIComponent(ran('script from a data address'))}"></script>`,
  'module script': `<script type="module">${ran('module script')}</script>`,
  'image that fails': `<img src="x" onerror="${ran('image that fails')}">`,
  'svg that loads': `<svg onload="${ran('svg that loads')}"></svg>`,
  'script in svg': `<svg><script>${ran('script in svg')}</script></svg>`,
  'opened details': `<details open ontoggle="${ran('opened details')}">x</details>`,
  'focused field': `<input autofocus onfocus="${ran('focused field')}">`,
  'frame with a page': `<iframe srcdoc="<script>${ran('frame with a page')}</script>"></iframe>`,
  'frame with an address': `<iframe src="data:text/html,<script>${ran('frame with an address')}</script>"></iframe>`,
  'object': `<object data="data:text/html,<script>${ran('object')}</script>"></object>`,
};
// An order to go elsewhere takes the email itself away, so each of these goes in alone.
const leaves = {
  'refresh to a script': `<meta http-equiv="refresh" content="0;url=data:text/html,<script>${ran('refresh')}</script>">`,
  'refresh to a page': '<meta http-equiv="refresh" content="0;url=https://leak.example.net/refresh">',
};
const pressed = {
  'javascript link': `<a href="javascript:${ran('javascript link')}">press</a>`,
  'link with a handler': `<a href="#" onclick="${ran('link with a handler')};return false">press</a>`,
  'link to a page': `<a href="https://leak.example.net/link">press</a>`,
  'link in a new window': `<a href="https://leak.example.net/window" target="_blank">press</a>`,
  'download': `<a href="data:text/plain,x" download="x.txt">press</a>`,
  'form': '<form action="https://leak.example.net/form"><button>press</button></form>',
  'form in a new window': '<form action="https://leak.example.net/form-window" target="_blank"><button>press</button></form>',
};

/** Listens in every window above the email, and to what the browser asks the network for. */
async function listen(page) {
  await page.addInitScript(() => {
    window.heard = [];
    addEventListener('message', (event) => typeof event.data === 'string' && event.data.startsWith('RAN') && window.heard.push(event.data));
  });
  const asked = [];
  page.context().on('request', (request) => request.url().includes('leak.example.net') && asked.push(request.url()));
  page.context().on('page', (opened) => asked.push(`new window ${opened.url()}`));
  page.on('download', () => asked.push('download'));
  return async () => {
    const heard = await Promise.all(page.frames().map((frame) => frame.evaluate(() => window.heard ?? []).catch(() => [])));
    return [...new Set([...heard.flat(), ...asked])].sort();
  };
}

/** Presses everything there is to press, and fails if a press did not arrive: an email that went elsewhere proves nothing. */
async function pressAll(page, frame) {
  await frame.locator('text=press').first().waitFor();
  for (const spot of await frame.locator('text=press').all()) {
    await spot.click({ timeout: 10_000, noWaitAfter: true });
    await page.waitForTimeout(60); // the next press would call off what this one started
  }
  await page.waitForTimeout(150);
}

const everything = Object.values(hostile).join('\n') + Object.values(pressed).map((html) => `<p>${html}</p>`).join('\n');

describe('an email cannot run anything', inChrome, () => {
  let packed;
  before(async () => {
    packed = await startPackedMail({ sanitizedHtmlExcerpt: `<p>Hello</p>${everything}${Object.values(leaves).join('')}` });
  });
  after(() => packed?.stop());

  test('this test notices a script that runs', async (t) => {
    const { context } = await packed.open(t);
    const page = await context.newPage();
    const found = await listen(page);
    await page.goto('https://control.example.net/');
    const show = (html) => page.evaluate((srcdoc) => {
      const frame = document.createElement('iframe');
      // Without "allow-same-origin" the browser runs no javascript: link at all, and this one is to run everything.
      frame.sandbox = 'allow-scripts allow-same-origin allow-popups allow-forms allow-downloads';
      frame.allow = 'focus-without-user-activation *'; // Chrome 159 gives a field in a frame no focus without it
      frame.srcdoc = srcdoc;
      document.body.replaceChildren(frame);
    }, html);
    await show(Object.values(hostile).join('\n'));
    await page.waitForTimeout(600);
    for (const html of Object.values(pressed)) {
      await show(html);
      await pressAll(page, page.frameLocator('iframe'));
    }
    const seen = await found();
    const signs = [
      ...Object.keys(hostile).map((name) => `RAN ${name}`), 'RAN javascript link', 'RAN link with a handler', 'download',
      ...['link', 'window', 'form?', 'form-window?'].map((path) => `https://leak.example.net/${path}`),
    ];
    assert.deepEqual(signs.filter((sign) => !seen.includes(sign)), [], `seen: ${seen.join(', ')}`);
  });

  for (const width of [1280, 360]) {
    test(`through Mail's cleaning (${width} px)`, async (t) => {
      const { page, prepared, mail, question } = await packed.open(t, { width, prepare: listen });
      await mail.click('.msg-row');
      const frame = mail.frameLocator('.reader-html-frame');
      await frame.locator('text=Hello').waitFor();
      await pressAll(page, frame);
      assert.deepEqual((await prepared()).filter((what) => what.startsWith('RAN') || what.includes('form') || what === 'download'), []);
      assert.equal(await question.count(), 0);
    });

    test(`past Mail's cleaning, by the browser's rules alone (${width} px)`, async (t) => {
      const { page, prepared, mail } = await packed.open(t, { width, prepare: listen });
      await mail.click('.msg-row');
      await mail.frameLocator('.reader-html-frame').locator('text=Hello').waitFor();
      const show = (html) => mail.evaluate((body) => {
        const shown = document.querySelector('.reader-html-frame');
        const raw = shown.cloneNode();
        raw.className = 'raw-email';
        raw.style = 'position:fixed;inset:0;width:100%;height:100%;z-index:99999;background:#fff';
        raw.srcdoc = shown.srcdoc.replace(/<body>[\s\S]*$/, () => `<body>${body}</body></html>`);
        document.querySelector('.raw-email')?.remove();
        document.body.append(raw);
      }, html);
      await show(Object.values(hostile).join('\n'));
      await page.waitForTimeout(600);
      assert.deepEqual(await prepared(), []);
      for (const [name, html] of Object.entries(pressed)) {
        await show(html);
        await pressAll(page, mail.frameLocator('.raw-email'));
        assert.deepEqual(await prepared(), [], name);
      }
      for (const [name, html] of Object.entries(leaves)) {
        await show(html);
        await page.waitForTimeout(400);
        assert.deepEqual(await prepared(), [], name);
      }
    });
  }
});
