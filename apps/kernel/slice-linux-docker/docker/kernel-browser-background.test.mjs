import test from 'node:test';
import assert from 'node:assert/strict';
import {captureBackgroundRenderer} from './kernel-browser-background.mjs';

for(const failed of [false,true])test(`MP-08/MP-09/MP-10/MP-11 background capture settles its own session (start failed ${failed})`,async()=>{
  const sent=[],listeners=new Set();
  const connection={subscribe:handler=>{listeners.add(handler);return()=>listeners.delete(handler)},send:async(method,params,session)=>{
    sent.push({method,params,session});
    if(method==='Target.attachToTarget')return {sessionId:'background'};
    if(method==='Page.startScreencast'&&failed)throw Error('target closed');
    return {};
  }};
  if(failed)await assert.rejects(captureBackgroundRenderer(connection,'target'),/target closed/);
  else{
    const close=await captureBackgroundRenderer(connection,'target');
    for(const handler of listeners)handler({method:'Page.screencastFrame',sessionId:'viewer',params:{sessionId:1,data:'private pixels'}});
    assert.ok(!sent.some(c=>c.method==='Page.screencastFrameAck'),'never acknowledge the viewer capture');
    for(const handler of listeners)handler({method:'Page.screencastFrame',sessionId:'background',params:{sessionId:2,data:'private pixels'}});
    await Promise.resolve();
    assert.ok(sent.some(c=>c.method==='Page.screencastFrameAck'&&c.params.sessionId===2));
    assert.ok(!JSON.stringify(sent).includes('private pixels'));
    await close();await close();
  }
  assert.equal(listeners.size,0);
  assert.equal(sent.filter(c=>c.method==='Page.stopScreencast').length,1);
  assert.equal(sent.filter(c=>c.method==='Target.detachFromTarget').length,1);
  assert.ok(!sent.some(c=>c.method==='Target.activateTarget'));
});

test('Row 1449: concurrent close() shares in-flight teardown and target detach/disconnect unsubscribes listener', async () => {
  let releaseStop;
  const stopGate = new Promise(r => { releaseStop = r; });
  const listeners = new Set();
  const sent = [];
  const connection = {
    subscribe: handler => { listeners.add(handler); return () => listeners.delete(handler); },
    async send(method, params, session) {
      sent.push({ method, params, session });
      if (method === 'Target.attachToTarget') return { sessionId: 'bg-1' };
      if (method === 'Page.stopScreencast') { await stopGate; return {}; }
      return {};
    },
  };
  const close = await captureBackgroundRenderer(connection, 'target-1');
  assert.equal(listeners.size, 1);

  // Two concurrent close() calls must both await full detach before resolving.
  let secondResolved = false;
  const p1 = close();
  const p2 = close().then(() => { secondResolved = true; });
  await new Promise(r => setImmediate(r));
  assert.equal(secondResolved, false, 'second close() must wait for in-flight stopScreencast/detachFromTarget');
  releaseStop();
  await Promise.all([p1, p2]);
  assert.equal(secondResolved, true);
  assert.equal(sent.filter(c => c.method === 'Target.detachFromTarget').length, 1);

  // Target detach or browser disconnect must immediately unsubscribe the listener without waiting for close().
  for (const ev of [
    { method: 'Target.detachedFromTarget', params: { sessionId: 'bg-1' } },
    { method: 'Chariox.browserDisconnected', params: {} },
  ]) {
    const close2 = await captureBackgroundRenderer(connection, 'target-2');
    assert.equal(listeners.size, 1);
    for (const fn of [...listeners]) fn(ev);
    assert.equal(listeners.size, 0, `${ev.method} must unsubscribe screencast listener`);
    await close2();
  }
});
