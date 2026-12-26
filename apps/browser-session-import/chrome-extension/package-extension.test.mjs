import assert from 'node:assert/strict';
import {mkdtemp,readFile,rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {controlPlaneWebOrigin,extensionIdForPublicKey,packageChromeExtension} from './package-extension.mjs';
import {defaultControlPlaneUrl} from '../../../scripts/lib/default-control-plane-url.mjs';

test('packager emits a loadable extension tree and transpiles shared browser modules', async t => {
  assert.ok(process.env.TYPESCRIPT_MODULE,'TYPESCRIPT_MODULE must name an existing TypeScript module');
  const typescript = (await import(process.env.TYPESCRIPT_MODULE)).default;
  const root = await mkdtemp(path.join(tmpdir(),'chariox-chrome-connector-'));
  t.after(() => rm(root,{recursive:true,force:true}));
  await packageChromeExtension(root,typescript);
  const manifest = JSON.parse(await readFile(path.join(root,'manifest.json'),'utf8'));
  assert.equal(manifest.background.service_worker,
    'apps/browser-session-import/chrome-extension/background.mjs');
  for (const file of ['chrome-import-consent-flow.mjs','kernel-source-reader.mjs','relay-request-metadata.mjs']) {
    const packaged = await readFile(path.join(root,'apps/browser-session-import',file),'utf8');
    assert.equal(packaged.includes('browser-import-requests.ts'),false);
    assert.equal(packaged.includes('dist/browser-import-requests.js'),false);
    assert.match(packaged,/\.\.\/\.\.\/packages\/kernel-client\/src\/browser-import-requests\.js/);
  }
  const requests = await readFile(path.join(root,'packages/kernel-client/src/browser-import-requests.js'),'utf8');
  assert.equal(requests.includes('export type'),false);
  const connector = await readFile(path.join(root,'apps/browser-session-import/chrome-extension/connector.mjs'),'utf8');
  assert.match(connector,/browser-relay-crypto\.js/);
  assert.match(connector,/flow\.confirmAndDeliver/);
  assert.match(connector,/relay\.deliver/);
  assert.doesNotMatch(connector,/flow\.confirmAndRead/);
  const delivery = await readFile(path.join(root,
    'apps/browser-session-import/chrome-extension/delivery-adapter.mjs'),'utf8');
  assert.match(delivery,/deliverBrowserImport/);
  assert.doesNotMatch(delivery,/expectedDeliveryEnvelope|cookie_count:1/);
  const permissions = await readFile(path.join(root,
    'apps/browser-session-import/chrome-extension/permission-coordinator.mjs'),'utf8');
  assert.match(permissions,/PermissionGrantCoordinator/);
});

test('packager binds the reviewed public key to one stable extension ID',async t => {
  const typescript=(await import(process.env.TYPESCRIPT_MODULE)).default;
  const root=await mkdtemp(path.join(tmpdir(),'chariox-signed-connector-'));
  t.after(()=>rm(root,{recursive:true,force:true}));
  const publicKey=Buffer.from(Uint8Array.from({length:96},(_,index)=>index+1)).toString('base64');
  const expected=extensionIdForPublicKey(publicKey);
  const result=await packageChromeExtension(root,typescript,{extensionPublicKey:publicKey});
  const manifest=JSON.parse(await readFile(path.join(root,'manifest.json'),'utf8'));
  assert.equal(manifest.key,publicKey);
  assert.equal(result.extensionId,expected);
  assert.equal((await readFile(path.join(root,'browser-import-extension-id.txt'),'utf8')).trim(),expected);
  assert.match(expected,/^[a-p]{32}$/);
});

test('packager takes the web origin from the build-time control-plane source',async t => {
  const typescript=(await import(process.env.TYPESCRIPT_MODULE)).default;
  const repository=path.resolve(path.dirname(new URL(import.meta.url).pathname),'../../..');
  const defaultRoot=await mkdtemp(path.join(tmpdir(),'chariox-default-origin-'));
  const namedRoot=await mkdtemp(path.join(tmpdir(),'chariox-named-origin-'));
  t.after(()=>Promise.all([rm(defaultRoot,{recursive:true,force:true}),rm(namedRoot,{recursive:true,force:true})]));
  await packageChromeExtension(defaultRoot,typescript);
  const defaultOrigin=new URL(await defaultControlPlaneUrl(repository)).origin;
  assert.deepEqual(JSON.parse(await readFile(path.join(defaultRoot,'manifest.json'),'utf8')).externally_connectable,
    {matches:[`${defaultOrigin}/*`]});
  assert.match(await readFile(path.join(defaultRoot,
    'apps/browser-session-import/chrome-extension/web-origins.mjs'),'utf8'),
    new RegExp(`\\["${defaultOrigin.replaceAll('.','\\.')}"\\]`));
  await packageChromeExtension(namedRoot,typescript,{controlPlaneUrl:'https://service.example/api'});
  assert.deepEqual(JSON.parse(await readFile(path.join(namedRoot,'manifest.json'),'utf8')).externally_connectable,
    {matches:['https://service.example/*']});
  assert.match(await readFile(path.join(namedRoot,
    'apps/browser-session-import/chrome-extension/web-origins.mjs'),'utf8'),/\["https:\/\/service\.example"\]/);
  assert.throws(() => controlPlaneWebOrigin('http://service.example'),/absolute https URL/);
  assert.throws(() => controlPlaneWebOrigin('not a url'),/absolute https URL/);
});
