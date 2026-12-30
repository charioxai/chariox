// MP-08/MP-10/MP-11: latest-frame rAF and exact overlays preserve ownership.
import test from 'node:test';import assert from 'node:assert/strict';import {VideoSink} from './video-sink.mjs';
test('MP-08/MP-10 rAF drops to latest within one callback and reports every skipped output',async()=>{
 let raf;const drawn=[],losses=[];
 const canvas={width:1280,height:800,ownerDocument:{defaultView:{requestAnimationFrame:cb=>{raf=cb;return 1},cancelAnimationFrame(){}}},getContext:()=>({drawImage:image=>drawn.push(image.n)})};
 const sink=new VideoSink(canvas,(stage)=>losses.push(stage)),images=[1,2,3].map(n=>({n,close(){}}));
 const jobs=images.map(image=>sink.commit({image,decodedAt:performance.timeOrigin+performance.now()},{width:1280,height:800}));assert.deepEqual(drawn,[]);raf();
 assert.deepEqual(drawn,[3]);assert.deepEqual((await Promise.all(jobs)).map(o=>o.drawn),[false,false,true]);assert.deepEqual(losses,['client_present_drop','client_present_drop']);sink.close();
});
test('MP-08/MP-10 native repairs cover only their pixels and retire on the next complete video',async()=>{
 const prior=globalThis.OffscreenCanvas;const drawn=[],canvas={n:'overlay',width:2560,height:1600,style:{opacity:'0'},getContext:()=>({drawImage:image=>drawn.push(image.n),clearRect:()=>drawn.push('clear')})};
 globalThis.OffscreenCanvas=class{constructor(){this.n='flattened'}getContext(){return {drawImage:image=>drawn.push(image.n)}}};
 const sink=new VideoSink(canvas,()=>{});sink.track={stop(){}};sink.canvasOpacity='';sink.canvasPosition='';sink.last={n:1,close(){}};
 try{
  sink.overlay({width:2560,height:1600});assert.deepEqual(drawn,['clear']);assert.equal(canvas.style.opacity,'');
  await sink.commit({image:{n:2,close(){},clone(){return {n:2,close(){}}}},decodedAt:0,writtenAt:1},{key:false});assert.equal(canvas.style.opacity,'0');assert.equal(sink.overlayActive,false);
  sink.snapshot(canvas.getContext('2d'));assert.deepEqual(drawn,['clear','clear',2]);
  await sink.commit({image:{n:3,close(){},clone(){return {n:3,close(){}}}},decodedAt:0,writtenAt:1},{key:true});assert.equal(canvas.style.opacity,'0');assert.equal(sink.overlayActive,false);
  sink.close({preserveFrame:true});assert.deepEqual(drawn,['clear','clear',2,3,'flattened']);assert.equal(canvas.style.opacity,'');
 }finally{globalThis.OffscreenCanvas=prior;}
});
test('MP-08/MP-10 hiding between decode and rAF leaves output retirement to the presenter',async()=>{
 const document=new EventTarget();document.hidden=false;let cancelled=0;
 document.defaultView={requestAnimationFrame:()=>1,cancelAnimationFrame:()=>cancelled++};
 const sink=new VideoSink({ownerDocument:document,getContext:()=>({drawImage(){}})},()=>{});let freed=0;
 const job=sink.commit({image:{close(){freed++}},decodedAt:0},{width:1280,height:800});document.hidden=true;document.dispatchEvent(new Event('visibilitychange'));
 assert.equal((await job).drawn,false);assert.equal(cancelled,1);assert.equal(freed,0);sink.close();
});

test('MP-08/MP-10 repair overlay saves and restores the CSS background',()=>{
 const canvas={width:1280,height:800,style:{opacity:'0',background:'var(--surface)'},getContext:()=>({clearRect(){}})};
 const sink=new VideoSink(canvas,()=>{});sink.video={remove(){},style:{}};sink.canvasBackground=canvas.style.background;
 sink.overlay({width:1280,height:800});assert.equal(canvas.style.background,'transparent');
 sink.close();assert.equal(canvas.style.background,'var(--surface)');
});

test('MP-08/MP-10 hidden key retires previous repairs on visible delta resume',async()=>{
 const document=new EventTarget();document.hidden=true;let raf;
 document.defaultView={requestAnimationFrame:cb=>{raf=cb;return 1},cancelAnimationFrame(){}};
 const canvas={width:1280,height:800,style:{opacity:''},ownerDocument:document,getContext:()=>({clearRect(){}})};
 const sink=new VideoSink(canvas,()=>{});sink.overlayActive=true;
 sink.video={width:1280,height:800,getContext:()=>({drawImage(){}}),remove(){}};
 const frame={width:1280,height:800},image={close(){},clone(){return {close(){}}}};
 assert.equal((await sink.commit(image,{...frame,key:true})).drawn,false);
 document.hidden=false;document.dispatchEvent(new Event('visibilitychange'));
 const resumed=sink.commit(image,{...frame,key:false});raf();assert.equal((await resumed).drawn,true);
 assert.equal(canvas.style.opacity,'0');assert.equal(sink.overlayActive,false);sink.close();
});

for(const key of [false,true])test(`MP-08/MP-10 hidden ${key?'key':'delta'} preserves its base without another visible video`,async()=>{
 const document=new EventTarget();document.hidden=false;let raf;
 document.defaultView={requestAnimationFrame:cb=>{raf=cb;return 1},cancelAnimationFrame(){}};
 const draws=[],canvas={width:1280,height:800,style:{opacity:''},ownerDocument:document,getContext:()=>({clearRect(){}})};
 const sink=new VideoSink(canvas,()=>{});sink.canvasOpacity='';sink.overlayActive=true;
 sink.video={width:1280,height:800,getContext:()=>({drawImage:image=>draws.push(image.n)}),remove(){}};
 let clones=0,closed=0;
 const image=n=>({n,clone(){clones++;return {n,close(){closed++}}}}),frame={width:1280,height:800};
 const first=sink.commit(image(1),{...frame,key:false});raf();await first;
 const hidden=sink.commit(image(2),{...frame,key});document.hidden=true;document.dispatchEvent(new Event('visibilitychange'));
 assert.equal((await hidden).drawn,false);
 // A second hidden output must replace the retained base, without waiting for rAF.
 assert.equal((await sink.commit(image(3),{...frame,key:false})).drawn,false);
 document.hidden=false;document.dispatchEvent(new Event('visibilitychange'));
 assert.equal(draws.at(-1),3);assert.equal(sink.last.n,3);
 assert.equal(sink.overlayActive,false);assert.equal(canvas.style.opacity,'0');
 sink.close();assert.equal(closed,clones);
});

test('MP-08/MP-10 hidden key retires old repairs, then a newer complete delta retires the post-key repair',async()=>{
 const document=new EventTarget();document.hidden=true;let raf,cleared=0;
 document.defaultView={requestAnimationFrame:cb=>{raf=cb;return 1},cancelAnimationFrame(){}};
 const canvas={width:1280,height:800,style:{opacity:''},ownerDocument:document,getContext:()=>({clearRect(){cleared++}})};
 const sink=new VideoSink(canvas,()=>{});sink.canvasOpacity='';sink.overlayActive=true;
 sink.video={width:1280,height:800,getContext:()=>({drawImage(){}}),remove(){}};
 const frame={width:1280,height:800},image={clone(){return {close(){}}}};
 await sink.commit(image,{...frame,key:true});
 sink.overlay(frame);assert.equal(cleared,2);
 document.hidden=false;document.dispatchEvent(new Event('visibilitychange'));
 const delta=sink.commit(image,{...frame,key:false});raf();await delta;
 assert.equal(sink.overlayActive,false);assert.equal(canvas.style.opacity,'0');assert.equal(cleared,3);sink.close();
});

// MP-08/MP-10/MP-11: the mirror's driver canvas is disconnected from layout;
// its accepted pixels are copied into the visible region's captureStream.
// Waiting for a display rAF here adds a second compositor boundary per frame.
test('MP-08/MP-10/MP-11 a disconnected region driver commits before the visible-surface animation frame',async()=>{
 const draws=[],canvas={isConnected:false,width:8,height:8,ownerDocument:{hidden:false,defaultView:{requestAnimationFrame(){assert.fail('an intermediate canvas has no presentation frame to wait for')}}},getContext:()=>({drawImage:image=>draws.push(image)})};
 const image={close(){},clone(){return {close(){}}}},sink=new VideoSink(canvas,()=>{});
 try{const outcome=await sink.commit({image,decodedAt:1},{width:8,height:8});assert.equal(outcome.drawn,true);assert.deepEqual(draws,[image]);assert(Number.isFinite(outcome.committedAt));}
 finally{sink.close()}
});
test('MP-08/MP-10/MP-11 hidden disconnected driver keeps its latest base without a visible-paint claim',async()=>{
 const draws=[],canvas={isConnected:false,width:8,height:8,ownerDocument:{hidden:true},getContext:()=>({drawImage:image=>draws.push(image)})};
 const image={close(){},clone(){return {close(){}}}},sink=new VideoSink(canvas,()=>{});
 try{const outcome=await sink.commit({image,decodedAt:1},{width:8,height:8});assert.equal(outcome.drawn,false);assert.deepEqual(draws,[image]);assert.equal(outcome.committedAt,undefined);}
 finally{sink.close()}
});

// MP-08/MP-10/MP-11: sparse native Chrome damage is an interactive image,
// not a paced movie. It must reach the next compositor paint without a media
// jitter buffer or an extra animation-frame boundary.
test('MP-08/MP-10/MP-11 direct Chrome video commits decoded pixels immediately',async()=>{
 const draws=[],canvas={isConnected:true,width:8,height:8,ownerDocument:{hidden:false,defaultView:{requestAnimationFrame(){assert.fail('interactive Chrome pixels must not wait for rAF')}}},getContext:()=>({drawImage:image=>draws.push(image)})};
 const image={close(){},clone(){return {close(){}}}},sink=new VideoSink(canvas,()=>{},{direct:true});
 try{const job=sink.commit({image,decodedAt:1},{width:8,height:8});job.catch(()=>{});assert.deepEqual(draws,[image]);assert.equal((await job).drawn,true);}
 finally{sink.close()}
});
test('MP-08/MP-10/MP-11 direct Chrome mode preserves hidden output without claiming visible paint',async()=>{
 const draws=[],canvas={width:8,height:8,ownerDocument:{hidden:true},getContext:()=>({drawImage:image=>draws.push(image)})};
 const image={close(){},clone(){return {close(){}}}},sink=new VideoSink(canvas,()=>{},{direct:true});
 try{const outcome=await sink.commit({image,decodedAt:1},{width:8,height:8});assert.equal(outcome.drawn,false);assert.equal(outcome.committedAt,undefined);assert.deepEqual(draws,[image]);}
 finally{sink.close()}
});
test('MP-08/MP-10/MP-11 direct Chrome mode bypasses the live media track',()=>{
 const priorGenerator=globalThis.MediaStreamTrackGenerator,priorStream=globalThis.MediaStream;
 let generated=0;const created=[];
 globalThis.MediaStreamTrackGenerator=class{constructor(){generated++;this.writable={}}stop(){}};
 globalThis.MediaStream=class{};
 const parent={style:{},insertBefore(){}},canvas={parentElement:parent,style:{},dataset:{},width:8,height:8,ownerDocument:{createElement(kind){created.push(kind);return {style:{},dataset:{},setAttribute(){},remove(){}}}}};
 const sink=new VideoSink(canvas,()=>{},{direct:true});
 try{assert.equal(sink.setup({setSink(){assert.fail('Chrome UI must not enter a media jitter buffer')}}),false);assert.equal(generated,0);assert.deepEqual(created,['canvas']);}
 finally{sink.close();globalThis.MediaStreamTrackGenerator=priorGenerator;globalThis.MediaStream=priorStream;}
});

test('MP-08/MP-10/MP-11 direct video pixels use the visible low-latency canvas',async()=>{
 const draws=[];let visible;
 const make=name=>{let context;const node={width:8,height:8,style:{},dataset:{},setAttribute(){},remove(){}};
  node.getContext=(_kind,options)=>context??=( {desynchronized:options?.desynchronized===true,clearRect(){},drawImage(){draws.push({name,desynchronized:this.desynchronized})}} );return node;};
 const document={defaultView:{getComputedStyle:()=>({position:'relative',objectFit:'fill'})},createElement:tag=>{assert.equal(tag,'canvas');return visible=make('visible');}};
 const canvas=make('overlay');canvas.ownerDocument=document;canvas.parentElement={style:{},insertBefore(){}};
 const sink=new VideoSink(canvas,()=>{},{direct:true});
 try{sink.setup({});await sink.commit({image:{clone:()=>({close(){}})}},{width:8,height:8});assert(visible);assert.deepEqual(draws,[{name:'visible',desynchronized:true}]);}
 finally{sink.close()}
});
test('interactive Tab display transfers sibling canvas control to worker OffscreenCanvas and skips main-thread drawImage',async()=>{
 const transferred=[];let mainDraws=0,clears=0;
 const make=name=>{let context;const node={width:8,height:8,style:{},dataset:{},setAttribute(){},remove(){}};
  if(name==='visible')node.transferControlToOffscreen=()=>({marker:'offscreen'});
  node.getContext=()=>{if(name==='visible')mainDraws++;return context??=({clearRect(){clears++},drawImage(){mainDraws++}});};
  return node;};
 const rafs=[];
 const document={defaultView:{getComputedStyle:()=>({position:'relative',objectFit:'fill'}),requestAnimationFrame:cb=>{rafs.push(cb);return rafs.length;}},createElement:()=>make('visible')};
 const canvas=make('overlay');canvas.ownerDocument=document;canvas.parentElement={style:{},insertBefore(){}};
 const sink=new VideoSink(canvas,()=>{},{direct:true,offscreen:true});
 try{
  const decoder={setCanvas(c,opts){transferred.push({c,opts});}};
  sink.setup(decoder);
  assert.deepEqual(transferred,[{c:{marker:'offscreen'},opts:{alpha:false}}]);
  assert.equal(canvas.dataset.displaySink,'worker-canvas');
  const outcome=await sink.commit({image:null,decodedAt:10,committedAt:12},{width:8,height:8,sequence:1});
  assert.equal(outcome.drawn,true);assert.equal(outcome.committedAt,12);
  assert.equal(mainDraws,0,'worker OffscreenCanvas must avoid main-thread 2D drawImage');
  assert.equal(clears,1,'first worker-committed frame retires an empty overlay immediately without waiting two rAFs');
  assert.equal(rafs.length,0,'fresh empty overlay must not schedule 2-rAF hold');
  // Reconnect with a preserved frozen frame still holds the overlay across two rAFs.
  canvas.dataset.displayFrozen='1';sink.awaitingFirst=true;sink.retiredRevision=undefined;
  await sink.commit({image:null,decodedAt:20,committedAt:22},{width:8,height:8,sequence:2});
  assert.equal(clears,1,'frozen reconnect overlay stays visible until two rAFs elapse');
  assert.equal(rafs.length,1);
  rafs.shift()();assert.equal(clears,1);assert.equal(rafs.length,1);
  rafs.shift()();assert.equal(clears,2);assert.equal(canvas.dataset.displayFrozen,undefined);
 }finally{sink.close()}
});

// vidlat r39: two decoded page frames inside one compositor frame must not overwrite each other.
test('MP-08/MP-10 paced page crop draws at most one frame per compositor frame; the newest waiting frame follows',async()=>{
 const draws=[],ticks=[],drops=[];
 const view={requestAnimationFrame:cb=>{ticks.push(cb);return ticks.length},cancelAnimationFrame(){}};
 const canvas={isConnected:true,width:8,height:8,ownerDocument:{hidden:false,defaultView:view},getContext:()=>({drawImage:image=>draws.push(image.n)})};
 const frame=n=>({image:{n,close(){},clone(){return {close(){}}}},decodedAt:1});
 const sink=new VideoSink(canvas,stage=>drops.push(stage),{direct:true,paced:true});
 const settle=()=>new Promise(resolve=>setTimeout(resolve,5));
 const tick=async()=>{ticks.shift()?.();await settle();};
 try{
  const first=sink.commit(frame(1),{width:8,height:8});
  assert.deepEqual(draws,[1],'a frame in an idle compositor frame draws at once');assert.equal((await first).drawn,true);
  const second=sink.commit(frame(2),{width:8,height:8});await settle();
  assert.deepEqual(draws,[1],'a second frame in the same compositor frame waits instead of overwriting the first');
  await tick();assert.deepEqual(draws,[1,2],'it is drawn after that frame, before the next one is composed');assert.equal((await second).drawn,true);
  // Decode-ahead hands several frames over inside one compositor frame: the first draws, only the newest waits.
  await tick();await tick();
  const burst=[3,4,5].map(n=>sink.commit(frame(n),{width:8,height:8}));
  assert.deepEqual(draws,[1,2,3]);
  await tick();assert.deepEqual(draws,[1,2,3,5],'the newest waiting frame is drawn next');
  assert.deepEqual((await Promise.all(burst)).map(o=>o.drawn),[true,false,true]);assert.deepEqual(drops,['client_present_drop']);
  await tick();await tick();const idle=sink.commit(frame(6),{width:8,height:8});assert.deepEqual(draws,[1,2,3,5,6],'after an idle frame the next draw is immediate again');await idle;
 }finally{sink.close()}
});
test('MP-08/MP-10 paced page crop in sustained motion lets three frames wait; sparse updates still keep only the newest',async()=>{
 const draws=[];
 const ticks=[],view={requestAnimationFrame:cb=>{ticks.push(cb);return ticks.length},cancelAnimationFrame(){}};
 const canvas={isConnected:true,width:8,height:8,ownerDocument:{hidden:false,defaultView:view},getContext:()=>({drawImage:image=>draws.push(image.n)})};
 const frame=n=>({image:{n,close(){},clone(){return {close(){}}}},decodedAt:1});
 const sink=new VideoSink(canvas,()=>{},{direct:true,paced:true});
 const settle=()=>new Promise(resolve=>setTimeout(resolve,5));
 const tick=async()=>{ticks.shift()?.();await settle();};
 try{
  // Sparse: four frames inside one compositor frame, the first draws, only the newest of the rest waits.
  [1,2,3,4].map(n=>sink.commit(frame(n),{width:8,height:8}));
  await tick();assert.deepEqual(draws,[1,4]);await tick();await tick();draws.length=0;
  // Eight commits within 250 ms make the page a sustained motion.
  for(let n=10;n<18;n++){sink.commit(frame(n),{width:8,height:8});await tick();}
  draws.length=0;
  const burst=[20,21,22,23,24].map(n=>sink.commit(frame(n),{width:8,height:8}));
  assert.deepEqual(draws,[20]);
  await tick();await tick();await tick();
  assert.deepEqual(draws,[20,22,23,24],'the three newest waiting frames are all drawn, in order');
  assert.deepEqual((await Promise.all(burst)).map(o=>o.drawn),[true,false,true,true,true]);
 }finally{sink.close()}
});
test('MP-08/MP-10 paced page crop leaves nothing waiting when the document hides',async()=>{
 const draws=[],view={requestAnimationFrame:()=>1,cancelAnimationFrame(){}},document=new EventTarget();document.hidden=false;document.defaultView=view;
 const canvas={isConnected:true,width:8,height:8,ownerDocument:document,getContext:()=>({drawImage:image=>draws.push(image.n)})};
 const frame=n=>({image:{n,close(){},clone(){return {close(){}}}},decodedAt:1});
 const sink=new VideoSink(canvas,()=>{},{direct:true,paced:true});
 try{
  await sink.commit(frame(1),{width:8,height:8});const waiting=sink.commit(frame(2),{width:8,height:8});
  document.hidden=true;document.dispatchEvent(new Event('visibilitychange'));
  assert.equal((await waiting).drawn,false);assert.equal(sink.frameDrawn,false);
 }finally{sink.close()}
});

test('MP-08/MP-10 paced page crop does not hold frames in a document whose animation frames never run',async()=>{
 const draws=[],view={requestAnimationFrame:()=>1,cancelAnimationFrame(){}};
 const canvas={isConnected:true,width:8,height:8,ownerDocument:{hidden:false,defaultView:view},getContext:()=>({drawImage:image=>draws.push(image.n)})};
 const frame=n=>({image:{n,close(){},clone(){return {close(){}}}},decodedAt:1});
 const sink=new VideoSink(canvas,()=>{},{direct:true,paced:true});
 try{
  const jobs=[1,2].map(n=>sink.commit(frame(n),{width:8,height:8}));
  assert.deepEqual(draws,[1]);
  assert.equal((await jobs[1]).drawn,true);assert.deepEqual(draws,[1,2],'the timer hands the next frame over within about 50 ms');
 }finally{sink.close()}
});
test('Row 487: a new media element keeps the overlay (the frozen previous picture) until it presents its first frame',async()=>{
 const canvas={width:1280,height:800,style:{opacity:''},dataset:{},getContext:()=>({clearRect(){},drawImage(){}})};
 const sink=new VideoSink(canvas,()=>{});let presented;
 sink.track={stop(){}};sink.video={requestVideoFrameCallback:cb=>{presented=cb;return 1},cancelVideoFrameCallback(){},remove(){},style:{}};sink.awaitingFirst=true;sink.canvasOpacity='';
 sink.observePresentation(sink.video);
 const image=()=>({timestamp:1,close(){},clone(){return {close(){}}}});
 await sink.commit({image:image(),decodedAt:0,writtenAt:1},{sequence:1});
 assert.equal(canvas.style.opacity,'','written but not yet on screen: the previous picture stays (no empty pane)');
 presented(0,{mediaTime:0.000001,presentationTime:1,expectedDisplayTime:2,presentedFrames:1});
 assert.equal(canvas.style.opacity,'0','on screen: the overlay retires');
 await sink.commit({image:image(),decodedAt:0,writtenAt:1},{sequence:2});assert.equal(canvas.style.opacity,'0','later frames retire it at once');
 sink.close();
 // An element that never reports a presented frame lets the overlay go after a bound.
 const canvas2={width:1280,height:800,style:{opacity:''},dataset:{},getContext:()=>({clearRect(){},drawImage(){}})};
 const sink2=new VideoSink(canvas2,()=>{});sink2.track={stop(){}};sink2.video={requestVideoFrameCallback:()=>1,cancelVideoFrameCallback(){},remove(){},style:{}};sink2.awaitingFirst=true;
 await sink2.commit({image:image(),decodedAt:0,writtenAt:1},{sequence:1});assert.equal(canvas2.style.opacity,'');
 await new Promise(resolve=>setTimeout(resolve,300));assert.equal(canvas2.style.opacity,'0');sink2.close();
});
test('Row 487 #1722 review: a repair drawn after the pending first frame stays; the fallback is armed once',async()=>{
 const make=()=>{const canvas={width:1280,height:800,style:{opacity:''},dataset:{},getContext:()=>({clearRect(){},drawImage(){}})};
  const sink=new VideoSink(canvas,()=>{});let presented;sink.track={stop(){}};sink.video={requestVideoFrameCallback:cb=>{presented=cb;return 1},cancelVideoFrameCallback(){},remove(){},style:{}};sink.awaitingFirst=true;sink.canvasOpacity='';
  sink.observePresentation(sink.video);return {canvas,sink,present:()=>presented(0,{mediaTime:0.000001,presentationTime:1,expectedDisplayTime:2,presentedFrames:1})};};
 const image=()=>({timestamp:1,close(){},clone(){return {close(){}}}});
 // video N written, then a repair for N+1 drawn onto the overlay, then N presents: the repair is newer and stays.
 {const {canvas,sink,present}=make();await sink.commit({image:image(),decodedAt:0,writtenAt:1},{sequence:1});sink.overlay({width:1280,height:800});
  present();assert.equal(sink.overlayActive,true,'the newer repair stays');assert.notEqual(canvas.style.opacity,'0');sink.close();}
 // the same through the fallback timer
 {const {canvas,sink}=make();await sink.commit({image:image(),decodedAt:0,writtenAt:1},{sequence:1});sink.overlay({width:1280,height:800});
  await new Promise(resolve=>setTimeout(resolve,300));assert.equal(sink.overlayActive,true);assert.notEqual(canvas.style.opacity,'0');sink.close();}
 // writes every 100 ms with no presentation callback: the fallback still fires 250 ms after the first write
 {const {canvas,sink}=make();const started=Date.now();await sink.commit({image:image(),decodedAt:0,writtenAt:1},{sequence:1});
  for(let i=0;i<4&&canvas.style.opacity!=='0';i++){await new Promise(resolve=>setTimeout(resolve,100));await sink.commit({image:image(),decodedAt:0,writtenAt:1},{sequence:2+i});}
  assert.equal(canvas.style.opacity,'0',`retired ${Date.now()-started} ms after the first write`);assert(Date.now()-started<400);sink.close();}
});
test('Row 487 grey frame: a new canvas sink keeps the overlay until its first frame has had two animation frames to reach the screen',async()=>{
 const rafs=[];const view={requestAnimationFrame:cb=>{rafs.push(cb);return rafs.length},cancelAnimationFrame(){}};
 const run=()=>{const cbs=rafs.splice(0);for(const cb of cbs)cb();};
 const make=()=>{const canvas={width:1280,height:800,style:{opacity:''},dataset:{},ownerDocument:{defaultView:view},getContext:()=>({clearRect(){},drawImage(){}})};
  const sink=new VideoSink(canvas,()=>{});sink.video={width:0,height:0,getContext:()=>({drawImage(){}}),remove(){},style:{}};sink.awaitingFirst=true;sink.canvasOpacity='';return {canvas,sink};};
 const image=()=>({close(){},clone(){return {close(){}}}});
 {const {canvas,sink}=make();const job=sink.commit({image:image(),decodedAt:0},{width:1280,height:800});run();await job;
  assert.equal(canvas.style.opacity,'','drawn into the new (desynchronized) canvas, not yet on screen: the frozen picture stays');
  run();assert.equal(canvas.style.opacity,'');run();assert.equal(canvas.style.opacity,'0','two frames later it retires');sink.close();}
 {const {canvas,sink}=make();const job=sink.commit({image:image(),decodedAt:0},{width:1280,height:800});run();await job;sink.overlay({width:1280,height:800});
  run();run();assert.equal(sink.overlayActive,true,'a repair drawn meanwhile is newer and stays');assert.notEqual(canvas.style.opacity,'0');sink.close();}
});
test('skipDraw retains cloned VideoFrame and sizes canvas without 2D drawImage',async()=>{
 let draws=0,closed=0;
 const canvas={isConnected:false,width:0,height:0,ownerDocument:{hidden:false},getContext:()=>({drawImage(){draws++}})};
 const image={n:7,clone(){return {n:7,close(){closed++}}}};
 const sink=new VideoSink(canvas,()=>{},{direct:true,skipDraw:true});
 const outcome=await sink.commit({image,decodedAt:1},{width:640,height:360});
 assert.equal(outcome.drawn,true);assert.equal(draws,0);assert.equal(canvas.width,640);assert.equal(canvas.height,360);assert.equal(sink.last.n,7);
 sink.close();assert.equal(closed,1);
});
test('skipDraw materializes the last decoded VideoFrame onto the driver canvas before a partial tiles repair',async()=>{
 const draws=[];let closed=0;
 const canvas={isConnected:false,width:0,height:0,ownerDocument:{hidden:false},getContext:()=>({drawImage:(img,x,y,w,h)=>draws.push({n:img.n,x,y,w,h})})};
 const image={n:42,clone(){return {n:42,close(){closed++}}}};
 const sink=new VideoSink(canvas,()=>{},{direct:true,skipDraw:true});
 await sink.commit({image,decodedAt:1},{width:640,height:360});
 assert.equal(draws.length,0);
 // First partial repair after skipped video frame materializes the full base before tiles draw on top.
 sink.overlay({width:640,height:360},true);
 assert.deepEqual(draws,[{n:42,x:0,y:0,w:640,h:360}]);
 // A subsequent partial repair does not redraw the stale video base over the prior tiles.
 sink.overlay({width:640,height:360},true);
 assert.equal(draws.length,1);
 // Snapshot also reads the retained video frame if no repair materialized it yet.
 await sink.commit({image:{n:43,clone(){return {n:43,close(){closed++}}}},decodedAt:2},{width:640,height:360});
 const snap=[];sink.snapshot({globalCompositeOperation:'source-over',drawImage:(img)=>snap.push(img.n)});
 assert.deepEqual(snap,[43]);
 sink.close();assert.equal(closed,2);
});
test('skipDraw paced frames commit synchronously on the next rAF boundary when two frames arrive before first paint',async()=>{
 const ticks=[];
 const view={requestAnimationFrame:cb=>{ticks.push(cb);return ticks.length},cancelAnimationFrame(){}};
 const canvas={isConnected:false,width:8,height:8,ownerDocument:{hidden:false,defaultView:view},getContext:()=>({drawImage(){}})};
 const frame=n=>({image:{n,close(){},clone(){return {n,close(){}}}},decodedAt:n});
 const sink=new VideoSink(canvas,()=>{},{direct:true,paced:true,skipDraw:true});
 try{
  const first=sink.commit(frame(1),{width:8,height:8});
  assert.equal((await first).drawn,true);
  let secondDone=false;
  const second=sink.commit(frame(2),{width:8,height:8}).then(o=>{secondDone=true;return o;});
  assert.equal(secondDone,false);
  ticks.shift()?.();
  // Frame 2 commits synchronously in the rAF tick without setTimeout deferral.
  assert.equal(sink.last.n,2);
  assert.equal((await second).drawn,true);
  assert.equal(secondDone,true);
 }finally{sink.close()}
});
test('worker-direct external sink rebinds via sinkFactory on decoder replacement, preserves disjoint tile repairs, and reports snapshot presence',async()=>{
 const draws=[];const attached=[];
 const canvas={isConnected:false,width:640,height:360,dataset:{},ownerDocument:{hidden:false},getContext:()=>({drawImage:(img,x,y,w,h)=>draws.push({n:img.n??'canvas',x,y,w,h})})};
 let factoryCalls=0;
 const sink=new VideoSink(canvas,()=>{},{direct:true,skipDraw:true,sinkFactory:()=>({id:++factoryCalls})});
 const dec1={sinks:[],setSink(w){this.sinks.push(w);attached.push(['d1',w.id]);},writeSink(){},lastSinkFrame:async()=>({n:77,close(){},clone(){return {n:77,close(){}}}})};
 const dec2={sinks:[],setSink(w){this.sinks.push(w);attached.push(['d2',w.id]);},writeSink(){}};
 try{
  sink.ensureExternalSink(()=>dec1);
  assert.deepEqual(attached,[['d1',1]]);
  await sink.commit({writtenAt:10,decodedAt:5,timestamp:100},{width:640,height:360,sequence:1});
  const emptySnap=[];
  assert.equal(sink.snapshot({globalCompositeOperation:'source-over',drawImage:(img)=>emptySnap.push(img)}),false);
  assert.equal(emptySnap.length,0);
  await sink.syncLast();
  sink.overlay({width:640,height:360},true);
  assert.equal(draws.length,1);
  assert.equal(draws[0].n,77);
  sink.overlay({width:640,height:360},true);
  assert.equal(draws.length,1,'second disjoint tile repair must not overwrite prior patched canvas with stale video frame');
  const fullSnap=[];
  assert.equal(sink.snapshot({globalCompositeOperation:'source-over',drawImage:(img)=>fullSnap.push(img)}),true);
  assert.deepEqual(fullSnap,[canvas],'snapshot returns the complete patched canvas instead of stale video frame');
  assert.equal(sink.setup(dec2),true);
  assert.deepEqual(attached,[['d1',1],['d2',2]]);
 }finally{sink.close()}
});
test('V4 paced page crop avoids desynchronized front-buffer tearing and commits synchronously inside rAF',async()=>{
 const ctxOpts=[],draws=[],ticks=[];
 const make=name=>{let context;const node={width:8,height:8,isConnected:true,style:{},dataset:{},setAttribute(){},remove(){}};
  node.getContext=(_kind,options)=>{ctxOpts.push({name,desynchronized:options?.desynchronized===true});return context??=({clearRect(){},drawImage:img=>draws.push(img.n)});};return node;};
 const view={getComputedStyle:()=>({position:'relative',objectFit:'fill'}),requestAnimationFrame:cb=>{ticks.push(cb);return ticks.length},cancelAnimationFrame(){}};
 const document={hidden:false,defaultView:view,createElement:()=>make('visible')};
 const canvas=make('overlay');canvas.ownerDocument=document;canvas.parentElement={style:{},insertBefore(){}};
 const frame=n=>({image:{n,close(){},clone(){return {n,close(){}}}},decodedAt:n});
 const sink=new VideoSink(canvas,()=>{},{direct:true,paced:true});
 try{
  sink.setup({});
  assert.equal(ctxOpts.some(c=>c.desynchronized),false,'paced page crop must not use desynchronized 2D context');
  const first=sink.commit(frame(1),{width:8,height:8});
  assert.deepEqual(draws,[1]);assert.equal((await first).drawn,true);
  let secondDone=false;
  const second=sink.commit(frame(2),{width:8,height:8}).then(o=>{secondDone=true;return o;});
  assert.equal(secondDone,false);
  ticks.shift()?.();
  assert.deepEqual(draws,[1,2],'waiting frame commits synchronously inside rAF without setTimeout(0) deferral');
  assert.equal((await second).drawn,true);
 }finally{sink.close()}
});
test('sibling video sink mirrors canvas visibility, display:none, and z-index across ancestor attribute changes without frame-metadata reflows',()=>{
 const priorMutation=globalThis.MutationObserver;
 const observed=[];let onMutate=null,computedCalls=0;
 globalThis.MutationObserver=class{
  constructor(cb){onMutate=cb;}
  observe(node,opts){observed.push({node,opts});}
  disconnect(){}
 };
 try{
  let windowFront=true,hideDisplay=false;
  const video={style:{},dataset:{},setAttribute(){},remove(){}};
  const root={style:{},parentElement:null};
  const parent={style:{position:'relative'},parentElement:root,insertBefore(){}};
  const view={getComputedStyle(el){
   if(el===canvas){
    computedCalls++;
    return {position:'absolute',objectFit:'fill',visibility:windowFront?'visible':'hidden',display:hideDisplay?'none':'block',zIndex:'9'};
   }
   return {position:'relative'};
  }};
  const document={hidden:false,defaultView:view,createElement:()=>video};
  const canvas={width:320,height:200,offsetLeft:0,offsetTop:0,offsetWidth:320,offsetHeight:200,hidden:false,style:{},dataset:{},ownerDocument:document,parentElement:parent,getContext:()=>({clearRect(){},drawImage(){}})};
  const sink=new VideoSink(canvas,()=>{},{direct:true});
  try{
   sink.setup({});
   assert.deepEqual(observed.map(o=>o.node),[canvas,parent,root]);
   assert.equal(video.style.zIndex,'9');
   assert.equal(video.style.visibility,'');
   assert.equal(video.style.display,'');
   // Ancestor toggles data-window-front off -> sibling video hides too.
   windowFront=false;
   onMutate([{target:parent,attributeName:'data-window-front'}]);
   assert.equal(video.style.visibility,'hidden');
   // Ancestor toggles data-window-front back on -> sibling video restores inherited visibility.
   windowFront=true;
   onMutate([{target:parent,attributeName:'data-window-front'}]);
   assert.equal(video.style.visibility,'');
   // CSS display:none on canvas mirrors to sibling video.
   hideDisplay=true;
   onMutate([{target:parent,attributeName:'data-hide-display'}]);
   assert.equal(video.style.display,'none');
   hideDisplay=false;
   onMutate([{target:parent,attributeName:'data-hide-display'}]);
   assert.equal(video.style.display,'');
   // Per-frame data-display-* / data-stream-* telemetry writes on canvas must not trigger sync reflows.
   const before=computedCalls;
   onMutate([{target:canvas,attributeName:'data-display-sequence'},{target:canvas,attributeName:'data-display-decoded-at'},{target:canvas,attributeName:'data-stream-kind'}]);
   assert.equal(computedCalls,before);
  }finally{sink.close()}
 }finally{globalThis.MutationObserver=priorMutation}
});
test('retireOverlay clears the overlay canvas once per overlay revision instead of every video frame',async()=>{
 let clears=0;
 const make=()=>{let context;const node={width:8,height:8,isConnected:true,style:{},dataset:{},setAttribute(){},remove(){}};
  node.getContext=()=>context??=({clearRect(){clears++},drawImage(){}});return node;};
 const document={hidden:false,defaultView:{getComputedStyle:()=>({position:'relative',objectFit:'fill'})},createElement:()=>make()};
 const canvas=make();canvas.ownerDocument=document;canvas.parentElement={style:{},insertBefore(){}};
 const sink=new VideoSink(canvas,()=>{},{direct:true});
 const frame=()=>({image:{close(){},clone(){return {close(){}}}},decodedAt:1});
 try{
  sink.setup({});
  await sink.commit(frame(),{width:8,height:8});
  sink.firstPresented();
  const afterFirst=clears;
  assert.equal(afterFirst,1);
  await sink.commit(frame(),{width:8,height:8});
  await sink.commit(frame(),{width:8,height:8});
  assert.equal(clears,afterFirst,'steady video frames must not clearRect the already-retired overlay canvas');
  sink.overlay({width:8,height:8});
  const afterOverlay=clears;
  await sink.commit(frame(),{width:8,height:8});
  assert.equal(clears,afterOverlay+1,'a new overlay revision clears once on the next video frame');
 }finally{sink.close()}
});
test('a picture drawn by the worker stays on the screen when the display closes, and shows in snapshots',async()=>{
 const drawn=[],prior=globalThis.OffscreenCanvas;let clears=0;
 const context=()=>({drawImage(image){drawn.push(image.name)},clearRect(){clears++}});
 globalThis.OffscreenCanvas=class{constructor(width,height){this.width=width;this.height=height;this.name='copy';this.context=context();}getContext(){return this.context;}};
 const make=name=>{const own=context();return {name,width:8,height:8,style:{},dataset:{},setAttribute(){},remove(){this.removed=true},getContext(){return own;},transferControlToOffscreen:()=>({})};};
 let video;
 const document={defaultView:{getComputedStyle:()=>({position:'relative',objectFit:'fill'})},createElement:()=>video=make('worker picture')};
 const open=()=>{const canvas=make('overlay');canvas.style.opacity='';canvas.ownerDocument=document;canvas.parentElement={style:{},insertBefore(){}};const sink=new VideoSink(canvas,()=>{},{direct:true,offscreen:true});sink.setup({setCanvas(){}});return {canvas,sink};};
 try{
  const empty=open();
  assert.equal(empty.sink.snapshot(context()),false,'nothing to show before the first picture');
  empty.sink.close({preserveFrame:true});
  assert.deepEqual(drawn,[]);assert.equal(empty.canvas.dataset.displayFrozen,undefined);
  const {canvas,sink}=open();
  await sink.commit({image:null,decodedAt:10,committedAt:12},{width:8,height:8,sequence:1});
  assert.equal(canvas.style.opacity,'0');
  assert.equal(sink.snapshot(context()),true);assert.deepEqual(drawn.splice(0),['worker picture']);
  const before=clears;
  sink.close({preserveFrame:true});
  assert.deepEqual(drawn,['worker picture','copy'],'the picture is copied onto the canvas that stays');
  assert.equal(clears,before);assert.equal(canvas.dataset.displayFrozen,'1');assert.equal(video.removed,true);
  assert.equal(canvas.style.opacity,'','the canvas that stays is visible');
 }finally{globalThis.OffscreenCanvas=prior;}
});
test('row 1448 the front canvas lies over the page copy only after a press and leaves once the video is on the screen',async t=>{
 t.mock.timers.enable({apis:['setTimeout']});
 const nodes=[],shown=[],rafs=[];let observe;const prior=globalThis.MutationObserver;globalThis.MutationObserver=class{constructor(f){observe=f}observe(){}disconnect(){}};
 const make=()=>{const node={width:8,height:8,style:{},dataset:{},hidden:false,removed:false,setAttribute(){},remove(){node.removed=true},getContext:()=>({clearRect(){}}),transferControlToOffscreen:()=>node};nodes.push(node);return node;};
 const document={defaultView:{getComputedStyle:node=>({position:'absolute',objectFit:'fill',display:node.hidden?'none':'block'}),requestAnimationFrame:f=>rafs.push(f)},createElement:make};
 // As in a browser: a hidden canvas measures 0x0 and is not displayed, while its style already holds its place.
 const canvas=make();Object.assign(canvas,{hidden:true,offsetLeft:0,offsetTop:0,offsetWidth:0,offsetHeight:0,style:{left:'3px',top:'4px',width:'8px',height:'9px'}});canvas.ownerDocument=document;canvas.parentElement={style:{},insertBefore(){}};
 const sink=new VideoSink(canvas,()=>{},{direct:true,offscreen:true});
 try{
  sink.setup({setCanvas(){},setFront(){},showFront:on=>shown.push(on)});const front=nodes[2];
  assert.equal(front.hidden,true);assert.equal(front.style.pointerEvents,'none');
  sink.armFront();sink.armFront();assert.equal(front.hidden,false);assert.deepEqual(shown,[true]);
  assert.deepEqual([front.style.left,front.style.top,front.style.width,front.style.height,front.style.display],['3px','4px','8px','9px',''],'it can be seen while the video canvas is hidden');
  assert.equal(front.style.zIndex,'1','above the page copy, whose frame has layer 1');
  t.mock.timers.tick(1200);assert.equal(front.hidden,true,'a press that changes nothing');assert.deepEqual(shown,[true,false]);
  sink.armFront();canvas.hidden=false;observe();assert.equal(front.hidden,false,'the video canvas is not on the screen yet');assert.equal(front.style.zIndex,'1','the page copy is still there: under it, the old page would be seen again');
  rafs.shift()();rafs.shift()();assert.deepEqual([front.hidden,front.style.zIndex,shown.length],[false,'1',3],'the page copy goes in this frame, the front canvas not yet');
  rafs.shift()();rafs.shift()();assert.equal(front.hidden,true);assert.equal(rafs.length,0);assert.deepEqual(shown,[true,false,true,false]);
  sink.armFront();assert.equal(front.hidden,true,'video is showing already');
  canvas.hidden=true;observe();sink.armFront();canvas.hidden=false;observe();assert.equal(front.hidden,false);
  canvas.hidden=true;observe();assert.equal(front.hidden,true,'the page copy is back before the front canvas had left: it does not stay over the page');
  sink.armFront();for(let i=0;i<5;i++)rafs.splice(0).forEach(f=>f());assert.equal(front.hidden,false,'a late frame of the visit before does not take the next one away');
  sink.close();assert.equal(front.removed,true);
 }finally{sink.close();globalThis.MutationObserver=prior;}
});
test('hidden VideoSink skips layout/style reflows on ancestor attribute churn in Mirror2 mode and syncs when shown',()=>{
 const priorMutation=globalThis.MutationObserver,priorResize=globalThis.ResizeObserver;
 let onMutate=null,onResize=null,computedCalls=0,offsetReads=0,styleWrites=0;
 globalThis.MutationObserver=class{constructor(cb){onMutate=cb;}observe(){}disconnect(){}};
 globalThis.ResizeObserver=class{constructor(cb){onResize=cb;}observe(){}disconnect(){}};
 try{
  const trackedStyle=()=>new Proxy({},{set(target,key,value){styleWrites++;target[key]=value;return true;}});
  const nodes=[];
  const make=()=>{const node={width:8,height:8,style:trackedStyle(),dataset:{},hidden:false,setAttribute(){},remove(){},getContext:()=>({clearRect(){}}),transferControlToOffscreen:()=>node};nodes.push(node);return node;};
  const parent={style:{position:'relative'},parentElement:null,insertBefore(){}};
  const document={hidden:false,defaultView:{getComputedStyle(el){if(el===canvas)computedCalls++;return {position:'absolute',objectFit:'fill',display:el.hidden?'none':'block',zIndex:'1'};}},createElement:make};
  const canvas=make();
  canvas.hidden=true;canvas.ownerDocument=document;canvas.parentElement=parent;
  canvas.style={left:'5px',top:'6px',width:'80px',height:'40px',position:'absolute',opacity:'',background:''};
  for(const prop of ['offsetLeft','offsetTop','offsetWidth','offsetHeight']){
   Object.defineProperty(canvas,prop,{get(){offsetReads++;return 0;},configurable:true});
  }
  const sink=new VideoSink(canvas,()=>{},{direct:true,offscreen:true});
  try{
   sink.setup({setCanvas(){},setFront(){},showFront(){}});
   const afterSetupComputed=computedCalls,afterSetupOffset=offsetReads,afterSetupWrites=styleWrites;
   // Ancestor mutations (e.g. Mirror2 packet/scroll thumb attributes) while hidden must do zero reflows/style writes.
   for(let i=0;i<20;i++){
    onMutate([{target:parent,attributeName:'data-mirror-sequence'}]);
    onResize();
   }
   assert.equal(computedCalls,afterSetupComputed,'hidden VideoSink must not call getComputedStyle on ancestor mutations');
   assert.equal(offsetReads,afterSetupOffset,'hidden VideoSink must not read offset* layout metrics while hidden');
   assert.equal(styleWrites,afterSetupWrites,'hidden VideoSink must not rewrite sibling styles while hidden');
   // armFront() immediately syncs front canvas geometry when unhiding front over Mirror2.
   const front=nodes[2];
   sink.armFront();
   assert.equal(front.hidden,false);
   assert.deepEqual([front.style.left,front.style.top,front.style.width,front.style.height],['5px','6px','80px','40px']);
   // Unhiding the hidden sink canvas immediately unhides and positions the video sibling too.
   const video=nodes[1];
   canvas.hidden=false;
   for(const [k,v] of [['offsetLeft',12],['offsetTop',18],['offsetWidth',320],['offsetHeight',200]]){
    Object.defineProperty(canvas,k,{get(){offsetReads++;return v;},configurable:true});
   }
   onMutate([{target:canvas,attributeName:'hidden'}]);
   assert.equal(video.hidden,false);
   assert.deepEqual([video.style.left,video.style.top,video.style.width,video.style.height],['12px','18px','320px','200px']);
  }finally{sink.close();}
 }finally{globalThis.MutationObserver=priorMutation;globalThis.ResizeObserver=priorResize;}
});
