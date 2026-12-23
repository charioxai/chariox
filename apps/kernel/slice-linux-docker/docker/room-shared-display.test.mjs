// MP-08/MP-10/MP-11: Room placement reuses the shared producer and 525 lifetime.
import test from 'node:test';
import {createHash} from 'node:crypto';
import assert from 'node:assert/strict';
import {RoomSharedDisplay} from './room-shared-display.mjs';
const policy={unknown:false,targets:[],values:[]};
const offer={op:'display_subscribe',observed_by:'room-lease-one',codecs:['avc1.420033'],bitrate:8000000,device_scale_factor:2};
function fixture(){
 let surface={surface_id:'slice:one',generation:'desktop-one',width:1920,height:1080},sources=0,closes=0,now=Date.now();
 const createSource=()=>{const source={closed:false,sample:()=>null,valid:()=>!source.closed,close:async()=>{source.closed=true;closes++}};return source};
 const display=new RoomSharedDisplay({binding:async()=>surface},{desktop:{createSource:async binding=>{assert.equal(binding,surface);sources++;return createSource()}},sessions:{now:()=>now,clock:()=>now}});
 const request=params=>display.request({...params,policy});
 return {display,request,counts:()=>({sources,closes}),replace:()=>{surface={...surface,generation:'desktop-two'}},advance:ms=>now+=ms,syncClock:()=>{now=Date.now()}};
}
test('MP-08 Room display binds the existing desktop; two leases share its protected source',async()=>{
 const f=fixture();try{
  const a=await f.request(offer),b=await f.request({...offer,observed_by:'room-lease-two'});
  assert.equal(a.source.surface_id,'slice:one');assert.equal(a.source.width,1920);assert.equal(a.device_scale_factor,2);
  assert.equal(f.counts().sources,1);
  await assert.rejects(f.request({op:'display_attach',subscription_id:a.subscription_id,generation:a.generation,observed_by:'room-lease-two'}));
  await f.request({op:'unsubscribe',subscription_id:a.subscription_id,generation:a.generation,observed_by:'room-lease-one'});
  assert.equal(f.counts().closes,0);
  await f.request({op:'unsubscribe',subscription_id:b.subscription_id,generation:b.generation,observed_by:'room-lease-two'});
  assert.equal(f.counts().closes,1);
 }finally{await f.display.close()}
});
test('MP-11 Room Actions remain the only input authority and unknown protection refuses before capture',async()=>{
 const f=fixture();try{
  for(const op of ['input','takeover','release','start','launch_application'])await assert.rejects(f.request({...offer,op}));
  await assert.rejects(f.display.request({...offer,policy:{...policy,unknown:true}}));assert.equal(f.counts().sources,0);
 }finally{await f.display.close()}
});
test('MP-08 Room resumes through shared 525 sessions with a fresh delivery id and the same producer',async()=>{
 const f=fixture();try{
  const a=await f.request(offer);
  const command={subscription_id:a.subscription_id,generation:a.generation,observed_by:'room-lease-one'};
  await f.request({...command,op:'display_suspend'});f.advance(1000);
  const b=await f.request({...command,op:'display_resume'});
  assert.equal(b.resumed,true);assert.notEqual(b.subscription_id,a.subscription_id);assert.equal(f.counts().sources,1);
  await assert.rejects(f.request({...command,op:'display_attach'}));
  await f.request({...command,subscription_id:b.subscription_id,op:'display_attach'});
 }finally{await f.display.close()}
});
test('MP-11 Room surface replacement or protection changes retire old credits and resume hints',async()=>{
 for(const change of ['surface','policy','expired']){
  const f=fixture();try{
   const a=await f.request(offer),command={subscription_id:a.subscription_id,generation:a.generation,observed_by:'room-lease-one'};
   await f.request({...command,op:'display_suspend'});
   if(change==='surface')f.replace();if(change==='expired')f.advance(5000);
   await assert.rejects(f.display.request({...command,op:'display_resume',policy:change==='policy'?{...policy,targets:[{kind:'native',value_hash:'changed'}]}:policy}));
  }finally{await f.display.close()}
 }
});

test('MP-11 Room desktop target comes from the bound worker observation, never a viewer crop',async()=>{
 const f=fixture();try{
  for(const target of [{kind:'desktop',surface_id:'slice:foreign',generation:'desktop-one'},{kind:'desktop',surface_id:'slice:one',generation:'stale'},{kind:'region',binding_id:'foreign'}])await assert.rejects(f.request({...offer,target}));
  assert.equal(f.counts().sources,0);
  const result=await f.request({...offer,target:{kind:'desktop',surface_id:'slice:one',generation:'desktop-one'}});assert.equal(result.source.surface_id,'slice:one');
 }finally{await f.display.close()}
});

test('MP-08/MP-10/MP-11 535 registration resumes and attaches through the sole 525 session authority',async()=>{
 const f=fixture();try{
  const old=await f.request({...offer,lease_id:'room-display-'+'a'.repeat(32),observed_by:'room-display-'+'a'.repeat(32)});
  await f.request({op:'display_attach',subscription_id:old.subscription_id,observed_by:old.subscription_id,generation:old.generation});
  f.syncClock();
  const resumed=await f.request({op:'display_resume_attach',subscription_id:old.subscription_id,observed_by:old.subscription_id,generation:old.generation});
  assert.equal(resumed.resumed,true);assert.notEqual(resumed.subscription_id,old.subscription_id);
  assert.deepEqual(f.counts(),{sources:1,closes:0});
  const stream=f.display.displays.get(resumed.subscription_id);assert.equal(stream.observed_by,resumed.subscription_id);assert.equal(stream.suspended,false);
  await assert.rejects(f.request({op:'display_resume_attach',subscription_id:old.subscription_id,observed_by:old.subscription_id,generation:old.generation}));
  await f.request({op:'display_attach',subscription_id:resumed.subscription_id,observed_by:resumed.subscription_id,generation:resumed.generation});
 }finally{await f.display.close()}
});

// MP-08/MP-10/MP-11: anonymous numeric delivery markers join a worker's
// queued request, producer wait and first frame without recording identities.
test('MP-08/MP-10/MP-11 worker trace joins each viewer and resumed delivery without authority data',async()=>{
 const f=fixture(),events=[];let flushes=0;f.display.timing.event=(stage,fields)=>events.push({stage,...fields});f.display.timing.flush=()=>flushes++;
 f.display.display.createProducer=()=>({feedback(){},invalidate(){},close:async()=>{},waitReady:async()=>{},take:()=>({motion:true,width:1920,height:1080,data_base64:'protected-sample',encoded:{key:true,data_base64:'AAAA'}})});
 try{
  const a=await f.request(offer),b=await f.request({...offer,observed_by:'private-viewer-two'});
  for(const [binding,owner] of [[a,offer.observed_by],[b,'private-viewer-two']]){
   await f.request({op:'display_attach',subscription_id:binding.subscription_id,observed_by:owner,generation:1});
   for(const after_sequence of [0,1])await f.request({op:'screenshot',subscription_id:binding.subscription_id,observed_by:owner,generation:1,after_sequence,push:{reset:false,congested:false}});
  }
  f.syncClock();
  const resumed=await f.request({op:'display_resume_attach',subscription_id:a.subscription_id,observed_by:offer.observed_by,generation:1});
  await f.request({op:'screenshot',subscription_id:resumed.subscription_id,observed_by:offer.observed_by,generation:1,after_sequence:0,push:{reset:true,congested:false}});
  const join=id=>Number(createHash('sha256').update(id).digest().readBigUInt64BE(0)>>12n);
  const subscriptions=events.filter(e=>e.stage==='room_display_subscribed');
  assert.deepEqual(subscriptions.map(e=>[e.viewer,e.delivery,e.stream_join]),[[1,1,join(a.subscription_id)],[2,1,join(b.subscription_id)]],'MP-10 concurrent initial opens need an exact opaque stream join, never order inference');
  const recoveries=events.filter(e=>e.stage==='room_display_resumed');
  assert.deepEqual(recoveries.map(e=>[e.viewer,e.delivery,e.stream_join]),[[1,2,join(resumed.subscription_id)]],'MP-10 a resumed delivery joins its fresh public stream hint to the same anonymous viewer');
  assert.notEqual(recoveries[0].stream_join,subscriptions[0].stream_join);
  const first=events.filter(e=>e.stage==='desktop_delivery_first_frame');
  assert.deepEqual(first.map(e=>[e.viewer,e.delivery,e.sequence]),[[1,1,1],[2,1,1],[1,2,1]],'MP-10 anonymous worker first-frame joins missing');
  const outgoing=events.filter(e=>e.stage==='desktop_frame_out'&&e.sequence===1);
  assert.deepEqual(outgoing.map(e=>[e.viewer,e.delivery,e.sequence]),first.map(e=>[e.viewer,e.delivery,e.sequence]),'MP-10 every first outgoing frame must join its anonymous viewer and delivery');
  for(const stage of ['room_display_queue','room_display_binding','room_display_operation','desktop_producer_wait','desktop_frame_build'])assert(events.some(e=>e.stage===stage),'MP-10 missing stage '+stage);
  for(const event of events)for(const [key,value]of Object.entries(event))if(key!=='stage'&&value!==undefined)assert(Number.isFinite(value),'MP-11 timing fields must be numeric');
  const text=JSON.stringify(events);for(const value of [a.subscription_id,b.subscription_id,resumed.subscription_id,'private-viewer-two'])assert(!text.includes(value));
 }finally{await f.display.close()}
 assert.equal(flushes,1,'MP-10 shutdown must flush the last worker delivery markers');
});

// MP-08/MP-10: an idle producer wait of one viewer's frame pump must not hold
// the Room queue, or a recovering viewer waits behind every other pump.
test('MP-08/MP-10 one viewer idle producer wait never delays another viewer or its own resume',async()=>{
 const f=fixture(),waiters=new Set(),wake=()=>{for(const done of waiters)done();waiters.clear()};
 f.display.display.createProducer=()=>({feedback(){},invalidate(){},close:async()=>{},take:()=>null,
  waitReady:()=>new Promise(resolve=>{waiters.add(resolve);setTimeout(resolve,400)}),wakeReady:wake});
 const within=async(promise,ms,label)=>{let timer;try{return await Promise.race([promise,new Promise((_,reject)=>{timer=setTimeout(()=>reject(Error(label)),ms)})])}finally{clearTimeout(timer)}};
 try{
  const a=await f.request(offer),b=await f.request({...offer,observed_by:'room-lease-two'});
  const pump=(binding,owner)=>f.request({op:'screenshot',subscription_id:binding.subscription_id,observed_by:owner,generation:1,after_sequence:0,push:{reset:false,congested:false}});
  for(const [binding,owner] of [[a,offer.observed_by],[b,'room-lease-two']])await f.request({op:'display_attach',subscription_id:binding.subscription_id,observed_by:owner,generation:1});
  const waitingA=pump(a,offer.observed_by),waitingB=pump(b,'room-lease-two');
  await new Promise(resolve=>setTimeout(resolve,20));
  f.syncClock();
  const resumed=await within(f.request({op:'display_resume_attach',subscription_id:a.subscription_id,observed_by:offer.observed_by,generation:1}),200,'resume queued behind idle producer waits');
  assert.equal(resumed.resumed,true);
  await within(f.request({op:'display_attach',subscription_id:b.subscription_id,observed_by:'room-lease-two',generation:1}),200,'attach queued behind an idle producer wait');
  await Promise.all([waitingA,waitingB]);
 }finally{await f.display.close()}
});

// Review (PR 1219, c#544): a Room display nobody watches must stop the worker's desktop source, keep its binding alive
// across the 60 s expiry, and show a real frame again once someone watches.
test('MP-08/MP-10 a parked Room display stops the shared source, renews its binding, and a capture resumes it',async()=>{
 const f=fixture();let producersClosed=0;
 f.display.display.createProducer=()=>({feedback(){},invalidate(){},close:async()=>{producersClosed++},waitReady:async()=>{},take:()=>({motion:true,width:1920,height:1080,data_base64:'protected-sample',encoded:{key:true,data_base64:'AAAA'}})});
 try{
  const a=await f.request(offer),b=await f.request({...offer,observed_by:'room-lease-two'});
  const owners=new Map([[a.subscription_id,offer.observed_by],[b.subscription_id,'room-lease-two']]);
  const capture=(binding,after_sequence)=>f.request({op:'screenshot',subscription_id:binding.subscription_id,observed_by:owners.get(binding.subscription_id),generation:1,after_sequence,push:{reset:true,congested:false}});
  const park=binding=>f.request({op:'display_park',subscription_id:binding.subscription_id,observed_by:owners.get(binding.subscription_id),generation:1});
  assert.notEqual((await capture(a,0)).display_frame,null);await capture(b,0);
  assert.deepEqual(f.counts(),{sources:1,closes:0});
  assert.equal((await park(a)).parked,true);
  assert.deepEqual(f.counts(),{sources:1,closes:0},'another lease still watches: the source keeps running');
  await park(b);
  assert.deepEqual(f.counts(),{sources:1,closes:1},'the last watching lease stopped the source');assert.equal(producersClosed,2);
  for(const binding of [a,b])f.display.displays.get(binding.subscription_id).expires=Date.now()+1000;
  await park(a);await park(b);
  for(const binding of [a,b])assert.ok(f.display.displays.get(binding.subscription_id).expires>Date.now()+55000,'a park renews the 60 s binding expiry');
  assert.deepEqual(f.counts(),{sources:1,closes:1},'periodic parks never restart the source');
  const frame=await capture(a,0);
  assert.notEqual(frame.display_frame,null,'watching again yields a real frame');assert.deepEqual(f.counts(),{sources:2,closes:1});
 }finally{await f.display.close()}
});

test('Row 1449: surface switch clears expiry timers, expiry errors stay handled, and concurrent close() runs once',async()=>{
 // 1. Surface replacement clears old stream expiry timers.
 {
  const f=fixture();
  try{
   await f.request(offer);
   assert.equal(f.display.timers.size,1);
   f.replace();
   await assert.rejects(f.request({op:'display_attach',subscription_id:'stale',generation:1,observed_by:offer.observed_by}));
   assert.equal(f.display.timers.size,0,'surface replacement must clear old expiry timers');
  }finally{await f.display.close()}
 }

 // 2. Concurrent close() callers share teardown and flush timing only once.
 {
  const f=fixture();
  await f.request(offer);
  let flushes=0,displayCloses=0,unblockClose;
  f.display.timing.flush=()=>{flushes++;};
  const origClose=f.display.display.close.bind(f.display.display);
  f.display.display.close=async()=>{
   displayCloses++;
   await new Promise(resolve=>{unblockClose=resolve;});
   return origClose();
  };
  let c1Done=false,c2Done=false;
  const p1=f.display.close().then(()=>{c1Done=true;});
  const p2=f.display.close().then(()=>{c2Done=true;});
  await new Promise(r=>setImmediate(r));
  await new Promise(r=>setImmediate(r));
  assert.equal(c1Done,false);
  assert.equal(c2Done,false);
  unblockClose();
  await Promise.all([p1,p2]);
  assert.equal(displayCloses,1,'concurrent close() must close underlying DesktopDisplay once');
  assert.equal(flushes,1,'concurrent close() must flush timing once');
 }

 // 3. Expiry timer swallows removeDisplay rejection instead of emitting unhandledRejection.
 {
  const f=fixture();
  const unhandled=[];
  const onUnhandled=reason=>unhandled.push(reason);
  process.on('unhandledRejection',onUnhandled);
  try{
   const a=await f.request(offer);
   const stream=f.display.displays.get(a.subscription_id);
   f.display.removeDisplay=async()=>{throw new Error('expiry teardown failed');};
   stream.expires=Date.now()+5;
   f.display.armDisplayExpiry(stream);
   await new Promise(r=>setTimeout(r,30));
   assert.equal(unhandled.length,0,'expiry timer must not emit unhandledRejection');
  }finally{
   process.off('unhandledRejection',onUnhandled);
   await f.display.close();
  }
 }
});
