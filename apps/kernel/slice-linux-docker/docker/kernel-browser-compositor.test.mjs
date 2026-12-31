// MD-DISPLAY-02/04: attestation is a private source fence, never pixel authority.
import test from 'node:test';
import {createHash} from 'node:crypto';
import {decodePng,displayMaskRegions} from './kernel-browser-pixels.mjs';
import assert from 'node:assert/strict';
import {CompositorSource,jpegDimensions} from './kernel-browser-compositor.mjs';
import {fenceScreenshotPresentation} from './browser-capture-presentation.mjs';
import {encodePng} from './kernel-browser-pixels.mjs';
function fixture(){
 const handlers=new Set(),calls=[];let data=encodePng(8,8,Buffer.alloc(8*8*4,255));
 const tab={target_id:'target',tab_id:'tab',document_id:'doc'},policy={values:[],targets:[],unknown:false};let current=policy;
 const emit=(method,params={},sessionId='session')=>{for(const h of handlers)h({method,params,sessionId})};
 const connection={subscribe:h=>{handlers.add(h);return()=>handlers.delete(h)},send:async(method,params)=>{calls.push(method);if(method==='Page.startScreencast')emit('Page.screencastFrame',{data,sessionId:1});if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'frame',loaderId:'doc'}}};return {}}};
 const source=new CompositorSource({connection,sessionId:'session',tab,scale:1,policy,width:8,height:8,hasher:{hash:async data=>({signature:createHash('sha256').update(decodePng(data).pixels).digest('hex'),width:8,height:8}),close:async()=>{}},screenshot:async()=>({data_base64:data}),allowed:p=>p===current&&!p.unknown&&!p.values.length&&!p.targets.length});
 return {source,emit,calls,handlers,policy,setPolicy:p=>current=p,setData:p=>data=p};
}
test('MD-DISPLAY compositor is attested, latest-only and ACKs without viewer credit',async()=>{
 const f=fixture();await f.source.start();assert.equal(f.source.sample().serial,1);assert.equal(f.source.sample(1),null);
 f.emit('Page.screencastFrame',{data:encodePng(8,8,Buffer.alloc(8*8*4,0)),sessionId:2});await new Promise(r=>setTimeout(r,0));assert.equal(f.source.sample(1).serial,2);
 assert.equal(f.calls.filter(x=>x==='Page.screencastFrameAck').length,2);await f.source.close();assert.equal(f.handlers.size,0);assert.equal(f.source.sample(),null);
});
test('MD-DISPLAY compositor navigation fences immediately even before a new capture',async()=>{
 const f=fixture();await f.source.start();f.emit('Page.frameNavigated',{frame:{id:'main',loaderId:'new'}});assert.equal(f.source.sample(),null);
 f.emit('Page.screencastFrame',{data:encodePng(8,8,Buffer.alloc(8*8*4,0)),sessionId:2});assert.equal(f.source.sample(),null);await f.source.close();assert.equal(f.handlers.size,0);
});
test('MD-DISPLAY compositor policy insertion/unknown/targets deny raw observations',async()=>{
 for(const policy of [{values:['synthetic-secret'],targets:[],unknown:false},{values:[],targets:[],unknown:true},{values:[],targets:[{}],unknown:false}]){
  const f=fixture();await f.source.start();f.setPolicy(policy);assert.equal(f.source.sample(),null);f.emit('Page.screencastFrame',{data:'AAAA',sessionId:2});assert.equal(f.source.latest,null);await f.source.close();
 }
});
test('MD-DISPLAY compositor rejects mismatched attestation and unwinds ownership',async()=>{
 const f=fixture();f.source.screenshot=async()=>({data_base64:encodePng(8,8,Buffer.alloc(8*8*4,0))});await assert.rejects(f.source.start(),/attestation differed/);assert.equal(f.handlers.size,0);assert.equal(f.source.sample(),null);assert(f.calls.includes('Page.stopScreencast'));
});

test('MD-DISPLAY screenshot restoration damage does not start compositor motion',async()=>{
 const f=fixture();await f.source.start();f.source.pause();f.emit('Page.screencastFrame',{data:encodePng(8,8,Buffer.alloc(8*8*4,0)),sessionId:2});assert.equal(f.source.sample().serial,1);f.source.resume();f.emit('Page.screencastFrame',{data:encodePng(8,8,Buffer.alloc(8*8*4,0)),sessionId:3});assert.equal(f.source.sample().serial,1);await f.source.close();
});

test('MD-DISPLAY JPEG geometry parsing is bounded and rejects truncation',()=>{
 const bytes=Buffer.from([255,216,255,192,0,8,8,6,64,10,0,3]);
 assert.deepEqual(jpegDimensions(bytes),{width:2560,height:1600});
 assert.equal(jpegDimensions(bytes.subarray(0,9)),null);assert.equal(jpegDimensions(Buffer.from('unsafe')),null);
});

test('MD-DISPLAY a late fingerprint cannot revive a closed source',async()=>{
 const f=fixture();await f.source.start();let resolve,started;
 const pending=new Promise(r=>resolve=r),entered=new Promise(r=>started=r);
 f.source.hasher.hash=async()=>{started();return pending};
 f.emit('Page.screencastFrame',{data:encodePng(8,8,Buffer.alloc(8*8*4,0)),sessionId:2});await entered;
 await f.source.close();resolve({signature:'changed',width:8,height:8});await new Promise(r=>setTimeout(r,0));
 assert.equal(f.source.latest,null);assert.equal(f.source.sample(),null);assert.equal(f.handlers.size,0);
});

test('MD-DISPLAY source closed during render lease admission releases the late lease',async()=>{
 const f=fixture();let admit,releases=0;const held=new Promise(r=>admit=r);
 f.source.acquire=()=>held;const started=f.source.start();await f.source.close();
 admit(async()=>{releases++});await assert.rejects(started,/retired/);
 assert.equal(releases,1);assert.equal(f.handlers.size,0);
});

test('MP-11 protection retirement keeps the renderer lease and rejects a late old capture',async()=>{
 const f=fixture();await f.source.start();let release,enter,captures=0;
 const held=new Promise(r=>release=r),entered=new Promise(r=>enter=r);
 const black=encodePng(8,8,Buffer.alloc(8*8*4,0));
 f.source.protect=async()=>{if(++captures===1){enter();return held;}return {data_base64:black};};
 f.emit('Page.screencastFrame',{data:encodePng(8,8,Buffer.alloc(8*8*4,64)),sessionId:2});await entered;
 // MP-11: generic observation markers were retired; a document update still fences captures.
 f.emit('DOM.documentUpdated',{});
 assert.equal(f.source.sample(),null);assert.equal(f.source.closed,false);assert.equal(f.source.regionRevision,1);
 assert(!f.calls.includes('Page.stopScreencast'),'retirement cannot interrupt mouse press/release');
 release({data_base64:encodePng(8,8,Buffer.alloc(8*8*4,255))});await new Promise(r=>setTimeout(r,0));
 assert.equal(f.source.sample().data_base64,black);assert.equal(captures,2);
 await f.source.close();
});

// MP-11 UX-first refinement2026-10-19: no Vault-filled target is present in
// this fixture. A DOM marker or what the person types never enables masking.
test('MP-11 unprotected DOM churn keeps the current frame without extra protected captures',async()=>{
 const f=fixture();await f.source.start();let captures=0;const before=f.source.sample();
 f.source.protect=async()=>{captures++;return {data_base64:encodePng(8,8,Buffer.alloc(8*8*4,128)),[displayMaskRegions]:[]};};
 f.emit('DOM.childNodeInserted',{});await new Promise(r=>setTimeout(r,0));
 assert.equal(captures,0);assert.equal(f.source.sample(),before);assert.equal(f.source.regionRevision,0);await f.source.close();
});
test('MP-11 unprotected style, class and person-created markers never enable a guard',async()=>{
 const f=fixture();await f.source.start();let captures=0;
 f.source.protect=async()=>{captures++;return {data_base64:encodePng(8,8,Buffer.alloc(8*8*4,255)),[displayMaskRegions]:[]};};
 for(const name of ['style','class','data-chariox-secret'])f.emit('DOM.attributeModified',{name});
 await new Promise(r=>setTimeout(r,0));assert.equal(captures,0);assert.equal(f.source.sample().serial,1);await f.source.close();
});

test('MP-11 a known Vault mask still retires and recaptures a changed field type',async()=>{
 const f=fixture();await f.source.start();let captures=0;const masks=[{x:0,y:0,width:2,height:2}];
 f.source.masks=JSON.stringify(masks);
 f.source.protect=async()=>{captures++;return {data_base64:encodePng(8,8,Buffer.alloc(8*8*4,0)),[displayMaskRegions]:masks};};
 f.emit('DOM.attributeModified',{name:'type'});assert.equal(f.source.sample(),null);await new Promise(r=>setTimeout(r,0));
 assert.equal(captures,1);assert.equal(f.source.regionRevision,1);assert(f.source.sample());await f.source.close();
});

test('MP-08/MP-10 resized DPR2 compositor attests the complete current viewport',async()=>{
 const f=fixture(),send=f.source.connection.send;f.source.scale=2;let attested=false;
 f.source.connection.send=async(method,params)=>{if(method==='Page.startScreencast'){assert.equal(params.maxWidth,8);assert.equal(params.maxHeight,8)}return send(method,params)};
 f.source.screenshot=async clip=>{assert.equal(clip,null,'physical raster dimensions must never be reused as a CSS crop');attested=true;return {data_base64:encodePng(8,8,Buffer.alloc(8*8*4,255))}};
 await f.source.start();assert(attested);assert.equal(f.source.sample().width,8);await f.source.close();
});
test('MD-DISPLAY a screencast frame identical to the last one starts no protected capture',async()=>{
 const f=fixture();await f.source.start();let captures=0;const frame=encodePng(8,8,Buffer.alloc(8*8*4,128));
 f.source.protect=async()=>{captures++;return {data_base64:frame,[displayMaskRegions]:[]};};
 // Chrome answers each protected capture with one more screencast frame of the unchanged page.
 for(let i=0;i<4;i++){f.emit('Page.screencastFrame',{data:frame,sessionId:2+i});await new Promise(r=>setTimeout(r,0));}
 assert.equal(captures,1);assert.equal(f.source.sample().serial,2);
 f.emit('Page.screencastFrame',{data:encodePng(8,8,Buffer.alloc(8*8*4,0)),sessionId:9});await new Promise(r=>setTimeout(r,0));
 assert.equal(captures,2);await f.source.close();
});

test('row 1218: unprotectedRaw CompositorSource streams JPEG screencast without PNG attestation, protect capture, or PyAV hasher, while preserving every fence',async()=>{
 const handlers=new Set(),calls=[];
 let wallNow=10_000;
 const jpeg8x8=(tag)=>Buffer.from([255,216,255,192,0,11,8,0,8,0,8,3,1,17,0,2,17,1,3,17,1,255,218,tag,255,217]).toString('base64');
 const tab={target_id:'target',tab_id:'tab',document_id:'doc'},policy={values:[],targets:[],unknown:false};
 let current=policy,captures=0,hasherUsed=false;
 const emit=(method,params={},sessionId='session')=>{for(const h of handlers)h({method,params,sessionId});};
 const connection={
  subscribe:h=>{handlers.add(h);return()=>handlers.delete(h);},
  send:async(method,params)=>{
   calls.push({method,params});
   if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'frame',loaderId:'doc'}}};
   return {};
  }
 };
 const source=new CompositorSource({
  connection,sessionId:'session',tab,scale:1,policy,width:8,height:8,format:'jpeg',
  unprotectedRaw:true,hasher:null,
  nowWall:()=>wallNow,
  screenshot:async()=>{captures++;return {data_base64:encodePng(8,8,Buffer.alloc(8*8*4,255))};},
  protect:async()=>{captures++;return {data_base64:encodePng(8,8,Buffer.alloc(8*8*4,255))};},
  allowed:p=>p===current&&!p.unknown&&!p.values.length&&!p.targets.length,
 });
 try{
  await source.start();
  assert.equal(captures,0,'unprotectedRaw must never call PNG attestation or per-frame protect capture');
  assert.equal(hasherUsed,false);
  const startCall=calls.find(c=>c.method==='Page.startScreencast');
  assert.equal(startCall?.params?.format,'jpeg','unprotectedRaw starts directly in JPEG screencast');
  // Pre-fence frame (timestamp < fenceAt) must be dropped.
  emit('Page.screencastFrame',{data:jpeg8x8(1),sessionId:1,metadata:{timestamp:9.5}});
  assert.equal(source.sample(),null,'pre-fence frame must be rejected');
  // Post-fence moving frames emit synchronously without async PyAV hasher.
  const f1=jpeg8x8(2),f2=jpeg8x8(3);
  emit('Page.screencastFrame',{data:f1,sessionId:2,metadata:{timestamp:10.02}});
  const s1=source.sample();
  assert.equal(s1?.serial,1);assert.equal(s1?.data_base64,f1);
  // Bit-identical frame keeps serial steady so NativeRefiner can settle.
  emit('Page.screencastFrame',{data:f1,sessionId:3,metadata:{timestamp:10.04}});
  assert.equal(source.sample(1),null,'identical JPEG frame must not advance serial');
  // Next changed frame advances serial immediately.
  emit('Page.screencastFrame',{data:f2,sessionId:4,metadata:{timestamp:10.06}});
  const s2=source.sample(1);
  assert.equal(s2?.serial,2);assert.equal(s2?.data_base64,f2);assert.notEqual(s2?.signature,s1?.signature);
  // Protection change fences synchronously and rejects pre-fence frames.
  wallNow=20_000;
  emit('DOM.documentUpdated',{});
  assert.equal(source.sample(),null);assert.equal(source.regionRevision,1);
  emit('Page.screencastFrame',{data:jpeg8x8(4),sessionId:5,metadata:{timestamp:19.9}});
  assert.equal(source.sample(),null,'frame captured before protection fence must be dropped');
  emit('Page.screencastFrame',{data:jpeg8x8(5),sessionId:6,metadata:{timestamp:20.02}});
  assert.equal(source.sample(2)?.serial,3);
  // Policy replacement (e.g. Vault fill) immediately denies sample().
  current={values:['vault-secret'],targets:[{}],unknown:false};
  assert.equal(source.sample(),null,'Vault policy must immediately deny raw frames');
 }finally{
  await source.close();
  assert.equal(handlers.size,0);
 }
});

test('Row 1449: CompositorSource.start() exits immediately on navigation fence or policy revocation instead of waiting 2000ms',async()=>{
 for(const mode of ['fenced','policy']){
  const handlers=new Set();
  const tab={target_id:'target',tab_id:'tab',document_id:'doc'},policy={values:[],targets:[],unknown:false};
  let allowed=true;
  const emit=(method,params={},sessionId='session')=>{for(const h of handlers)h({method,params,sessionId});};
  const connection={
   subscribe:h=>{handlers.add(h);return()=>handlers.delete(h);},
   send:async method=>{
    if(method==='Page.startScreencast'){
     if(mode==='fenced')setTimeout(()=>emit('Page.frameNavigated',{frame:{id:'main',loaderId:'new'}}),15);
     else setTimeout(()=>{allowed=false;},15);
    }
    if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'frame',loaderId:'doc'}}};
    return {};
   },
  };
  let screenshotCalls=0;
  const source=new CompositorSource({
   connection,sessionId:'session',tab,scale:1,policy,width:8,height:8,
   hasher:{hash:async()=>({signature:'s',width:8,height:8}),close:async()=>{}},
   screenshot:async()=>{screenshotCalls++;return {data_base64:encodePng(8,8,Buffer.alloc(8*8*4,255))};},
   allowed:()=>allowed,
  });
  const startedAt=performance.now();
  await assert.rejects(source.start(),/compositor source changed/);
  assert.ok(performance.now()-startedAt<500,`${mode}: start() must abort well before 2000ms deadline`);
  assert.equal(screenshotCalls,0,`${mode}: fenced/revoked start() must skip attestation screenshot`);
 }
});

test('Row 1449: CompositorSource.processLatest() skips hasher.hash() when closed or fenced during protect()',async()=>{
 const f=fixture();
 await f.source.start();
 let resolveProtect;
 let hashCallsAfterStart=0;
 const origHash=f.source.hasher.hash.bind(f.source.hasher);
 f.source.hasher.hash=async data=>{hashCallsAfterStart++;return origHash(data);};
 f.source.protect=()=>new Promise(resolve=>{resolveProtect=()=>resolve({data_base64:encodePng(8,8,Buffer.alloc(8*8*4,0)),[displayMaskRegions]:[]});});
 f.emit('Page.screencastFrame',{data:encodePng(8,8,Buffer.alloc(8*8*4,64)),sessionId:2});
 await new Promise(r=>setImmediate(r));
 assert.ok(resolveProtect,'protect() must be in flight');
 f.emit('Page.frameNavigated',{frame:{id:'main',loaderId:'new'}});
 resolveProtect();
 await new Promise(r=>setImmediate(r));
 await new Promise(r=>setImmediate(r));
 assert.equal(hashCallsAfterStart,0,'fenced source must skip hasher.hash() after protect()');
 await f.source.close();
});

test('row 2347: unprotectedRaw CompositorSource nudges a quiet post-resize page without closing the shared presentation fence',async()=>{
 const handlers=new Set(),calls=[];
 const jpeg8x8=(tag)=>Buffer.from([255,216,255,192,0,11,8,0,8,0,8,3,1,17,0,2,17,1,3,17,1,255,218,tag,255,217]).toString('base64');
 const jpeg4x4=(tag)=>Buffer.from([255,216,255,192,0,11,8,0,4,0,4,3,1,17,0,2,17,1,3,17,1,255,218,tag,255,217]).toString('base64');
 const fresh=jpeg8x8(7);
 const tab={target_id:'target',tab_id:'tab',document_id:'doc'},policy={values:[],targets:[],unknown:false};
 let allowed=true,captureCount=0;
 const emit=(method,params={},sessionId='session')=>{for(const h of handlers)h({method,params,sessionId});};
 const connection={
  subscribe:h=>{handlers.add(h);return()=>handlers.delete(h);},
  send:async(method,params,sessionId,options)=>{
   calls.push({method,params,sessionId,options});
   if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'frame',loaderId:'doc'}}};
   if(method==='Page.createIsolatedWorld')return {executionContextId:1};
   if(method==='Runtime.evaluate')return {result:{value:false}};
   if(method==='Page.captureScreenshot')return {data:++captureCount===1?jpeg4x4(6):fresh};
   return {};
  },
 };
 // Real shared presentation fence: if captureInitialUnprotectedFrame omitted presentationUnchanged,
 // the busy renderer (Runtime.evaluate -> false) would strand the fence open and freeze a second playing pane.
 fenceScreenshotPresentation(connection);
 const source=new CompositorSource({
  connection,sessionId:'session',tab,scale:2,policy,width:8,height:8,format:'jpeg',
  unprotectedRaw:true,hasher:null,nowWall:()=>10_000,initialKickMs:20,
  screenshot:async()=>{throw Error('must not call protected screenshot');},
  allowed:p=>allowed&&p===policy&&!p.unknown&&!p.values.length&&!p.targets.length,
 });
 let notified=0;
 source.subscribe(()=>{notified++;});
 const beforeMs=Date.now();
 try{
  await source.start();
  // Static page replays only a pre-fence frame (timestamp < fenceAt) and never repaints on its own.
  emit('Page.screencastFrame',{data:jpeg8x8(1),sessionId:1,metadata:{timestamp:9.9}});
  assert.equal(source.sample(),null,'pre-fence frame stays rejected');
  for(let i=0;i<25&&!source.sample();i++)await new Promise(r=>setTimeout(r,15));
  const afterMs=Date.now();
  const sample=source.sample();
  assert.ok(sample,'quiet post-resize page must emit an initial frame instead of stalling forever');
  assert.equal(sample.data_base64,fresh);
  assert.equal(sample.width,8);
  assert.equal(sample.height,8);
  assert.equal(notified,1);
  const shots=calls.filter(c=>c.method==='Page.captureScreenshot');
  assert.ok(shots.length>=2,'initial kick must retry after wrong-size first capture');
  for(const shot of shots){
   assert.equal(shot.options?.presentationUnchanged,true,'initial kick must bypass CapturePresentationFence');
   assert.ok(Number.isFinite(shot.options?.timeoutMs)&&shot.options.timeoutMs>0,'initial kick must bound capture timeout');
  }
  assert.equal(connection.presentationFence.intervals.length,0,'shared presentation fence must never open for initial kick');
  assert.equal(connection.presentationFence.stable(beforeMs,afterMs),true,'a second native pane on the same connection stays unfrozen');
 }finally{
  await source.close();
 }
});

test('row 2347: initial kick reschedules if regionRevision changes during capture',async()=>{
 const handlers=new Set();
 const jpeg8x8=(tag)=>Buffer.from([255,216,255,192,0,11,8,0,8,0,8,3,1,17,0,2,17,1,3,17,1,255,218,tag,255,217]).toString('base64');
 const first=jpeg8x8(1),second=jpeg8x8(2);
 const tab={target_id:'target',tab_id:'tab',document_id:'doc'},policy={values:[],targets:[],unknown:false};
 let source,captureCount=0;
 const connection={
  subscribe:h=>{handlers.add(h);return()=>handlers.delete(h);},
  send:async(method)=>{
   if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'frame',loaderId:'doc'}}};
   if(method==='Page.captureScreenshot'){
    captureCount++;
    if(captureCount===1){source.regionRevision++;return {data:first};}
    return {data:second};
   }
   return {};
  },
 };
 source=new CompositorSource({
  connection,sessionId:'session',tab,scale:2,policy,width:8,height:8,format:'jpeg',
  unprotectedRaw:true,hasher:null,nowWall:()=>10_000,initialKickMs:15,
  screenshot:async()=>{throw Error('must not call protected screenshot');},
  allowed:p=>p===policy&&!p.unknown&&!p.values.length&&!p.targets.length,
 });
 try{
  await source.start();
  for(let i=0;i<30&&!source.sample();i++)await new Promise(r=>setTimeout(r,15));
  const sample=source.sample();
  assert.ok(sample,'quiet page must still get an initial frame after mid-capture protection revision change');
  assert.equal(sample.data_base64,second,'must discard the pre-revision frame and deliver the retry');
  assert.equal(captureCount,2);
 }finally{
  await source.close();
 }
});
