// MD-DISPLAY-02/04: document-bound encoder failure and lifetime ownership.
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import {BrowserEncoder} from './kernel-browser-webcodecs.mjs';
function fixture(){
 const calls=[];let document='doc1',fail=false,held,unreachableUrl;
 const connection={async send(method,params){calls.push({method,params});if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'frame',loaderId:document,...unreachableUrl&&{url:'chrome-error://chromewebdata/',unreachableUrl}}}};if(method==='Page.createIsolatedWorld')return {executionContextId:calls.length};if(method==='Runtime.callFunctionOn'&&params.awaitPromise){if(held)await held;if(fail)return {exceptionDetails:{}};return {result:{value:{data_base64:'AA==',key:true}}}}return {}}};
 const fallback={calls:[],async encode(...args){this.calls.push(args);return {data_base64:'AQ==',key:true}},async close(){this.closed=true}};
 return {encoder:new BrowserEncoder({async resolvePageTarget(){return {connection,sessionId:'session'}}},'target',fallback),calls,fallback,setDoc:d=>document=d,setFail:()=>fail=true,setHeld:h=>held=h,setUnreachable:u=>unreachableUrl=u};
}
test('MD-DISPLAY isolated encoder is document bound and falls back with independent key',async()=>{const f=fixture();await f.encoder.encode('AA==',4000000);f.setDoc('doc2');await f.encoder.encode('AA==',4000000);assert.equal(f.calls.filter(c=>c.method==='Page.createIsolatedWorld').length,2);assert.equal(f.calls.find(c=>c.method==='Page.createIsolatedWorld').params.grantUniveralAccess,false);f.setFail();await f.encoder.encode('AA==',4000000,false);assert.equal(f.fallback.calls[0][2],true);await f.encoder.close();assert.equal(f.fallback.closed,true)});
test('MD-DISPLAY a Chrome error page starts no worker, takes the software encoder with a key, and the next page uses the browser codec again',async()=>{
 const f=fixture();await f.encoder.encode('AA==',4000000);f.setDoc('error-doc');f.setUnreachable('https://example.test/status/500');
 await f.encoder.encode('AA==',4000000,false);
 assert.equal(f.calls.filter(c=>c.method==='Page.createIsolatedWorld').length,1,'no isolated world, so no worker, in the error page');
 assert.equal(f.fallback.calls.length,1);assert.equal(f.fallback.calls[0][2],true);
 f.setDoc('doc2');f.setUnreachable(undefined);await f.encoder.encode('AA==',4000000);
 assert.equal(f.calls.filter(c=>c.method==='Page.createIsolatedWorld').length,2);assert.equal(f.fallback.calls.length,1);
});
test('MD-DISPLAY close retires an awaited encoder result and queue stays bounded',async()=>{const f=fixture();let release;f.setHeld(new Promise(r=>release=r));const job=f.encoder.encode('AA==',4000000);await new Promise(r=>setImmediate(r));await assert.rejects(f.encoder.encode('AA==',4000000),/busy/);await f.encoder.close();release();await assert.rejects(job,/closed/);assert.equal(f.fallback.calls.length,0)});
test('MD-DISPLAY browser callback errors reject awaited encode, not an unhandled callback',async()=>{const f=fixture();await f.encoder.encode('AA==',4000000);const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;let opts;const bitmap={width:8,height:8,close(){}};const scope={setTimeout,clearTimeout,atob,btoa,Blob,Uint8Array,performance,createImageBitmap:async()=>bitmap,VideoFrame:class{close(){}},VideoEncoder:class{static async isConfigSupported(){return {supported:true}}constructor(o){opts=o}configure(){}encode(){queueMicrotask(()=>opts.output({byteLength:4,copyTo(){throw Error('callback')}}))}close(){}}};vm.runInNewContext(install,scope);await assert.rejects(scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'vp09.00.40.08',reset:true}),/callback/);scope.charioxDisplayCodec.close();await f.encoder.close()});
test('MD-DISPLAY fixed isolated worker rejects callback/close and never accepts overlapping work',async()=>{const f=fixture();await f.encoder.encode('AA==',4000000);const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;let worker;const scope={setTimeout,clearTimeout,Blob,URL:{createObjectURL(){return 'blob:owned-fixture'},revokeObjectURL(){}},Worker:class{constructor(){worker=this}postMessage(value){this.sent=value}terminate(){this.closed=true}}};vm.runInNewContext(install,scope);const codec=scope.charioxDisplayCodec;const first=codec.encode({image:'AA=='});await assert.rejects(codec.encode({image:'AA=='}),/busy/);worker.onmessage({data:{id:worker.sent.id,result:{data_base64:'AA==',key:true}}});assert.equal((await first).key,true);const pending=codec.encode({image:'AA=='});codec.close();await assert.rejects(pending,/failed/);assert.equal(worker.closed,true);worker.onmessage({data:{id:worker.sent.id,result:{data_base64:'AQ==',key:true}}});await f.encoder.close()});

test('MD-DISPLAY two viewers own distinct codec worlds, dependency chains and teardown',async()=>{
 const worlds=new Map(),scopes=new Map();let id=0;
 const connection={async send(method,p){
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'frame',loaderId:'doc'}}};
  if(method==='Page.createIsolatedWorld'){if(!worlds.has(p.worldName))worlds.set(p.worldName,++id);return {executionContextId:worlds.get(p.worldName)}}
  if(method==='Runtime.evaluate'){scopes.set(p.contextId,{frames:0,closed:false});return {}}
  if(method==='Runtime.callFunctionOn'){
   const s=scopes.get(p.executionContextId);
   if(!p.awaitPromise){s.closed=true;return {}}
   if(s.closed)return {exceptionDetails:{}};
   return {result:{value:{data_base64:Buffer.from(String(++s.frames)).toString('base64'),key:s.frames===1}}};
  }return {};
 }};
 const browser={async resolvePageTarget(){return {connection,sessionId:'shared-session'}}};
 const fallback=()=>({encode(){throw Error('two viewers must not fallback')},close:async()=>{}});
 const a=new BrowserEncoder(browser,'target',fallback()),b=new BrowserEncoder(browser,'target',fallback());
 try{
  assert.equal((await a.encode('AA==',2000000,true)).key,true);
  assert.equal((await b.encode('AA==',2000000,true)).key,true);
  assert.equal(Buffer.from((await a.encode('AA==',2000000)).data_base64,'base64').toString(),'2');
  assert.equal(Buffer.from((await b.encode('AA==',2000000)).data_base64,'base64').toString(),'2');
  assert.equal(worlds.size,2);await a.close();
  assert.equal(Buffer.from((await b.encode('AA==',2000000)).data_base64,'base64').toString(),'3');
 }finally{await a.close();await b.close();assert([...scopes.values()].every(s=>s.closed))}
});

test('row 1218: isolated codec falls back to direct VideoEncoder when Trusted Types or CSP blocks new Worker(blob)',async()=>{
 const f=fixture();await f.encoder.encode('AA==',4000000);
 const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;
 let opts,revoked=0;
 const bitmap={width:8,height:8,close(){}};
 const scope={
  setTimeout,clearTimeout,atob,btoa,Blob,Uint8Array,performance,
  URL:{createObjectURL(){return 'blob:blocked-by-trusted-types'},revokeObjectURL(){revoked++}},
  Worker:class{constructor(){throw new TypeError("Failed to construct 'Worker': This document requires 'TrustedScriptURL' assignment.");}},
  createImageBitmap:async()=>bitmap,
  VideoFrame:class{close(){}},
  VideoEncoder:class{
   static async isConfigSupported(){return {supported:true}}
   constructor(o){opts=o}
   configure(){}
   encode(){queueMicrotask(()=>opts.output({type:'key',byteLength:3,copyTo(dst){dst.set([1,2,3])}}))}
   close(){}
  }
 };
 vm.runInNewContext(install,scope);
 assert.equal(revoked,1,'blob URL revoked even when Worker construction throws');
 assert.equal(await scope.charioxDisplayCodec.probe({codec:'avc1.420033',preferSoftware:true}),true);
 const encoded=await scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'avc1.420033',reset:true,preferSoftware:true});
 assert.equal(encoded.data_base64,'AQID');
 assert.equal(encoded.key,true);
 scope.charioxDisplayCodec.close();
 await f.encoder.close();
});

test('row 1218: isolated codec falls back to direct VideoEncoder when CSP worker-src fails worker asynchronously on startup',async()=>{
 const f=fixture();await f.encoder.encode('AA==',4000000);
 const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;
 let opts,terminated=false;
 const bitmap={width:8,height:8,close(){}};
 const scope={
  setTimeout,clearTimeout,atob,btoa,Blob,Uint8Array,performance,
  URL:{createObjectURL(){return 'blob:csp-worker-src'},revokeObjectURL(){}},
  Worker:class{
   postMessage(){queueMicrotask(()=>this.onerror?.(new Event('error')))}
   terminate(){terminated=true}
  },
  createImageBitmap:async()=>bitmap,
  VideoFrame:class{close(){}},
  VideoEncoder:class{
   static async isConfigSupported(){return {supported:true}}
   constructor(o){opts=o}
   configure(){}
   encode(){queueMicrotask(()=>opts.output({type:'key',byteLength:2,copyTo(dst){dst.set([9,8])}}))}
   close(){}
  }
 };
 vm.runInNewContext(install,scope);
 assert.equal(await scope.charioxDisplayCodec.probe({codec:'avc1.420033',preferSoftware:true}),true);
 assert.equal(terminated,true,'dead CSP-blocked worker is terminated before switching to direct codec');
 const encoded=await scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'avc1.420033',reset:true,preferSoftware:true});
 assert.equal(encoded.data_base64,'CQg=');
 assert.equal(encoded.key,true);
 scope.charioxDisplayCodec.close();
 await f.encoder.close();
});

test('row 1218: reconfigured VideoEncoder forces keyFrame and strictly monotonic timestamps',async()=>{
 const f=fixture();await f.encoder.encode('AA==',4000000);
 const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;
 const encodeCalls=[],timestamps=[];
 const bitmap={width:8,height:8,close(){}};
 let opts;
 const scope={
  setTimeout,clearTimeout,atob,btoa,Blob,Uint8Array,
  performance:{now:()=>100},
  createImageBitmap:async()=>bitmap,
  VideoFrame:class{constructor(_b,{timestamp}){this.timestamp=timestamp;timestamps.push(timestamp)}close(){}},
  VideoEncoder:class{
   static async isConfigSupported(){return {supported:true}}
   constructor(o){opts=o}
   configure(){}
   encode(_frame,o){encodeCalls.push(Boolean(o?.keyFrame));queueMicrotask(()=>opts.output({type:o?.keyFrame?'key':'delta',byteLength:2,copyTo(dst){dst.set([1,2])}}))}
   close(){}
  }
 };
 vm.runInNewContext(install,scope);
 await scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'avc1.420033',reset:false,preferSoftware:true});
 await scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'avc1.420033',reset:false,preferSoftware:true});
 // Bitrate change recreates VideoEncoder even when caller passes reset=false; must force keyFrame=true.
 await scope.charioxDisplayCodec.encode({image:'AA==',bitrate:3200000,codec:'avc1.420033',reset:false,preferSoftware:true});
 assert.deepEqual(encodeCalls,[true,false,true],'initial configure and bitrate reconfigure must both force keyFrame');
 assert(timestamps[1]>timestamps[0]&&timestamps[2]>timestamps[1],'frame timestamps must be strictly monotonic even with constant performance.now()');
 scope.charioxDisplayCodec.close();
 await f.encoder.close();
});

test('row 1218: prefer-hardware encode failure falls back to prefer-software with keyFrame instead of killing the stream',async()=>{
 const f=fixture();await f.encoder.encode('AA==',4000000);
 const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;
 const configured=[];
 const bitmap={width:8,height:8,close(){}};
 const scope={
  setTimeout,clearTimeout,atob,btoa,Blob,Uint8Array,performance,
  createImageBitmap:async()=>bitmap,
  VideoFrame:class{close(){}},
  VideoEncoder:class{
   static async isConfigSupported(){return {supported:true}}
   constructor(o){this.o=o}
   configure(cfg){this.cfg=cfg;configured.push(cfg.hardwareAcceleration)}
   encode(_frame,o){
    if(this.cfg.hardwareAcceleration==='prefer-hardware')queueMicrotask(()=>this.o.error(Error('vt failed')));
    else queueMicrotask(()=>this.o.output({type:o?.keyFrame?'key':'delta',byteLength:2,copyTo(dst){dst.set([7,8])}}));
   }
   close(){}
  }
 };
 vm.runInNewContext(install,scope);
 const first=await scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'avc1.420033',reset:false,preferSoftware:false});
 assert.equal(first.key,true,'software fallback after hardware failure must emit a keyframe');
 assert.equal(first.data_base64,'Bwg=');
 const second=await scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'avc1.420033',reset:false,preferSoftware:false});
 assert.equal(second.key,false);
 assert.deepEqual(configured,['prefer-hardware','prefer-software'],'subsequent frames stay on prefer-software without retrying broken hardware');
 scope.charioxDisplayCodec.close();
 await f.encoder.close();
});

test('row 1218: fallback-less BrowserEncoder recovers from a transient encode failure with a keyframe and fails only after repeated failures',async()=>{
 let attempt=0,failCount=1;
 const calls=[];
 const connection={async send(method,params){
  calls.push({method,params});
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:'doc1'}}};
  if(method==='Page.createIsolatedWorld')return {executionContextId:calls.length};
  if(method==='Runtime.callFunctionOn'&&params.awaitPromise){
   attempt++;
   if(attempt<=failCount)return {exceptionDetails:{text:'transient'}};
   return {result:{value:{data_base64:'AQ==',key:Boolean(params.arguments[0].value.reset)}}};
  }
  return {};
 }};
 const enc=new BrowserEncoder({async resolvePageTarget(){return {connection,sessionId:'s'}}},'t',null,{preferSoftware:true});
 try{
  await assert.rejects(enc.encode('AA==',4000000,false,'avc1.420033'),err=>err?.busy===true);
  assert.equal(enc.fallbackOnly,false,'fallback-less BrowserEncoder must not permanently brick on one transient error');
  const recovered=await enc.encode('AA==',4000000,false,'avc1.420033');
  assert.equal(recovered.key,true,'recovery frame after transient error must request a keyframe');
  // Persistent failure (>3 consecutive) must surface as a non-busy fatal error.
  attempt=0;failCount=10;
  for(let i=0;i<3;i++)await assert.rejects(enc.encode('AA==',4000000,false,'avc1.420033'),err=>err?.busy===true);
  await assert.rejects(enc.encode('AA==',4000000,false,'avc1.420033'),err=>err?.busy!==true);
 }finally{await enc.close();}
});

test('row 1218: stalled prefer-hardware encode inside Blob Worker falls back to prefer-software before outer worker deadline',async()=>{
 const f=fixture();await f.encoder.encode('AA==',4000000);
 const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;
 let now=0,nextTimer=1;
 const timers=new Map();
 const fakeSetTimeout=(fn,ms)=>{const id=nextTimer++;timers.set(id,{at:now+ms,fn});return id;};
 const fakeClearTimeout=(id)=>{timers.delete(id);};
 const flushUntil=async(target)=>{
  for(let step=0;step<20;step++){
   await new Promise(r=>setImmediate(r));
   const due=[...timers.entries()].filter(([,t])=>t.at<=target).sort((a,b)=>a[1].at-b[1].at);
   if(!due.length)break;
   const [id,entry]=due[0];
   timers.delete(id);
   now=entry.at;
   entry.fn();
  }
  now=target;
 };
 const configured=[];
 let workerCode='';
 const bitmap={width:8,height:8,close(){}};
 class FakeBlob{constructor(parts){this.text=parts.join('')}}
 const scope={
  setTimeout:fakeSetTimeout,clearTimeout:fakeClearTimeout,
  Blob:FakeBlob,
  URL:{createObjectURL(blob){workerCode=blob.text;return 'blob:fake-hw-timeout'},revokeObjectURL(){}},
  Worker:class{
   constructor(){
    this.terminated=false;
    const workerSelf={
     setTimeout:fakeSetTimeout,clearTimeout:fakeClearTimeout,atob,btoa,Blob,Uint8Array,performance,
     createImageBitmap:async()=>bitmap,
     VideoFrame:class{close(){}},
     VideoEncoder:class{
      static async isConfigSupported(){return {supported:true}}
      constructor(o){this.o=o}
      configure(cfg){this.cfg=cfg;configured.push(cfg.hardwareAcceleration)}
      encode(_frame,o){
       if(this.cfg.hardwareAcceleration==='prefer-hardware')return; // stall silently until timeout
       queueMicrotask(()=>this.o.output({type:o?.keyFrame?'key':'delta',byteLength:2,copyTo(dst){dst.set([7,8])}}));
      }
      close(){}
     },
     postMessage:(msg)=>{if(!this.terminated)queueMicrotask(()=>this.onmessage?.({data:msg}))}
    };
    workerSelf.self=workerSelf;
    this.workerSelf=workerSelf;
    vm.runInNewContext(workerCode,workerSelf);
   }
   postMessage(msg){queueMicrotask(()=>this.workerSelf.onmessage?.({data:msg}))}
   terminate(){this.terminated=true}
  }
 };
 vm.runInNewContext(install,scope);
 const encodedPromise=scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'avc1.420033',reset:false,preferSoftware:false});
 await flushUntil(5000);
 const result=await encodedPromise;
 assert.equal(result.key,true,'software fallback after hardware timeout must emit a keyframe');
 assert.equal(result.data_base64,'Bwg=');
 assert.equal(result.softwareFallback,true,'worker must signal sticky software fallback');
 assert.deepEqual(configured,['prefer-hardware','prefer-software']);
 scope.charioxDisplayCodec.close();
 await f.encoder.close();
});

test('row 1218: BrowserEncoder persists preferSoftware across context recreation after hardware fallback',async()=>{
 let loader='doc1';
 const seenPreferSoftware=[];
 const connection={async send(method,params){
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:loader}}};
  if(method==='Page.createIsolatedWorld')return {executionContextId:loader==='doc1'?1:2};
  if(method==='Runtime.callFunctionOn'&&params.awaitPromise){
   const arg=params.arguments[0].value;
   seenPreferSoftware.push(arg.preferSoftware);
   return {result:{value:{data_base64:'AQ==',key:true,softwareFallback:loader==='doc1'}}};
  }
  return {};
 }};
 const enc=new BrowserEncoder({async resolvePageTarget(){return {connection,sessionId:'s'}}},'t',null,{preferSoftware:false});
 try{
  const first=await enc.encode('AA==',4000000,false,'avc1.420033');
  assert.equal(first.key,true);
  assert.equal(enc.preferSoftware,true);
  loader='doc2'; // triggers context recreation
  await enc.encode('AA==',4000000,false,'avc1.420033');
  assert.deepEqual(seenPreferSoftware,[false,true],'recreated context must stay on prefer-software');
 }finally{await enc.close();}
});

test('row 1218: BrowserEncoder uses software WebCodecs for JPEG frames when CHARIOX_BROWSER_DISPLAY_SOFTWARE=1 instead of bypassing to PortableEncoder',async()=>{
 const prevSw=process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE;
 process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE='1';
 const seen=[];
 const connection={async send(method,params){
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:'doc1'}}};
  if(method==='Page.createIsolatedWorld')return {executionContextId:1};
  if(method==='Runtime.callFunctionOn'&&params.awaitPromise){
   seen.push(params.arguments[0].value);
   return {result:{value:{data_base64:'AQ==',key:true}}};
  }
  return {};
 }};
 let fallbackCalls=0;
 const fallback={async encode(){fallbackCalls++;return {data_base64:'Ag==',key:true}},async close(){}};
 const enc=new BrowserEncoder({async resolvePageTarget(){return {connection,sessionId:'s'}}},'t',fallback);
 try{
  const res=await enc.encode('AA==',4000000,true,'avc1.420033');
  assert.deepEqual(res,{data_base64:'AQ==',key:true});
  assert.equal(fallbackCalls,0,'string JPEG frames must use fast WebCodecs software path instead of Python PortableEncoder');
  assert.equal(seen[0]?.preferSoftware,true);
 }finally{
  await enc.close();
  if(prevSw===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE;else process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE=prevSw;
 }
});

test('row 1218: BrowserEncoder drops an unavailable PyAV fallback and recovers via WebCodecs on transient error',async()=>{
 let attempt=0;
 const connection={async send(method,params){
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:'doc1'}}};
  if(method==='Page.createIsolatedWorld')return {executionContextId:++attempt};
  if(method==='Runtime.callFunctionOn'&&params.awaitPromise){
   if(attempt===1)return {exceptionDetails:{text:'transient'}};
   return {result:{value:{data_base64:'Aw==',key:Boolean(params.arguments[0].value.reset)}}};
  }
  return {};
 }};
 const fallback={
  unavailable:false,
  async encode(){this.unavailable=true;throw Error('MD-DISPLAY: portable encoder unavailable');},
  async close(){}
 };
 const enc=new BrowserEncoder({async resolvePageTarget(){return {connection,sessionId:'s'}}},'t',fallback);
 try{
  await assert.rejects(enc.encode('AA==',4000000,false,'avc1.420033'),err=>err?.busy===true);
  assert.equal(enc.fallbackOnly,false,'unavailable PyAV fallback must not permanently lock fallbackOnly');
  const recovered=await enc.encode('AA==',4000000,false,'avc1.420033');
  assert.deepEqual(recovered,{data_base64:'Aw==',key:true});
 }finally{await enc.close();}
});

test('Row 1449: failed Runtime.evaluate during probe does not cache an uninstalled context or leak subscription',async()=>{
 const listeners=new Set();
 let worlds=0, evalAttempt=0;
 const installed=new Set();
 const connection={
  subscribe(fn){listeners.add(fn);return ()=>listeners.delete(fn);},
  async send(method,params){
   if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:'doc1'}}};
   if(method==='Page.createIsolatedWorld')return {executionContextId:++worlds};
   if(method==='Runtime.evaluate'){
    evalAttempt++;
    if(evalAttempt===1)throw Error('CDP evaluate failed');
    installed.add(params.contextId);
    return {};
   }
   if(method==='Runtime.callFunctionOn'&&params.awaitPromise){
    if(!installed.has(params.executionContextId))return {exceptionDetails:{text:'charioxDisplayCodec undefined'}};
    return {result:{value:{data_base64:'AQ==',key:true}}};
   }
   return {};
  },
 };
 const enc=new BrowserEncoder({async resolvePageTarget(){return {connection,sessionId:'s'}}},'t',null,{preferSoftware:true});
 try{
  assert.equal(await enc.probe('avc1.420033'),false,'probe must return false when install evaluate throws');
  assert.equal(listeners.size,0,'failed Runtime.evaluate must unsubscribe context listener');
  assert.equal(enc.context,null,'failed Runtime.evaluate must not cache an uninstalled context');
  const out=await enc.encode('AA==',4000000,true,'avc1.420033');
  assert.deepEqual(out,{data_base64:'AQ==',key:true},'subsequent encode must install a fresh world cleanly');
  assert.equal(listeners.size,1);
 }finally{await enc.close();assert.equal(listeners.size,0);}
});

test('Row 1449: navigation during Runtime.evaluate invalidates world instead of caching a destroyed context',async()=>{
 const listeners=new Set();
 let worlds=0;
 const connection={
  subscribe(fn){listeners.add(fn);return ()=>listeners.delete(fn);},
  async send(method){
   if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:'doc1'}}};
   if(method==='Page.createIsolatedWorld')return {executionContextId:++worlds};
   if(method==='Runtime.evaluate'){
    for(const fn of [...listeners])fn({sessionId:'s',method:'Page.frameNavigated',params:{frame:{id:'f'}}});
    return {};
   }
   return {};
  },
 };
 const enc=new BrowserEncoder({async resolvePageTarget(){return {connection,sessionId:'s'}}},'t',null,{preferSoftware:true});
 try{
  await assert.rejects(enc.contextFor(),/unavailable/);
  assert.equal(enc.context,null,'navigated world must not be cached');
  assert.equal(listeners.size,0,'navigated world must unsubscribe listener');
 }finally{await enc.close();}
});

test('Row 1449: synchronous VideoEncoder.configure error closes the encoder instead of leaking it',async()=>{
 const f=fixture();await f.encoder.encode('AA==',4000000);
 const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;
 let closedCount=0;
 const bitmap={width:8,height:8,close(){}};
 const scope={
  setTimeout,clearTimeout,atob,btoa,Blob,Uint8Array,performance,
  createImageBitmap:async()=>bitmap,
  VideoFrame:class{close(){}},
  VideoEncoder:class{
   static async isConfigSupported(){return {supported:true}}
   configure(){throw Error('configure rejected')}
   close(){closedCount++}
  }
 };
 vm.runInNewContext(install,scope);
 await assert.rejects(scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'avc1.420033',reset:true,preferSoftware:true}),/configure rejected/);
 assert.equal(closedCount,1,'VideoEncoder must be closed immediately when configure() throws');
 scope.charioxDisplayCodec.close();
 await f.encoder.close();
});

test('Row 1610: VP8 re-encodes as explicit BT.709 I420 when browser VideoEncoder reports smpte170m, and keeps zero-copy path on bt709',async()=>{
 const f=fixture();await f.encoder.encode('AA==',4000000);
 const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;
 const frames=[],configs=[];
 let opts;
 const rgba=new Uint8ClampedArray(4*4*4);
 for(let i=0;i<rgba.length;i+=4){rgba[i]=0;rgba[i+1]=255;rgba[i+2]=0;rgba[i+3]=255;}
 const bitmap={width:4,height:4,close(){}};
 const scope={
  setTimeout,clearTimeout,atob,btoa,Blob,Uint8Array,performance,
  createImageBitmap:async()=>bitmap,
  OffscreenCanvas:class{
   constructor(w,h){this.width=w;this.height=h;}
   getContext(){return {drawImage(){},getImageData:()=>({data:rgba})};}
  },
  VideoFrame:class{
   constructor(src,init){this.src=src;this.init=init;frames.push({isBuffer:src instanceof Uint8Array,src,init});}
   close(){}
  },
  VideoEncoder:class{
   static async isConfigSupported(){return {supported:true}}
   constructor(o){opts=o}
   configure(c){configs.push(c)}
   encode(frame){
    const isI420=frame.init?.format==='I420';
    queueMicrotask(()=>opts.output(
     {type:'key',byteLength:1,copyTo(dst){dst.set([isI420?79:61])}},
     {decoderConfig:{colorSpace:{matrix:isI420?'bt709':'smpte170m',primaries:isI420?'bt709':'smpte170m',transfer:isI420?'bt709':'smpte170m',fullRange:false}}}
    ));
   }
   close(){}
  }
 };
 vm.runInNewContext(install,scope);
 const first=await scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'vp8',reset:true,preferSoftware:true});
 assert.equal(Buffer.from(first.data_base64,'base64')[0],79,'first frame must be re-encoded as BT.709 I420');
 assert.equal(first.key,true);
 assert.equal(frames.length,2);
 assert.equal(frames[0].isBuffer,false);
 assert.equal(frames[1].isBuffer,true);
 assert.deepEqual({...frames[1].init.colorSpace},{primaries:'bt709',transfer:'bt709',matrix:'bt709',fullRange:false});
 assert.equal(frames[1].init.format,'I420');
 assert.equal(frames[1].src[0],172);
 assert.equal(frames[1].src[16],41);
 assert.equal(frames[1].src[20],26);
 const second=await scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'vp8',reset:false,preferSoftware:true});
 assert.equal(Buffer.from(second.data_base64,'base64')[0],79);
 assert.equal(frames.length,3,'subsequent frames must not double-encode');
 assert.equal(frames[2].isBuffer,true);
 scope.charioxDisplayCodec.close();
 await f.encoder.close();
});

test('Row 1610: VP8 keeps zero-copy ImageBitmap path when browser VideoEncoder already encodes bt709',async()=>{
 const f=fixture();await f.encoder.encode('AA==',4000000);
 const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;
 const frames=[];let opts;
 const bitmap={width:4,height:4,close(){}};
 const scope={
  setTimeout,clearTimeout,atob,btoa,Blob,Uint8Array,performance,
  createImageBitmap:async()=>bitmap,
  OffscreenCanvas:class{constructor(){throw Error('must not allocate OffscreenCanvas when encoder already outputs bt709')}},
  VideoFrame:class{constructor(src,init){frames.push({isBuffer:src instanceof Uint8Array,init})}close(){}},
  VideoEncoder:class{
   static async isConfigSupported(){return {supported:true}}
   constructor(o){opts=o}
   configure(){}
   encode(){queueMicrotask(()=>opts.output({type:'key',byteLength:1,copyTo(dst){dst.set([99])}},{decoderConfig:{colorSpace:{matrix:'bt709',primaries:'bt709',transfer:'bt709',fullRange:true}}}))}
   close(){}
  }
 };
 vm.runInNewContext(install,scope);
 const encoded=await scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'vp8',reset:true,preferSoftware:true});
 assert.equal(Buffer.from(encoded.data_base64,'base64')[0],99);
 assert.equal(frames.length,1);
 assert.equal(frames[0].isBuffer,false);
 scope.charioxDisplayCodec.close();
 await f.encoder.close();
});

test('Row 3241 C2: BrowserEncoder supports partial viewport crop placed at dstX/dstY inside full-element frameWidth/frameHeight and rejects out-of-bounds crops', async () => {
 const f = fixture();
 await f.encoder.encode('AA==', 4_000_000);
 const install = f.calls.find(c => c.method === 'Runtime.evaluate').params.expression;
 const drawCalls = [];
 const configs = [];
 let opts;
 const fullBitmap = { width: 800, height: 600, close() {} };
 const scope = {
  setTimeout, clearTimeout, atob, btoa, Blob, Uint8Array, performance,
  createImageBitmap: async (src, sx, sy, sw, sh) => {
   if (sw !== undefined) return { width: sw, height: sh, close() {} };
   return fullBitmap;
  },
  OffscreenCanvas: class {
   constructor(w, h) { this.width = w; this.height = h; }
   getContext() {
    return {
     fillStyle: '#000',
     fillRect: (x, y, w, h) => { drawCalls.push({ op: 'fillRect', x, y, w, h, canvas: [this.width, this.height] }); },
     drawImage: (_img, sx, sy, sw, sh, dx, dy, dw, dh) => {
      drawCalls.push({ op: 'drawImage', sx, sy, sw, sh, dx, dy, dw, dh, canvas: [this.width, this.height] });
     },
    };
   }
  },
  VideoFrame: class {
   constructor(src, init) { this.src = src; this.init = init; }
   close() {}
  },
  VideoEncoder: class {
   static async isConfigSupported() { return { supported: true }; }
   constructor(o) { opts = o; }
   configure(c) { configs.push(c); }
   encode() {
    queueMicrotask(() => opts.output(
     { type: 'key', byteLength: 1, copyTo(dst) { dst.set([42]); } },
     { decoderConfig: { colorSpace: { matrix: 'bt709' } } },
    ));
   }
   close() {}
  },
 };
 vm.runInNewContext(install, scope);
 const encoded = await scope.charioxDisplayCodec.encode({
  image: 'AA==',
  bitrate: 4_000_000,
  codec: 'avc1.420033',
  reset: true,
  preferSoftware: true,
  crop: { x: 100, y: 0, width: 400, height: 113, dstX: 0, dstY: 111, frameWidth: 400, frameHeight: 224 },
 });
 assert.equal(Buffer.from(encoded.data_base64, 'base64')[0], 42);
 assert.equal(configs[0].width, 400);
 assert.equal(configs[0].height, 224);
 const draw = drawCalls.find(c => c.op === 'drawImage');
 assert.deepEqual(draw, {
  op: 'drawImage',
  sx: 100, sy: 0, sw: 400, sh: 113,
  dx: 0, dy: 111, dw: 400, dh: 113,
  canvas: [400, 224],
 });
 await assert.rejects(
  () => scope.charioxDisplayCodec.encode({
   image: 'AA==', bitrate: 4_000_000, codec: 'avc1.420033', reset: false, preferSoftware: true,
   crop: { x: 100, y: 0, width: 400, height: 120, dstX: 0, dstY: 120, frameWidth: 400, frameHeight: 224 },
  }),
  /crop bound/,
  'dstY + height exceeding frameHeight must be refused',
 );
 scope.charioxDisplayCodec.close();
 await f.encoder.close();
});

test('Row 3241 C4: Mac BrowserEncoder uses quality latencyMode, survives 5 s VideoToolbox cold start, and emits low-delay Baseline SPS',async t=>{
 t.mock.timers.enable({apis:['setTimeout']});
 const f=fixture();await f.encoder.encode('AA==',4000000);
 const install=f.calls.find(c=>c.method==='Runtime.evaluate').params.expression;
 const configs=[];
 const bitmap={width:640,height:360,close(){}};
 const scope={
  setTimeout,clearTimeout,atob,btoa,Blob,Uint8Array,performance,
  createImageBitmap:async()=>bitmap,
  VideoFrame:class{close(){}},
  VideoEncoder:class{
   static async isConfigSupported(){return {supported:true}}
   constructor(o){this.opts=o}
   configure(c){this.cfg=c;configs.push(c)}
   encode(){
    const delay=this.cfg.hardwareAcceleration==='prefer-hardware'?5000:50;
    setTimeout(()=>this.opts.output({type:'key',byteLength:1,copyTo(dst){dst.set([42])}},{}),delay);
   }
   close(){}
  }
 };
 vm.runInNewContext(install,scope);
 // Mac prefer-hardware: quality latencyMode and 8 s cold-start watchdog (must NOT trip 2 s timeout onto software).
 const pending=scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'avc1.420033',reset:true,preferSoftware:false,mac:true});
 for(let i=0;i<10;i++)await Promise.resolve();
 t.mock.timers.tick(5000);
 const res=await pending;
 assert.equal(configs.length,1,'must stay on prefer-hardware across 5 s cold start');
 assert.equal(configs[0].hardwareAcceleration,'prefer-hardware');
 assert.equal(configs[0].latencyMode,'quality');
 assert.equal(res.acceleration,'prefer-hardware');
 assert.equal(res.softwareFallback,undefined);
 // Non-Mac keeps realtime latencyMode.
 const nonMac=scope.charioxDisplayCodec.encode({image:'AA==',bitrate:4000000,codec:'avc1.420033',reset:true,preferSoftware:true,mac:false});
 for(let i=0;i<10;i++)await Promise.resolve();
 t.mock.timers.tick(50);
 await nonMac;
 assert.equal(configs[1].latencyMode,'realtime');
 scope.charioxDisplayCodec.close();
 await f.encoder.close();
 t.mock.timers.reset();

 // Outer BrowserEncoder applies lowDelayBaselineKey to Mac prefer-hardware H.264 keyframes only.
 const baseline='2742001fab40681df1173501010102';
 const lowDelay='2742001fab40681df1173501010107844235';
 const packet=hex=>Buffer.from('00000109f000000001'+hex+'0000000128ce3c8000000125b8','hex');
 for(const [platform,acc,expected] of [['darwin','prefer-hardware',lowDelay],['darwin','prefer-software',baseline],['linux','prefer-hardware',baseline]]){
  let seenMac;
  const connection={async send(method,params){
   if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f',loaderId:'d1'}}};
   if(method==='Page.createIsolatedWorld')return {executionContextId:1};
   if(method==='Runtime.callFunctionOn'&&params.awaitPromise){
    seenMac=params.arguments?.[0]?.value?.mac;
    return {result:{value:{data_base64:packet(baseline).toString('base64'),key:true,acceleration:acc}}};
   }
   return {};
  }};
  const enc=new BrowserEncoder({async resolvePageTarget(){return {connection,sessionId:'s'}}},'t',null,{platform});
  try{
   const out=await enc.encode('AA==',4000000,true,'avc1.420033');
   assert.equal(seenMac,platform==='darwin');
   assert.deepEqual(Buffer.from(out.data_base64,'base64'),packet(expected));
  }finally{await enc.close();}
 }

 // Enclosing CDP Runtime.callFunctionOn deadline must exceed the 5,000 ms default so a 6.5 s macOS cold HW encode completes.
 t.mock.timers.enable({apis:['setTimeout']});
 try{
  let seenTimeoutMs;
  const connection={send(method,params,_sessionId,options){
   if(method==='Page.getFrameTree')return Promise.resolve({frameTree:{frame:{id:'f',loaderId:'d1'}}});
   if(method==='Page.createIsolatedWorld')return Promise.resolve({executionContextId:1});
   if(method==='Runtime.callFunctionOn'&&params.awaitPromise){
    seenTimeoutMs=options?.timeoutMs;
    const deadline=options?.timeoutMs??5000;
    return new Promise((resolve,reject)=>{
     const timer=setTimeout(()=>reject(Error(`CDP timed out after ${deadline}ms`)),deadline);
     setTimeout(()=>{
      clearTimeout(timer);
      resolve({result:{value:{data_base64:packet(baseline).toString('base64'),key:true,acceleration:'prefer-hardware'}}});
     },6500);
    });
   }
   return Promise.resolve({});
  }};
  const enc=new BrowserEncoder({async resolvePageTarget(){return {connection,sessionId:'s'}}},'t',null,{platform:'darwin'});
  try{
   const pendingEnc=enc.encode('AA==',4000000,true,'avc1.420033');
   for(let i=0;i<10;i++)await Promise.resolve();
   t.mock.timers.tick(6500);
   const out=await pendingEnc;
   assert.ok(seenTimeoutMs>=15_000,`expected Mac HW encode CDP timeout >= 15000 ms, got ${seenTimeoutMs}`);
   assert.deepEqual(Buffer.from(out.data_base64,'base64'),packet(lowDelay));
  }finally{await enc.close();}
 }finally{t.mock.timers.reset();}
});
