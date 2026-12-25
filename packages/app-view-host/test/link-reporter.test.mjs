import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { renderAppDocument } from '../document.mjs';
import { LINK_REPORTER, LINK_REPORTER_HASH } from '../link-reporter.mjs';

test('the link reporter runs by its fingerprint, and only for an App signed by Chariox', async () => {
  assert.equal(LINK_REPORTER_HASH, `'sha256-${createHash('sha256').update(LINK_REPORTER).digest('base64')}'`);
  assert.doesNotMatch(LINK_REPORTER, /<\/|<!--/, 'it can stand in a page as it is');
  const source = { rootId: 'app-root', style: '', script: 'console.log(1);' };
  for (const deliverScriptViaPort of [true, false]) {
    const signed = await renderAppDocument(source, [], null, { deliverScriptViaPort, reportsLinks: true });
    const other = await renderAppDocument(source, [], null, { deliverScriptViaPort });
    assert.ok(signed.includes(LINK_REPORTER_HASH));
    assert.ok(!other.includes(LINK_REPORTER_HASH));
    assert.equal(signed.replace(` ${LINK_REPORTER_HASH}`, ''), other, 'nothing else differs');
  }
  // The host knows who signed the App: only those come with a list of addresses they may reach.
  assert.match(await readFile(new URL('../host.mjs', import.meta.url), 'utf8'), /builtIn = Array\.isArray\(event\.data\.allowedOrigins\);[\s\S]*reportsLinks: builtIn \}/);
});
