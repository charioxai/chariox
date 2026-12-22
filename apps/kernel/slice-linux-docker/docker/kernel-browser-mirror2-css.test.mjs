// MP-08/MP-10/MP-11 M2: CSS agent resource loading must not gate large-DOM paint.
import test from 'node:test';
import assert from 'node:assert/strict';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { MirrorCssEvents } from './kernel-browser-mirror2-css.mjs';

test('MP-10 M2: a large document world is ready while CSS.enable waits for resources', async () => {
  let ready,listener;const calls=[];
  const cssReady=new Promise(resolve=>{ready=resolve});
  const connection={subscribe(fn){listener=fn;return()=>{}},async send(method,params){calls.push({method,params});if(method==='Page.getFrameTree')return{frameTree:{frame:{id:'F',loaderId:'D'}}};if(method==='Runtime.evaluate')return{result:{value:true}};if(method==='CSS.enable')return cssReady;return{};}};
  const browser={async resolvePageTarget(){return{connection,sessionId:'S'}},async ensureFocusWorld(){return{contextId:1}}};
  const mirror=new Mirror2({host:{browser}});
  let timer;
  try{const world=await Promise.race([mirror.world({target_id:'T',document_id:'D'},{id:'s'}),new Promise((_,reject)=>{timer=setTimeout(()=>reject(Error('CSS resource loading blocked first paint')),100)})]);
    assert.equal(world.contextId,1);assert(calls.some(c=>c.method==='CSS.enable'));
    listener({sessionId:'S',method:'CSS.styleSheetAdded',params:{header:{styleSheetId:'sheet',frameId:'F',isConstructed:true}}});
    ready({});await new Promise(resolve=>setTimeout(resolve,20));
    assert(calls.some(c=>c.method==='Runtime.evaluate'&&c.params.expression.includes("sheetChanged(\"adopted\")")),'styles changed during startup are reconciled after enable');
    assert.equal(calls.filter(c=>c.method==='Runtime.releaseObjectGroup').length,0,'string-only marks should not send releaseObjectGroup');
  }finally{clearTimeout(timer);ready({});mirror.css.release('s');}
});

test('MP-10 M2: MirrorCssEvents.flush batches owner-node marks concurrently and releases one objectGroup', async () => {
  let listener;
  let inFlight = 0, maxInFlight = 0;
  const calls = [];
  const marked = [];
  const connection = {
    subscribe(fn) { listener = fn; return () => {}; },
    async send(method, params) {
      calls.push({ method, params });
      if (method === 'DOM.resolveNode') {
        inFlight++;
        if (inFlight > maxInFlight) maxInFlight = inFlight;
        await new Promise(r => setTimeout(r, 4));
        inFlight--;
        return { object: { objectId: `obj-${params.backendNodeId}` } };
      }
      if (method === 'Runtime.callFunctionOn') {
        if (params.objectId === 'obj-3') throw new Error('detached owner');
        marked.push(params.objectId);
        return { result: { value: true } };
      }
      return {};
    },
  };
  const css = new MirrorCssEvents();
  const watchPromise = css.watch({ connection, sessionId: 'S', contextId: 7 }, 'F', 's1');
  // Wait for CSS.enable to finish so headers added next go through a single batched flush.
  await watchPromise;
  for (let i = 1; i <= 20; i++) {
    listener({ sessionId: 'S', method: 'CSS.styleSheetAdded', params: { header: { styleSheetId: `sh-${i}`, frameId: 'F', ownerNode: i } } });
    listener({ sessionId: 'S', method: 'CSS.styleSheetChanged', params: { styleSheetId: `sh-${i}` } });
  }
  await new Promise(r => setTimeout(r, 80));
  css.release('s1');

  assert.equal(marked.length, 19, 'all 19 surviving owners should be marked despite one throwing');
  assert.ok(maxInFlight >= 4 && maxInFlight <= 8, `expected bounded batch concurrency in [4, 8], got ${maxInFlight}`);
  assert.equal(calls.filter(c => c.method === 'Runtime.releaseObject').length, 0, 'must not release objects one-by-one');
  assert.equal(calls.filter(c => c.method === 'Runtime.releaseObjectGroup').length, 1, 'must release all resolved nodes in one releaseObjectGroup call');
});

test('MP-10 M2: MirrorCssEvents.flush stops remaining batches when session is released mid-flush', async () => {
  let listener;
  let resolveCount = 0;
  const calls = [];
  const css = new MirrorCssEvents();
  const connection = {
    subscribe(fn) { listener = fn; return () => {}; },
    async send(method, params) {
      calls.push({ method, params });
      if (method === 'DOM.resolveNode') {
        resolveCount++;
        if (resolveCount === 2) css.release('s2');
        await new Promise(r => setTimeout(r, 2));
        return { object: { objectId: `obj-${params.backendNodeId}` } };
      }
      return {};
    },
  };
  await css.watch({ connection, sessionId: 'S2', contextId: 9 }, 'F', 's2');
  for (let i = 1; i <= 24; i++) {
    listener({ sessionId: 'S2', method: 'CSS.styleSheetAdded', params: { header: { styleSheetId: `sh-${i}`, frameId: 'F', ownerNode: i } } });
    listener({ sessionId: 'S2', method: 'CSS.styleSheetChanged', params: { styleSheetId: `sh-${i}` } });
  }
  await new Promise(r => setTimeout(r, 50));

  assert.ok(resolveCount <= 8, `stopped flush must not start later batches, got ${resolveCount} resolves`);
  assert.equal(calls.filter(c => c.method === 'Runtime.releaseObjectGroup').length, 1, 'must still release objectGroup for batch-1 resolved objects');
});
