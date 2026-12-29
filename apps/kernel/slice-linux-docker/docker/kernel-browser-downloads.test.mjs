// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-09/MP-10/MP-11: the host's CDP download lifecycle and storage contract.
import test from 'node:test';
import assert from 'node:assert/strict';
import { access, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { HostDownloads } from './kernel-browser-downloads.mjs';

async function using(run, limits) {
  const handlers = new Set(), sent = [], frames = new Map([['fa','ta'],['fb','tb']]);
  const connection = { subscribe: f => { handlers.add(f); return () => handlers.delete(f); }, send: async (method, params) => { sent.push({method,params}); } };
  const browser = { targetsByFrame: frames, targetsByDownload: new Map() };
  const ownerRoot = randomUUID();
  const downloads = new HostDownloads({ ownerRoot, notify: () => {}, ...limits });
  await downloads.start(connection, browser);
  downloads.bind({tab_id:'a',target_id:'ta'}, 'room-a');
  downloads.bind({tab_id:'b',target_id:'tb'}, 'room-b');
  const emit = (method, params) => { for (const handler of handlers) handler({method:`Browser.${method}`,params}); };
  const begin = (guid, frameId='fa') => emit('downloadWillBegin',{guid,frameId,suggestedFilename:'../../report.txt'});
  const progress = (guid,state,receivedBytes,totalBytes=receivedBytes) => emit('downloadProgress',{guid,state,receivedBytes,totalBytes});
  try { await run({downloads, sent, begin, progress, ownerRoot}); }
  finally { await downloads.close(); assert.equal(handlers.size,0); }
}

test('MP-08/MP-10 two tabs keep independent download identities and readable completed files', () => using(async ({downloads,sent,begin,progress}) => {
  assert.equal(sent[0].params.behavior,'allowAndName');
  assert.equal(sent[0].params.eventsEnabled,true);
  begin('one'); begin('two','fb'); progress('one','inProgress',2,5);
  assert.deepEqual(downloads.state().map(d=>[d.download_id,d.tab_id,d.state,d.bytes,d.path]),[['one','a','in_progress',2,null],['two','b','in_progress',0,null]]);
  await writeFile(path.join(downloads.spool,'one'),'hello'); progress('one','completed',5);
  await downloads.settle();
  const done=downloads.state()[0]; assert.equal(done.state,'done'); assert.equal(await readFile(done.path,'utf8'),'hello');
  assert.equal(done.name,'report.txt'); assert.ok(!done.path.includes('/.chariox/'));
  assert.equal(path.basename(done.path), 'report.txt');
  assert.deepEqual(downloads.completedFor('room-a'), [{ download_id: 'one', name: done.name, path: done.path }]);
  assert.deepEqual(downloads.completedFor('room-b'), []);
  const saved=done.path; await downloads.cleanupSession('room-a');
  await assert.rejects(access(saved)); assert.equal(downloads.state().length,1);
}));

test('MP-08/MP-10 cancel settles after CDP and removes partial bytes; terminal failure has a reason', () => using(async ({downloads,begin,progress,sent}) => {
  begin('one'); await writeFile(path.join(downloads.spool,'one.crdownload'),'partial');
  await assert.rejects(downloads.cancel('one','b'),/tab/);
  await downloads.cancel('one','a'); assert.equal(downloads.state()[0].state,'in_progress');
  assert.equal(sent.at(-1).method,'Browser.cancelDownload'); progress('one','canceled',7);
  await downloads.settle(); assert.equal(downloads.state()[0].state,'cancelled'); assert.equal(downloads.state()[0].path,null);
  assert.deepEqual(downloads.completedFor('room-a'), []);
  await assert.rejects(access(path.join(downloads.spool,'one.crdownload')));
  begin('two'); progress('two','canceled',0); await downloads.settle();
  assert.equal(downloads.state()[1].state,'failed'); assert.equal(downloads.state()[1].reason,'interrupted');
  await assert.rejects(downloads.cancel('one','a'),/active/);
}));

test('MP-08/MP-10 file and Room caps cancel unknown-length and oversized downloads', () => using(async ({downloads,begin,progress,sent}) => {
  begin('one'); progress('one','inProgress',7,0); await downloads.settle();
  assert.equal(sent.filter(c=>c.method==='Browser.cancelDownload').length,1);
  progress('one','canceled',7); await downloads.settle(); assert.equal(downloads.state()[0].reason,'file_size_limit');
  begin('two'); progress('two','inProgress',4,4);
  begin('three'); progress('three','inProgress',4,4); await downloads.settle();
  progress('three','canceled',4); await downloads.settle(); assert.equal(downloads.state().at(-1).reason,'session_size_limit');
}, {maxFileBytes:6,maxSessionBytes:7}));

test('MP-08/MP-11 a missing completed file fails and native downloads remain allowed', () => using(async ({downloads,begin,progress,sent}) => {
  begin('one'); progress('one','completed',2); await downloads.settle(); assert.equal(downloads.state()[0].state,'failed');
  const calls=sent.length; begin('foreign','unknown'); await downloads.settle(); assert.equal(sent.length,calls);
  assert.equal(downloads.state().length,1);
}));


test('MP-08/MP-10 a replacement controller removes artifacts from its stopped predecessor', () => using(async ({downloads,begin,progress,ownerRoot}) => {
  begin('one'); await writeFile(path.join(downloads.spool,'one'),'saved'); progress('one','completed',5); await downloads.settle();
  const saved=downloads.state()[0].path; downloads.off();
  const replacement=new HostDownloads({ownerRoot});
  // Recreate the same kernel/profile binding after losing in-memory controller state.
  await replacement.start({subscribe:()=>()=>{},send:async()=>{}},{});
  try { await assert.rejects(access(saved)); assert.deepEqual(replacement.state(),[]); }
  finally { await replacement.close(); }
}));


test('MP-08/MP-10 the bounded record cap reports the refused download and removes its bytes', () => using(async ({downloads,begin,sent}) => {
  for(let index=0;index<200;index++)begin(`download-${index}`);
  await writeFile(path.join(downloads.spool,'overflow'),'partial');
  begin('overflow');await downloads.settle();
  assert.equal(downloads.state().length,201);
  assert.equal(downloads.state().at(-1).reason,'download_count_limit');
  assert.equal(sent.at(-1).method,'Browser.cancelDownload');
  await assert.rejects(access(path.join(downloads.spool,'overflow')));
  begin('latest-overflow');await downloads.settle();
  assert.equal(downloads.state().length,201);assert.equal(downloads.state().at(-1).download_id,'latest-overflow');
}));

test('Row 1449: cleanupSession removes files and records even when cancelDownload fails or completion races', () => using(async ({downloads,begin,progress}) => {
  // Completed download + in-progress download in room-a.
  begin('done-one');
  await writeFile(path.join(downloads.spool, 'done-one'), 'saved-bytes');
  progress('done-one', 'completed', 11);
  await downloads.settle();
  const savedPath = downloads.state()[0].path;
  assert.ok(savedPath);

  begin('active-one');
  await writeFile(path.join(downloads.spool, 'active-one'), 'race-bytes');
  await writeFile(path.join(downloads.spool, 'active-one.crdownload'), 'partial');

  let completedNotifications = 0;
  downloads.completed = () => { completedNotifications += 1; };

  // Simulate Browser.cancelDownload failing while a completed event races in for active-one.
  const origSend = downloads.connection.send;
  downloads.connection.send = async (method, params) => {
    if (method === 'Browser.cancelDownload') {
      progress('active-one', 'completed', 10);
      throw new Error('Download already finished or CDP disconnected');
    }
    return origSend(method, params);
  };

  await downloads.cleanupSession('room-a');
  await assert.rejects(access(savedPath), 'completed file must be deleted even when cancelDownload rejects');
  await assert.rejects(access(path.join(downloads.spool, 'active-one.crdownload')), 'partial spool file must be removed');
  assert.deepEqual(downloads.completedFor('room-a'), []);
  assert.equal(downloads.state().length, 0, 'all records for ended session must be purged');
  assert.equal(completedNotifications, 1, 'racing completion must not fire an extra completed() for the ended session');
}));

test('Row 1449: cleanupSession tolerates concurrent close() and restart clears prior listener and stale state', async () => {
  const handlersA = new Set();
  const handlersB = new Set();
  const ownerRoot = randomUUID();
  const downloads = new HostDownloads({ ownerRoot, notify: () => {} });
  const connA = { subscribe: f => { handlersA.add(f); return () => handlersA.delete(f); }, send: async () => {} };
  const connB = { subscribe: f => { handlersB.add(f); return () => handlersB.delete(f); }, send: async () => {} };
  const browser = { targetsByFrame: new Map([['fa', 'ta']]), targetsByDownload: new Map() };

  await downloads.start(connA, browser);
  downloads.bind({ tab_id: 'a', target_id: 'ta' }, 'room-a');
  for (const h of handlersA) h({ method: 'Browser.downloadWillBegin', params: { guid: 'old-dl', frameId: 'fa', suggestedFilename: 'a.txt' } });
  assert.equal(downloads.state().length, 1);

  // Restart on a new connection without prior close() must detach connA and clear stale records.
  await downloads.start(connB, browser);
  assert.equal(handlersA.size, 0, 'restart must detach previous CDP subscription');
  assert.equal(handlersB.size, 1);
  assert.deepEqual(downloads.state(), [], 'restart must clear stale download records from previous browser');

  // Concurrent close() while cleanupSession awaits cancelDownload must not throw TypeError on null root.
  downloads.bind({ tab_id: 'a', target_id: 'ta' }, 'room-a');
  for (const h of handlersB) h({ method: 'Browser.downloadWillBegin', params: { guid: 'race-dl', frameId: 'fa', suggestedFilename: 'b.txt' } });
  let releaseCancel;
  connB.send = async method => {
    if (method === 'Browser.cancelDownload') await new Promise(r => { releaseCancel = r; });
  };
  const cleanupPromise = downloads.cleanupSession('room-a');
  await Promise.resolve();
  const closePromise = downloads.close();
  releaseCancel();
  await Promise.all([cleanupPromise, closePromise]);
  assert.equal(handlersB.size, 0);
});

test('Row 2414: completed download from browserUser spool is published as a new kernel-owned 0600 file and unlinks spool', async () => {
  const { stat, symlink, mkdir, mkdtemp, rm } = await import('node:fs/promises');
  const handlers = new Set();
  const ownerRoot = randomUUID();
  const downloads = new HostDownloads({ ownerRoot, notify: () => {} });
  // Place spool on the same filesystem as downloads.root (like Linux root kernel's /var/tmp or /root on /)
  // so rename() would succeed in place and preserve chariox-browser's UID if finish() did not copy into a fresh inode.
  await mkdir(path.dirname(downloads.directory), { recursive: true, mode: 0o700 });
  const spoolRoot = await mkdtemp(path.join(path.dirname(downloads.directory), '.r2414-spool-'));
  const connection = {
    browserUser: {
      uid: 99999,
      gid: 99999,
      directory: async name => {
        const dir = path.join(spoolRoot, name);
        await mkdir(dir, { recursive: true, mode: 0o700 });
        return dir;
      },
    },
    subscribe: f => { handlers.add(f); return () => handlers.delete(f); },
    send: async () => {},
  };
  const browser = { targetsByFrame: new Map([['fa', 'ta']]), targetsByDownload: new Map() };
  try {
    await downloads.start(connection, browser);
    downloads.bind({ tab_id: 'a', target_id: 'ta' }, 'room-a');
    const emit = (method, params) => { for (const h of handlers) h({ method: `Browser.${method}`, params }); };

    // 1. Regular download in browserUser spool must be copied into a fresh inode (not renamed in place)
    //    so ownership belongs to the kernel/agent account (not chariox-browser) and mode is 0600.
    const payload = 'assistant sample download 29!';
    const spoolFile = path.join(downloads.spool, 'dl-owned');
    await writeFile(spoolFile, payload);
    const spoolIno = (await stat(spoolFile)).ino;
    emit('downloadWillBegin', { guid: 'dl-owned', frameId: 'fa', suggestedFilename: 'asst-test-sample.txt' });
    emit('downloadProgress', { guid: 'dl-owned', state: 'completed', receivedBytes: Buffer.byteLength(payload), totalBytes: Buffer.byteLength(payload) });
    await downloads.settle();

    const done = downloads.state().find(d => d.download_id === 'dl-owned');
    assert.equal(done?.state, 'done');
    assert.equal(await readFile(done.path, 'utf8'), payload);
    const destStat = await stat(done.path);
    assert.notEqual(destStat.ino, spoolIno, 'browserUser download must publish a fresh kernel-owned inode rather than renaming the browser-owned file');
    assert.equal(destStat.mode & 0o777, 0o600);
    if (typeof process.geteuid === 'function') assert.equal(destStat.uid, process.geteuid());
    await assert.rejects(access(spoolFile), 'spool file must be removed after publishing');

    // 2. A symlink planted in the browserUser spool must be refused (never followed).
    const outsideFile = path.join(spoolRoot, 'secret.txt');
    await writeFile(outsideFile, 'do-not-read');
    await symlink(outsideFile, path.join(downloads.spool, 'dl-link'));
    emit('downloadWillBegin', { guid: 'dl-link', frameId: 'fa', suggestedFilename: 'leak.txt' });
    emit('downloadProgress', { guid: 'dl-link', state: 'completed', receivedBytes: 11, totalBytes: 11 });
    await downloads.settle();
    const refused = downloads.state().find(d => d.download_id === 'dl-link');
    assert.equal(refused?.state, 'failed');
    assert.equal(refused?.path, null);
  } finally {
    await downloads.close();
    await rm(spoolRoot, { recursive: true, force: true });
  }
});
