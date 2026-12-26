// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import {randomUUID} from 'node:crypto';
import {mkdtemp,readFile,rm,stat} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';
import test from 'node:test';

import {applyProductionBrowserImport,recoverProductionBrowserImport} from './production-destination.mjs';

test('protocol-321 production path remains covered by the protocol-324 runtime',async () => {
  const [localProtocol,peerProtocol] = await Promise.all([
    readFile(new URL('../kernel/base/src/local/api/types.rs',import.meta.url),'utf8'),
    readFile(new URL('../kernel/base/src/transport/relay_peer.rs',import.meta.url),'utf8'),
  ]);
  const localVersion = Number(localProtocol.match(/LOCAL_DAEMON_PROTOCOL_VERSION: u32 = (\d+)/)?.[1]);
  const peerVersion = Number(peerProtocol.match(/RELAY_PEER_PROTOCOL_VERSION: u32 = (\d+)/)?.[1]);
  assert.ok(localVersion >= 324, `expected LOCAL_DAEMON_PROTOCOL_VERSION >= 324, got ${localVersion}`);
  assert.ok(peerVersion >= 50, `expected RELAY_PEER_PROTOCOL_VERSION >= 50, got ${peerVersion}`);
  const home = await mkdtemp(path.join(tmpdir(),'chariox-browser-import-production-'));
  const generatedValue = randomUUID();
  let fenced = 0;
  let cookies = [];
  let failVerification = false;
  const connection = {isOpen:() => true,send:async (method,params) => {
    if (method === 'Page.getFrameTree') return {frameTree:{frame:{loaderId:'document'}}};
    if (method === 'Target.getTargetInfo') return {targetInfo:{targetId:'target'}};
    if (method === 'Storage.getCookies') {
      if (failVerification && cookies.length) { failVerification=false; return {cookies:[]}; }
      return {cookies:structuredClone(cookies)};
    }
    if (method === 'Storage.setCookies') {
      cookies = params.cookies.map(({url,...cookie}) => ({...cookie,
        domain:cookie.domain ?? new URL(url).hostname,session:cookie.expires === undefined,
        expires:cookie.expires ?? -1}));
      return {};
    }
    if (method === 'Network.deleteCookies') { cookies=[]; return {}; }
    throw new Error('unexpected fixture command');
  }};
  const controller = {browserGeneration:1,resolvePageTarget:async () => ({connection,sessionId:'cdp'}),
    withCookieWritersQuiesced:async operation => { fenced++; return operation({retain:()=>{}}); }};
  const payload = [{name:'session',value:generatedValue,domain:'example.test',path:'/',secure:true,
    httpOnly:true,hostOnly:true,session:true,sameSite:'lax',storeId:'normal'}];
  try {
    controller.browserGeneration=2;
    assert.deepEqual(await applyProductionBrowserImport({controller,home,params:{
      binding:{request_id:'f'.repeat(32),user_id:'user',room_id:'room',environment_id:'environment'},
      browser_generation:1,target_id:'target',document_id:'document',source_store_id:'normal',
      domains:['example.test'],partition_sites:[],overwrite:false,payload_json:JSON.stringify(payload),
    }}),{status:'rolled_back',results:[]});
    assert.equal(cookies.length,0);
    controller.browserGeneration=1;
    const result = await applyProductionBrowserImport({controller,home,params:{
      binding:{request_id:'a'.repeat(32),user_id:'user',room_id:'room',environment_id:'environment'},
      browser_generation:1,target_id:'target',document_id:'document',source_store_id:'normal',
      domains:['example.test','empty.test'],partition_sites:[],overwrite:false,payload_json:JSON.stringify(payload),
    }});
    assert.deepEqual(result,{status:'applied',results:[
      {domain:'example.test',status:'imported',cookie_count:1},
      {domain:'empty.test',status:'no_cookies',cookie_count:0},
    ]});
    assert.equal(fenced,2);
    assert.equal(cookies[0].value,generatedValue);
    const directory = path.join(home,'browser-import',
      'ba5285161ba6eed0085fb13784ce5c92f70ebc268b94fd66aa1d68a32884204d');
    assert.equal((await stat(path.join(directory,'journal.key'))).mode & 0o077,0);
    const outcome = await readFile(path.join(directory,'cookie-import.completed'),'utf8');
    assert.equal(outcome.includes(generatedValue),false);
    await assert.rejects(stat(path.join(directory,'cookie-import.pending')),{code:'ENOENT'});
    assert.deepEqual(await recoverProductionBrowserImport({controller,home,params:{
      binding:{request_id:'a'.repeat(32),user_id:'user',room_id:'room',environment_id:'environment'},
      target_id:'target',
    }}),{status:'verified'});
    await assert.rejects(recoverProductionBrowserImport({controller,home,params:{
      binding:{request_id:'c'.repeat(32),user_id:'user',room_id:'room',environment_id:'environment'},
      target_id:'target',
    }}),/cookie_import_recovery_required/);

    cookies=[];
    failVerification=true;
    const rolledBack = await applyProductionBrowserImport({controller,home,params:{
      binding:{request_id:'b'.repeat(32),user_id:'user',room_id:'room',environment_id:'environment'},
      browser_generation:1,target_id:'target',document_id:'document',source_store_id:'normal',
      domains:['example.test'],partition_sites:[],overwrite:false,payload_json:JSON.stringify(payload),
    }});
    assert.deepEqual(rolledBack,{status:'rolled_back',results:[]});
    assert.equal(cookies.length,0);
    await assert.rejects(stat(path.join(directory,'cookie-import.pending')),{code:'ENOENT'});
  } finally { await rm(home,{recursive:true,force:true}); }
});

test('production transaction cancellation during the cookie write verifies rollback before returning',async () => {
  const home=await mkdtemp(path.join(tmpdir(),'chariox-browser-import-cancel-'));
  const began=Promise.withResolvers();
  const resume=Promise.withResolvers();
  let cookies=[];
  const connection={isOpen:()=>true,send:async (method,params) => {
    if (method === 'Page.getFrameTree') return {frameTree:{frame:{loaderId:'document'}}};
    if (method === 'Target.getTargetInfo') return {targetInfo:{targetId:'target'}};
    if (method === 'Storage.getCookies') return {cookies:structuredClone(cookies)};
    if (method === 'Storage.setCookies') {
      began.resolve();
      await resume.promise;
      cookies=params.cookies.map(({url,...cookie}) => ({...cookie,
        domain:cookie.domain ?? new URL(url).hostname,session:cookie.expires === undefined,
        expires:cookie.expires ?? -1}));
      return {};
    }
    if (method === 'Network.deleteCookies') { cookies=[]; return {}; }
    throw new Error('unexpected fixture command');
  }};
  const controller={browserGeneration:1,resolvePageTarget:async()=>({connection,sessionId:'cdp'}),
    withCookieWritersQuiesced:operation=>operation({retain:()=>{}})};
  const cancellation=new AbortController();
  const params={binding:{request_id:'d'.repeat(32),user_id:'user',room_id:'room',environment_id:'cancel-environment'},
    browser_generation:1,target_id:'target',document_id:'document',source_store_id:'normal',
    domains:['example.test'],partition_sites:[],overwrite:false,payload_json:JSON.stringify([
      {name:'session',value:randomUUID(),domain:'example.test',path:'/',secure:true,httpOnly:true,
        hostOnly:true,session:true,sameSite:'lax',storeId:'normal'},
    ])};
  try {
    const applying=applyProductionBrowserImport({controller,home,params,signal:cancellation.signal});
    await began.promise;
    cancellation.abort();
    resume.resolve();
    assert.deepEqual(await applying,{status:'rolled_back',results:[]});
    assert.equal(cookies.length,0);
    const directory=path.join(home,'browser-import',
      'ac389e9449366c5c2addfe0cd552bed1dfcec8c227c4c24bd7764e2aaa585229');
    await assert.rejects(stat(path.join(directory,'cookie-import.pending')),{code:'ENOENT'});
  } finally { await rm(home,{recursive:true,force:true}); }
});
