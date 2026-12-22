// MP-08/MP-10 (protocol 556): the host wakes a parked state read on change and bounds it otherwise.
import test from 'node:test';
import assert from 'node:assert/strict';
import {StateSignal,stateChangingEvent,expectDetach} from './kernel-browser-state-signal.mjs';
test('MP-08/MP-10 a parked state read wakes on a signal, at its deadline or when cancelled',async()=>{
 const signal=new StateSignal();
 assert.equal(await signal.wait(null,5000),0,'the first read does not wait');
 const woke=signal.wait(0,5000);let done=false;woke.then(()=>done=true);
 await new Promise(r=>setTimeout(r,20));assert.equal(done,false,'still parked');
 signal.notify();assert.equal(await woke,1);assert.equal(signal.waiters.size,0);
 assert.equal(await signal.wait(0,5000),1,'a signal before the read arrived is not lost');
 const started=performance.now();assert.equal(await signal.wait(1,60),1);assert(performance.now()-started>=50,'idle waits last the deadline');
 const abort=new AbortController(),cancelled=signal.wait(1,5000,abort.signal);abort.abort();assert.equal(await cancelled,1);assert.equal(signal.waiters.size,0);
});
test('MP-08/MP-10 only page Tab and top-level navigation events wake a state read',()=>{
 const page={targetInfo:{type:'page'}},worker={targetInfo:{type:'service_worker'}};
 for(const message of [{method:'Target.targetCreated',params:page},{method:'Target.targetInfoChanged',params:page},{method:'Target.targetDestroyed',params:{targetId:'t'}},
  {method:'Page.frameNavigated',params:{frame:{id:'f'}}},{method:'Page.javascriptDialogOpening'},{method:'Page.javascriptDialogClosed'}, {method:'Target.detachedFromTarget',params:{}},{method:'Inspector.detached'},{method:'Chariox.browserDisconnected'}])
  assert.equal(stateChangingEvent(message),true,message.method);
 for(const message of [{method:'Target.targetInfoChanged',params:worker},{method:'Target.targetCreated',params:{targetInfo:{type:'iframe'}}},{method:'Page.frameNavigated',params:{frame:{id:'f',parentId:'p'}}},
  {method:'Page.frameStartedLoading',params:{}},{method:'Page.frameStoppedLoading',params:{}},{method:'Page.loadEventFired',params:{}},
  {method:'Page.screencastFrame'},{method:'Network.requestWillBeSent'},{method:'Runtime.consoleAPICalled'},{method:'DOM.childNodeInserted'},{method:'Page.frameResized'}])
  assert.equal(stateChangingEvent(message),false,message.method);
});
test('655 the controller\'s own detach from a frame renderer (a card reading geometry inside a challenge frame) wakes no state read',()=>{
 const connection={};
 const detached={method:'Target.detachedFromTarget',params:{sessionId:'frame-session',targetId:'frame'}};
 assert.equal(stateChangingEvent(detached,connection),true,'an unexpected detach still wakes');
 expectDetach(connection,'frame-session');
 assert.equal(stateChangingEvent(detached,connection),false,'the controller asked for this detach');
 assert.equal(stateChangingEvent(detached,connection),true,'only once: a later detach of the same session wakes');
 for(let i=0;i<2000;i++)expectDetach(connection,'s'+i);
 assert.ok(connection.expectedDetaches.size<=1024,'bounded');
});
test('row 1449: expectDetach evicts oldest entries without wiping active detaches, and wait clamps >32-bit delays', async () => {
 const connection = {};
 for (let i = 0; i < 1024; i++) expectDetach(connection, `old-${i}`);
 expectDetach(connection, 'active-newest');
 assert.equal(connection.expectedDetaches.size, 1024);
 assert.equal(stateChangingEvent({ method: 'Target.detachedFromTarget', params: { sessionId: 'old-1023' } }, connection), false, 'recent active detach must not be wiped at cap');
 assert.equal(stateChangingEvent({ method: 'Target.detachedFromTarget', params: { sessionId: 'active-newest' } }, connection), false);
 assert.equal(stateChangingEvent({ method: 'Target.detachedFromTarget', params: { sessionId: 'old-0' } }, connection), true, 'oldest entry is evicted first');

 // Infinity / >2^31-1 ms wait must not overflow setTimeout and fire immediately in 1 ms.
 const signal = new StateSignal();
 const abort = new AbortController();
 let settled = false;
 const wait = signal.wait(0, Infinity, abort.signal).then(v => { settled = true; return v; });
 await new Promise(r => setTimeout(r, 25));
 assert.equal(settled, false, 'Infinity wait must stay parked until notified or aborted');
 abort.abort();
 assert.equal(await wait, 0);
 assert.equal(signal.waiters.size, 0);
});
