// MD-DISPLAY-02/04: input does not wait on capture/encode/pacing settlement.
import test from 'node:test';
import assert from 'node:assert/strict';
import {PassThrough} from 'node:stream';
import {BrowserControllerStdioServer} from './browser-controller.mjs';
import {scheduleHostRequest} from './kernel-browser-host.mjs';
for(const method of ['host.browser','host.computer'])test('MP-08/MP-10/MP-11 '+method+' input progresses while display work is held; shutdown awaits ownership',async()=>{
 const input=new PassThrough(),output=new PassThrough();let release,started;
 const captureStarted=new Promise(r=>started=r),hold=new Promise(r=>release=r);
 const replies=[];let stop;
 const stopped=new Promise(r=>stop=r);
 output.on('data',b=>{for(const line of b.toString().trim().split('\n'))if(line){const reply=JSON.parse(line);replies.push(reply.id);if(reply.id===2)stop()}});
 const server=new BrowserControllerStdioServer({input,output,scheduleRequest:scheduleHostRequest,handleRequest:async request=>{
  if(request.id===1){started();await hold}return {id:request.id,ok:true,result:{}};
 }});
 const running=server.run();
 input.write(JSON.stringify({id:1,method,params:{op:'screenshot',display_subscription_id:'s'}})+'\n');await captureStarted;
 input.write(JSON.stringify({id:2,method,params:{op:'input',tab_id:'t'}})+'\n');
 const early=await Promise.race([stopped.then(()=>true),new Promise(r=>setTimeout(()=>r(false),50))]);
 // Always release ownership before asserting, so RED tests clean up as well.
 input.end();release();await running;assert.equal(early,true);assert.deepEqual(replies,[2,1]);
});

// MP-08/MP-10: the Browser view drops its native preview with an unsubscribe right after a navigation paints, and releasing
// the compositor takes seconds: the owner's first click and keys must not queue behind it in the controller.
test('MP-08/MP-10 person input progresses while a display unsubscribe releases its compositor',async()=>{
 const input=new PassThrough(),output=new PassThrough();let release,started,completed;
 const began=new Promise(r=>started=r),hold=new Promise(r=>release=r),inputDone=new Promise(r=>completed=r);
 output.on('data',b=>{for(const line of b.toString().trim().split('\n'))if(line&&JSON.parse(line).id===2)completed()});
 const server=new BrowserControllerStdioServer({input,output,scheduleRequest:scheduleHostRequest,handleRequest:async request=>{
  if(request.id===1){started();await hold}return {id:request.id,ok:true,result:{}};
 }});
 const running=server.run();
 input.write(JSON.stringify({id:1,method:'host.browser',params:{op:'unsubscribe',subscription_id:'s',generation:1}})+'\n');await began;
 input.write(JSON.stringify({id:2,method:'host.browser',params:{op:'input',tab_id:'t'}})+'\n');
 const early=await Promise.race([inputDone.then(()=>true),new Promise(r=>setTimeout(()=>r(false),50))]);
 input.end();release();await running;assert.equal(early,true,'input waited behind the unsubscribe');
});

// A Vault fill waits until the viewers' waits end: ending them must not queue behind the operation in front of it.
test('ending the viewer waits never queues behind a browser operation',()=>{
 assert.deepEqual(scheduleHostRequest({method:'host.end_waits',params:{}},null),{kind:'bridge'});
});

// MP-08/MP-10/MP-11: a resource-heavy mirror read must not park native input.
test('MP-08/MP-10/MP-11 Computer input progresses during held Browser mirror observation',async()=>{
 const input=new PassThrough(),output=new PassThrough();let release,started,completed;
 const began=new Promise(r=>started=r),hold=new Promise(r=>release=r),inputDone=new Promise(r=>completed=r);
 output.on('data',b=>{for(const line of b.toString().trim().split('\n'))if(line&&JSON.parse(line).id===2)completed()});
 const server=new BrowserControllerStdioServer({input,output,scheduleRequest:scheduleHostRequest,handleRequest:async request=>{
  if(request.id===1){started();await hold}return {id:request.id,ok:true,result:{}};
 }});
 const running=server.run();
 input.write(JSON.stringify({id:1,method:'host.browser',params:{op:'mirror_next',subscription_id:'mirror',generation:1}})+'\n');await began;
 input.write(JSON.stringify({id:2,method:'host.computer',params:{op:'input',surface_id:'s',generation:'g'}})+'\n');
 const early=await Promise.race([inputDone.then(()=>true),new Promise(r=>setTimeout(()=>r(false),50))]);
 input.end();release();await running;assert.equal(early,true,'mirror observation blocked native input');
});


test('MP-08/MP-10/MP-11 an owned visible-page startup never parks native input',async()=>{
 const input=new PassThrough(),output=new PassThrough();let release,started,completed;
 const began=new Promise(r=>started=r),hold=new Promise(r=>release=r),inputDone=new Promise(r=>completed=r);
 const browser={canReconcileConcurrently:()=>true};
 output.on('data',b=>{for(const line of b.toString().trim().split('\n'))if(line&&JSON.parse(line).id===2)completed()});
 const server=new BrowserControllerStdioServer({input,output,scheduleRequest:request=>scheduleHostRequest(request,browser,{},true),handleRequest:async request=>{
  if(request.id===1){started();await hold}return {id:request.id,ok:true,result:{}};
 }});
 const running=server.run();
 input.write(JSON.stringify({id:1,method:'host.browser',params:{op:'display_subscribe',tab_id:'t',generation:1}})+'\n');await began;
 input.write(JSON.stringify({id:2,method:'host.browser',params:{op:'input',tab_id:'t'}})+'\n');
 const early=await Promise.race([inputDone.then(()=>true),new Promise(r=>setTimeout(()=>r(false),100))]);
 input.end();release();await running;assert.equal(early,true,'input waited behind the first protected native sample');
});
test('MP-08/MP-10/MP-11 legacy resize and unapplied viewport startup retain their barrier',()=>{
 const request={method:'host.browser',params:{op:'display_subscribe',tab_id:'t'}};
 assert.deepEqual(scheduleHostRequest(request,{canReconcileConcurrently:()=>true},{},false),{kind:'barrier'});
 assert.deepEqual(scheduleHostRequest(request,{canReconcileConcurrently:()=>false},{},true),{kind:'barrier'});
});

for(const method of ['host.browser.retire_input','host.browser.retire_observer'])test('MP-08/MP-10/MP-11 '+method+' is not queued behind a running browser operation',async()=>{
 const input=new PassThrough(),output=new PassThrough();let release,started,completed;
 const began=new Promise(r=>started=r),hold=new Promise(r=>release=r),retired=new Promise(r=>completed=r);
 output.on('data',b=>{for(const line of b.toString().trim().split('\n'))if(line&&JSON.parse(line).id===2)completed()});
 const server=new BrowserControllerStdioServer({input,output,scheduleRequest:scheduleHostRequest,handleRequest:async request=>{
  if(request.id===1){started();await hold}return {id:request.id,ok:true,result:{}};
 }});
 const running=server.run();
 input.write(JSON.stringify({id:1,method:'host.browser',params:{op:'navigate',tab_id:'t'}})+'\n');await began;
 input.write(JSON.stringify({id:2,method,params:{observer:'terminal:a',tab_id:'t',except:'terminal:b',epoch:1}})+'\n');
 const early=await Promise.race([retired.then(()=>true),new Promise(r=>setTimeout(()=>r(false),100))]);
 input.end();release();await running;assert.equal(early,true,'the retirement waited behind the running operation');
});

// MP-08/MP-10: the page cursor under the pointer waits for the renderer; a held read must not park input,
// navigation or the dialog dismissal behind it.
test('MP-08/MP-10 input and dialog handling progress while a pointer cursor read is held',async()=>{
 const input=new PassThrough(),output=new PassThrough();let release,started;
 const began=new Promise(r=>started=r),hold=new Promise(r=>release=r);
 const replies=[];let done;const finished=new Promise(r=>done=r);
 output.on('data',b=>{for(const line of b.toString().trim().split('\n'))if(line){replies.push(JSON.parse(line).id);if(replies.includes(2)&&replies.includes(3))done()}});
 const server=new BrowserControllerStdioServer({input,output,scheduleRequest:scheduleHostRequest,handleRequest:async request=>{
  if(request.id===1){started();await hold}return {id:request.id,ok:true,result:{}};
 }});
 const running=server.run();
 input.write(JSON.stringify({id:1,method:'host.browser',params:{op:'pointer_cursor',tab_id:'t',x:1,y:1}})+'\n');await began;
 input.write(JSON.stringify({id:2,method:'host.browser',params:{op:'input',tab_id:'t'}})+'\n');
 input.write(JSON.stringify({id:3,method:'host.browser',params:{op:'dialog',tab_id:'t'}})+'\n');
 const early=await Promise.race([finished.then(()=>true),new Promise(r=>setTimeout(()=>r(false),50))]);
 input.end();release();await running;assert.equal(early,true,'a held cursor read blocked input or dialog handling');
});

// Row 1066: switching to an uncached tab sends mirror_subscribe (wire 2) concurrently with show_tab.
// mirror_subscribe runs on the bridge lane when the browser can reconcile concurrently so it never
// stalls behind a show_tab reconcile on the serial barrier lane.
test('Row 1066: mirror_subscribe wire 2 uses bridge lane and does not stall behind show_tab', async () => {
 const browser = { canReconcileConcurrently: () => true };
 assert.deepEqual(
  scheduleHostRequest({ method: 'host.browser', params: { op: 'mirror_subscribe', tab_id: 't', wire: 2 } }, browser),
  { kind: 'bridge' },
 );
 assert.deepEqual(
  scheduleHostRequest({ method: 'host.browser', params: { op: 'mirror_subscribe', tab_id: 't', wire: 1 } }, browser),
  { kind: 'barrier' },
 );
 assert.deepEqual(
  scheduleHostRequest({ method: 'host.browser', params: { op: 'mirror_subscribe', tab_id: 't', wire: 2 } }, { canReconcileConcurrently: () => false }),
  { kind: 'barrier' },
 );
 const input = new PassThrough(), output = new PassThrough();
 let releaseShow, startedShow, mirrorDone;
 const showBegan = new Promise(r => { startedShow = r; });
 const showHold = new Promise(r => { releaseShow = r; });
 const mirrorReplied = new Promise(r => { mirrorDone = r; });
 output.on('data', b => {
  for (const line of b.toString().trim().split('\n')) {
   if (line && JSON.parse(line).id === 2) mirrorDone();
  }
 });
 const server = new BrowserControllerStdioServer({
  input, output,
  scheduleRequest: request => scheduleHostRequest(request, browser),
  handleRequest: async request => {
   if (request.id === 1) { startedShow(); await showHold; }
   return { id: request.id, ok: true, result: {} };
  },
 });
 const running = server.run();
 input.write(JSON.stringify({ id: 1, method: 'host.browser', params: { op: 'show_tab', tab_id: 't', generation: 1 } }) + '\n');
 await showBegan;
 input.write(JSON.stringify({ id: 2, method: 'host.browser', params: { op: 'mirror_subscribe', tab_id: 't', generation: 1, wire: 2 } }) + '\n');
 const early = await Promise.race([mirrorReplied.then(() => true), new Promise(r => setTimeout(() => r(false), 100))]);
 input.end(); releaseShow(); await running;
 assert.equal(early, true, 'mirror_subscribe wire 2 must not wait behind show_tab');
});
