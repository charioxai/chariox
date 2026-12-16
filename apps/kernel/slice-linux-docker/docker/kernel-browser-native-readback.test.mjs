// MP-08/MP-10/MP-11: retired captures do not become ownership failures or start workers.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,rm,mkdir} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {OwnedDisplay} from './kernel-browser-owned-display.mjs';
import {LinuxCapture} from './kernel-browser-native.mjs';
import {startNativeReadback,attachNativeWorkerHooks} from './kernel-browser-native-readback.mjs';
import {CapturePresentationFence} from './browser-capture-presentation.mjs';

async function displayFixture(run){
 const root=await mkdtemp(path.join(tmpdir(),'native-readback-')),display=new OwnedDisplay(root);
 try{await display.start();await run(display,root);}finally{await display.close();await rm(root,{recursive:true,force:true});}
}

test('MP-11 unowned displays and unsafe PIDs remain ownership failures',async()=>{
 await assert.rejects(startNativeReadback({display:{},valid:()=>false,pid:process.pid},{}),error=>error.code===undefined&&/source not owned/.test(error.message));
 await displayFixture(async display=>{
  for(const pid of [undefined,0,1,-1,NaN,2.1])await assert.rejects(startNativeReadback({display,valid:()=>false,pid},{}),error=>error.code===undefined&&/source not owned/.test(error.message));
 });
});

test('MP-08/MP-10 owned readback retired before startup cannot launch a worker',async()=>{
 await displayFixture(async display=>{
  const capture={display,pid:process.pid,valid:()=>false};
  await assert.rejects(startNativeReadback(capture,{}),/source not owned/);
  assert.equal(capture.child,undefined,'no worker is launched for the retired source');
 });
});

test('MP-08/MP-10 readback rechecks retirement after asynchronous codec setup before spawning',async()=>{
 await displayFixture(async(display,root)=>{
  const names=['CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER','CHARIOX_BROWSER_DISPLAY_PACKET_ROOT','CHARIOX_BROWSER_DISPLAY_CODEC_ROOT','CHARIOX_BROWSER_DISPLAY_OPENH264','CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER'];
  const previous=new Map(names.map(name=>[name,process.env[name]]));
  const capture=new LinuxCapture({display,pid:process.pid,policy:{},allowed:()=>true});
  try{
   process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER='/bin/true';
   process.env.CHARIOX_BROWSER_DISPLAY_PACKET_ROOT=root;
   process.env.CHARIOX_BROWSER_DISPLAY_CODEC_ROOT=path.join(root,'codecs');
   delete process.env.CHARIOX_BROWSER_DISPLAY_OPENH264;delete process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER;
   capture.poolRoot=path.join(root,'pool');await mkdir(capture.poolRoot);
   let current=true;capture.valid=()=>current&&!capture.closed;
   queueMicrotask(()=>{current=false;});
   await assert.rejects(startNativeReadback(capture,{width:2,height:2}),/source not owned/);
   assert.equal(capture.child,undefined,'only the codec probe may run; the retired readback never starts');
  }finally{
   await capture.close();
   for(const[name,value]of previous){if(value===undefined)delete process.env[name];else process.env[name]=value;}
  }
 });
});

test('row 532: attachNativeWorkerHooks fails closed on nativeArm, nativeGrant, and nativeUntargeted while presentationFence is open',async()=>{
 let clock=1000;
 const fence=new CapturePresentationFence(()=>clock);
 const calls={arm:0,grant:0};
 const capture={
  connection:{presentationFence:fence},
  regions:{tracker:()=>({targets:false})},
  nativeWorker:{
   auto:{generation:1},
   request:async()=>({ok:true}),
   retire(){},delivered(){},commit(){},retireState(){},autoEntry(){},takeAuto(){},
   arm(record){calls.arm++;return {generation:1,...record};},
   grant(lease){calls.grant++;return {token:'tok',generation:lease.generation};},
  },
 };
 const raw={serial:1};
 attachNativeWorkerHooks(capture,raw,{},()=>clock);
 assert.equal(raw.nativeUntargeted(),true,'untargeted allowed when fence is stable');
 assert.ok(raw.nativeArm({encoder:'e1',bitrate:1_000_000,reduced:false,until_ms:1500}),'arm allowed when fence is stable');
 assert.ok(raw.nativeGrant({generation:1}),'grant allowed when fence is stable');
 assert.equal(calls.arm,1);assert.equal(calls.grant,1);

 let releaseCapture,releaseRestore;
 const pending=fence.run(
  ()=>new Promise(r=>{releaseCapture=r;}),
  ()=>new Promise(r=>{releaseRestore=r;}),
 );
 assert.equal(raw.nativeUntargeted(),false,'untargeted must fail closed while capture is open');
 assert.equal(raw.nativeArm({encoder:'e1',bitrate:1_000_000,reduced:false,until_ms:1500}),null,'arm must fail closed while capture is open');
 assert.equal(raw.nativeGrant({generation:1}),null,'grant must fail closed while capture is open');
 assert.equal(calls.arm,1);assert.equal(calls.grant,1);

 clock=1050;releaseCapture();await Promise.resolve();
 assert.equal(raw.nativeUntargeted(),false,'untargeted must stay closed during restoration');
 assert.equal(raw.nativeArm({encoder:'e1',bitrate:1_000_000,reduced:false,until_ms:1500}),null,'arm must stay closed during restoration');
 assert.equal(raw.nativeGrant({generation:1}),null,'grant must stay closed during restoration');

 clock=1100;releaseRestore();await pending;
 clock=1105;
 assert.equal(raw.nativeUntargeted(),true,'untargeted resumes after fence restores');
 assert.ok(raw.nativeArm({encoder:'e1',bitrate:1_000_000,reduced:false,until_ms:1500}),'arm resumes after fence restores');
 assert.ok(raw.nativeGrant({generation:1}),'grant resumes after fence restores');
 assert.equal(calls.arm,2);assert.equal(calls.grant,2);
});
