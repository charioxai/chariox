// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: completed-response identity and memory bounds.
import test from 'node:test';import assert from 'node:assert/strict';
import {BrowserResponseBodies}from'./browser-controller-response-bodies.mjs';
const address='https://public.example/style.css';
const event=(cache,method,params,sessionId='S')=>cache.observe({method,sessionId,params:{requestId:'r',...params}});
const world=(connection,sessionId='S',frame='F',loader='D')=>({connection,sessionId,frame:{id:frame,loaderId:loader}});
test('MP-11: only a completed response in the same session/frame/document can be read',async()=>{
 const c=new BrowserResponseBodies(),calls=[],connection={async send(...args){calls.push(args);return{body:'a{color:red}',base64Encoded:false}}};
 event(c,'Network.requestWillBeSent',{frameId:'F',loaderId:'D',request:{url:address}});
 event(c,'Network.responseReceived',{frameId:'F',loaderId:'D',response:{url:address}});
 assert.equal(await c.read(world(connection),address),null);assert.equal(calls.length,0);
 event(c,'Network.loadingFinished',{});
 for(const w of [world(connection,'other'),world(connection,'S','other'),world(connection,'S','F','new')])assert.equal(await c.read(w,address),null);
 assert.equal((await c.read(world(connection),address)).toString(),'a{color:red}');assert.deepEqual(calls,[['Network.getResponseBody',{requestId:'r'},'S']]);
 c.drop('S');assert.equal(await c.read(world(connection),address),null);
});
test('MP-11: redirects keep only observed aliases; failures and reconnects retire metadata',async()=>{
 const c=new BrowserResponseBodies(),connection={async send(){return{body:Buffer.from('font').toString('base64'),base64Encoded:true}}};
 event(c,'Network.requestWillBeSent',{frameId:'F',loaderId:'D',request:{url:address}});
 event(c,'Network.requestWillBeSent',{frameId:'F',loaderId:'D',request:{url:address+'?redirect=1'}});
 event(c,'Network.loadingFinished',{});
 assert.equal((await c.read(world(connection),address)).toString(),'font');assert.equal((await c.read(world(connection),address+'?redirect=1')).toString(),'font');
 assert.equal(await c.read(world(connection),address,1),null);c.clear();assert.equal(await c.read(world(connection),address),null);
 event(c,'Network.requestWillBeSent',{frameId:'F',loaderId:'D',request:{url:address}});event(c,'Network.loadingFailed',{});event(c,'Network.loadingFinished',{});assert.equal(await c.read(world(connection),address),null);
});
test('MP-11: both metadata maps stay bounded',()=>{const c=new BrowserResponseBodies();for(let i=0;i<5000;i++){c.observe({sessionId:'S',method:'Network.responseReceived',params:{requestId:String(i),frameId:'F',loaderId:'D',response:{url:address+'?n='+i}}});c.observe({sessionId:'S',method:'Network.loadingFinished',params:{requestId:String(i)}})}assert(c.loaded.size<=4096);for(let i=0;i<5000;i++)c.observe({sessionId:'S',method:'Network.responseReceived',params:{requestId:String(i),frameId:'F',loaderId:'D',response:{url:address}}});assert(c.requests.size<=4096);for(let i=0;i<5000;i++)c.observe({sessionId:'S',method:'Page.frameAttached',params:{frameId:`C${i}`,parentFrameId:'F'}});assert(c.frames.size<=4096);});

test('MP-10/MP-11 Row 1449: same-origin child and srcdoc iframe responses read cleanly while isolating cross-origin, detached, and navigated frames',async()=>{
 const c=new BrowserResponseBodies(),bodies=new Map([
  ['rc1',{body:'.c1::after{content:"→"}',base64Encoded:false}],
  ['rsd',{body:'.sd::after{content:"★"}',base64Encoded:false}],
  ['rgc',{body:'.gc{color:green}',base64Encoded:false}],
  ['rxo',{body:'.xo{color:red}',base64Encoded:false}],
  ['rxs',{body:'.xs{color:red}',base64Encoded:false}],
  ['rdata',{body:'.data{color:red}',base64Encoded:false}],
  ['rc2',{body:'.c2{color:blue}',base64Encoded:false}],
 ]);
 const connection={async send(_m,{requestId}){return bodies.get(requestId);}};
 const obs=(method,params,sessionId='S')=>c.observe({method,sessionId,params});
 const finish=(requestId,frameId,loaderId,url,type='Stylesheet')=>{
  obs('Network.requestWillBeSent',{requestId,frameId,loaderId,type,request:{url}});
  obs('Network.responseReceived',{requestId,frameId,loaderId,type,response:{url}});
  obs('Network.loadingFinished',{requestId});
 };
 // Top frame F (D1) on https://site.example
 obs('Page.frameNavigated',{frame:{id:'F',loaderId:'D1',url:'https://site.example/',securityOrigin:'https://site.example'}});
 // Same-origin child C1, unsandboxed srcdoc SD1, nested same-origin grandchild GC1
 obs('Page.frameAttached',{frameId:'C1',parentFrameId:'F'});
 obs('Page.frameNavigated',{frame:{id:'C1',parentId:'F',loaderId:'LC1',url:'https://site.example/c1.html',securityOrigin:'https://site.example'}});
 obs('Page.frameAttached',{frameId:'SD1',parentFrameId:'F'});
 obs('Page.frameNavigated',{frame:{id:'SD1',parentId:'F',loaderId:'LSD1',url:'about:srcdoc',securityOrigin:'://'}});
 obs('Page.frameAttached',{frameId:'GC1',parentFrameId:'C1'});
 obs('Page.frameNavigated',{frame:{id:'GC1',parentId:'C1',loaderId:'LGC1',url:'https://site.example/gc.html',securityOrigin:'https://site.example'}});
 // Cross-origin child XO, srcdoc inside XO (XS), and opaque data: child (DATA)
 obs('Page.frameAttached',{frameId:'XO',parentFrameId:'F'});
 obs('Page.frameNavigated',{frame:{id:'XO',parentId:'F',loaderId:'LXO',url:'https://other.example/x.html',securityOrigin:'https://other.example'}});
 obs('Page.frameAttached',{frameId:'XS',parentFrameId:'XO'});
 obs('Page.frameNavigated',{frame:{id:'XS',parentId:'XO',loaderId:'LXS',url:'about:srcdoc',securityOrigin:'://'}});
 obs('Page.frameAttached',{frameId:'DATA',parentFrameId:'F'});
 obs('Page.frameNavigated',{frame:{id:'DATA',parentId:'F',loaderId:'LDATA',url:'data:text/html,hi',securityOrigin:'://'}});

 finish('rc1','C1','LC1','https://site.example/c1.css');
 finish('rsd','SD1','LSD1','https://site.example/sd.css');
 finish('rgc','GC1','LGC1','https://site.example/gc.css');
 finish('rxo','XO','LXO','https://other.example/xo.css');
 finish('rxs','XS','LXS','https://site.example/xs.css');
 finish('rdata','DATA','LDATA','https://site.example/data.css');

 const w1=world(connection,'S','F','D1');
 assert.equal((await c.read(w1,'https://site.example/c1.css'))?.toString('utf8'),'.c1::after{content:"→"}');
 assert.equal((await c.read(w1,'https://site.example/sd.css'))?.toString('utf8'),'.sd::after{content:"★"}');
 assert.equal((await c.read(w1,'https://site.example/gc.css'))?.toString('utf8'),'.gc{color:green}');
 assert.equal(await c.read(w1,'https://other.example/xo.css'),null,'cross-origin child must never be read');
 assert.equal(await c.read(w1,'https://site.example/xs.css'),null,'srcdoc inside cross-origin child must never be read');
 assert.equal(await c.read(w1,'https://site.example/data.css'),null,'opaque data: child must never be read');
 assert.deepEqual(c.stylesheets(w1),['https://site.example/c1.css','https://site.example/sd.css','https://site.example/gc.css']);

 // Child navigation invalidates old child + grandchild responses
 obs('Page.frameNavigated',{frame:{id:'C1',parentId:'F',loaderId:'LC2',url:'https://site.example/c2.html',securityOrigin:'https://site.example'}});
 finish('rc2','C1','LC2','https://site.example/c2.css');
 assert.equal(await c.read(w1,'https://site.example/c1.css'),null,'old child loader must not be served after child navigation');
 assert.equal(await c.read(w1,'https://site.example/gc.css'),null,'grandchild must be purged when parent child navigates');
 assert.equal((await c.read(w1,'https://site.example/c2.css'))?.toString('utf8'),'.c2{color:blue}');

 // Detach invalidates detached child
 obs('Page.frameDetached',{frameId:'SD1'});
 assert.equal(await c.read(w1,'https://site.example/sd.css'),null,'detached srcdoc child must not be served');

 // Top navigation purges all prior child frames (Row 342 F3 cross-document isolation)
 obs('Page.frameNavigated',{frame:{id:'F',loaderId:'D2',url:'https://site.example/page2',securityOrigin:'https://site.example'}});
 const w2=world(connection,'S','F','D2');
 assert.equal(await c.read(w1,'https://site.example/c2.css'),null,'stale top world D1 must not read after top navigated to D2');
 assert.equal(await c.read(w2,'https://site.example/c2.css'),null,'new top world D2 must not read D1 child response');
 c.drop('S');
 assert.equal(c.frames.size,0);
});

test('MP-10/MP-11 Row 1449: seedFrameTree seeds an already-loaded document without overwriting live navigations',async()=>{
 const c=new BrowserResponseBodies(),bodies=new Map([
  ['rInit',{body:'.init{color:green}',base64Encoded:false}],
  ['rLate',{body:'.late{color:navy}',base64Encoded:false}],
  ['rLive',{body:'.live{color:purple}',base64Encoded:false}],
 ]);
 const connection={async send(_m,{requestId}){return bodies.get(requestId);}};
 const obs=(method,params,sessionId='S')=>c.observe({method,sessionId,params});
 const finish=(requestId,frameId,loaderId,url,type='Stylesheet')=>{
  obs('Network.requestWillBeSent',{requestId,frameId,loaderId,type,request:{url}});
  obs('Network.responseReceived',{requestId,frameId,loaderId,type,response:{url}});
  obs('Network.loadingFinished',{requestId});
 };
 // Attach to an already-loaded tab (no Page.frameNavigated for top F/D1): seed from Page.getFrameTree.
 c.seedFrameTree('S',{
  frame:{id:'F',loaderId:'D1',url:'https://site.example/',securityOrigin:'https://site.example'},
  childFrames:[{frame:{id:'C0',parentId:'F',loaderId:'LC0',url:'https://site.example/c0.html',securityOrigin:'https://site.example'},childFrames:[]}],
 });
 finish('rInit','C0','LC0','https://site.example/init.css');
 // A new same-origin iframe attached and navigated after attachment must be readable without top navigating.
 obs('Page.frameAttached',{frameId:'C1',parentFrameId:'F'});
 obs('Page.frameNavigated',{frame:{id:'C1',parentId:'F',loaderId:'LC1',url:'https://site.example/c1.html',securityOrigin:'https://site.example'}});
 finish('rLate','C1','LC1','https://site.example/late.css');
 const w1=world(connection,'S','F','D1');
 assert.deepEqual(c.stylesheets(w1),['https://site.example/init.css','https://site.example/late.css']);
 assert.equal((await c.read(w1,'https://site.example/init.css'))?.toString('utf8'),'.init{color:green}');
 assert.equal((await c.read(w1,'https://site.example/late.css'))?.toString('utf8'),'.late{color:navy}');

 // Live child navigation must not be overwritten by a late seedFrameTree for the same top loader.
 obs('Page.frameNavigated',{frame:{id:'C0',parentId:'F',loaderId:'LC0_NEW',url:'https://site.example/c0-new.html',securityOrigin:'https://site.example'}});
 finish('rLive','C0','LC0_NEW','https://site.example/live.css');
 c.seedFrameTree('S',{
  frame:{id:'F',loaderId:'D1',url:'https://site.example/',securityOrigin:'https://site.example'},
  childFrames:[{frame:{id:'C0',parentId:'F',loaderId:'LC0',url:'https://site.example/c0.html',securityOrigin:'https://site.example'},childFrames:[]}],
 });
 assert.equal(await c.read(w1,'https://site.example/init.css'),null,'stale child seed must not revive old child loader');
 assert.equal((await c.read(w1,'https://site.example/live.css'))?.toString('utf8'),'.live{color:purple}');

 // Late seedFrameTree for old top document D1 arriving after live navigation to D2 must be ignored.
 obs('Page.frameNavigated',{frame:{id:'F',loaderId:'D2',url:'https://site.example/next',securityOrigin:'https://site.example'}});
 c.seedFrameTree('S',{
  frame:{id:'F',loaderId:'D1',url:'https://site.example/',securityOrigin:'https://site.example'},
  childFrames:[{frame:{id:'C0',parentId:'F',loaderId:'LC0',url:'https://site.example/c0.html',securityOrigin:'https://site.example'},childFrames:[]}],
 });
 const w2=world(connection,'S','F','D2');
 assert.equal(await c.read(w1,'https://site.example/late.css'),null,'stale top seed must not restore D1');
 assert.equal(await c.read(w2,'https://site.example/late.css'),null,'D2 must remain isolated from D1 child frames');
});

test('the fonts a loading document has finished are asked for ahead, and a read takes that answer',async()=>{
 const c=new BrowserResponseBodies(),asked=[],at=n=>`https://public.example/${n}.woff2`;let refuse=true;
 const connection={async send(_method,{requestId}){asked.push(requestId);if(requestId==='evicted'&&refuse){refuse=false;throw new Error('evicted');}return{body:Buffer.from(requestId).toString('base64'),base64Encoded:true};}};
 const finish=(requestId,type='Font',frameId='F',sessionId='S')=>{const obs=(method,params)=>c.observe({method,sessionId,params:{requestId,...params}});
  obs('Network.requestWillBeSent',{frameId,loaderId:'D',type,request:{url:at(requestId)}});obs('Network.loadingFinished',{});};
 finish('a');finish('evicted');finish('sheet','Stylesheet');finish('child','Font','other');finish('elsewhere','Font','F','T');
 const w=world(connection);c.askFonts(w);c.askFonts(w);
 assert.deepEqual(asked,['a','evicted'],'only fonts of this document, each once');
 assert.equal((await c.read(w,at('a'))).toString(),'a');assert.deepEqual(asked,['a','evicted'],'the read asks nothing more');
 assert.equal((await c.read(w,at('evicted'))).toString(),'evicted','a refused early answer is asked for again');
 c.forgetFonts(w);await c.read(w,at('a'));assert.deepEqual(asked,['a','evicted','evicted','a'],'the bytes are not kept once the page is shown');
 for(let i=0;i<40;i++)finish(`f${i}`);asked.length=0;c.askFonts(w);assert.equal(asked.length,16,'at most 16 at a time');
});

test('isPending tracks in-flight GET responses per document and settled increments on completion or failure',()=>{
 const c=new BrowserResponseBodies(),obs=(method,params,sessionId='S')=>c.observe({method,sessionId,params});
 const w=world({},'S','F','D1'),otherDoc=world({},'S','F','D2');
 const photo='https://www.debian.org/Pics/debconf26_group_photo.jpg';
 assert.equal(c.isPending(w,photo),false);
 const settled0=c.settled;
 obs('Network.requestWillBeSent',{requestId:'r1',frameId:'F',loaderId:'D1',type:'Image',request:{url:photo,method:'GET'}});
 obs('Network.responseReceived',{requestId:'r1',frameId:'F',loaderId:'D1',type:'Image',response:{url:photo,status:200}});
 assert.equal(c.isPending(w,photo),true,'in-flight image request is pending for its document');
 assert.equal(c.isPending(otherDoc,photo),false,'in-flight request is isolated to its document');
 const headUrl='https://www.debian.org/head.jpg';
 obs('Network.requestWillBeSent',{requestId:'rhead',frameId:'F',loaderId:'D1',request:{url:headUrl,method:'HEAD'}});
 assert.equal(c.isPending(w,headUrl),false,'HEAD request must not mark resource pending');
 const rangeUrl='https://www.debian.org/stream.mp4';
 obs('Network.requestWillBeSent',{requestId:'r206',frameId:'F',loaderId:'D1',request:{url:rangeUrl,method:'GET'}});
 obs('Network.responseReceived',{requestId:'r206',frameId:'F',loaderId:'D1',response:{url:rangeUrl,status:206}});
 assert.equal(c.isPending(w,rangeUrl),false,'206 partial-content stream must not mark resource pending');
 obs('Page.frameNavigated',{frame:{id:'F',loaderId:'D1',url:'https://www.debian.org/',securityOrigin:'https://www.debian.org'}});
 obs('Page.frameAttached',{frameId:'C1',parentFrameId:'F'});
 obs('Page.frameNavigated',{frame:{id:'C1',parentId:'F',loaderId:'DC1',url:'https://www.debian.org/frame',securityOrigin:'https://www.debian.org'}});
 const childPhoto='https://www.debian.org/Pics/child.jpg';
 obs('Network.requestWillBeSent',{requestId:'rc1',frameId:'C1',loaderId:'DC1',type:'Image',request:{url:childPhoto,method:'GET'}});
 assert.equal(c.isPending(w,childPhoto),true,'in-flight image in same-origin child frame is pending');
 obs('Network.loadingFinished',{requestId:'rc1'});
 assert.equal(c.isPending(w,childPhoto),false);
 obs('Network.loadingFinished',{requestId:'r1'});
 assert.equal(c.isPending(w,photo),false,'loadingFinished clears pending state');
 assert.ok(c.settled>settled0,'loadingFinished advances settled counter');
 const settled1=c.settled;
 obs('Network.requestWillBeSent',{requestId:'r2',frameId:'F',loaderId:'D1',type:'Image',request:{url:photo,method:'GET'}});
 assert.equal(c.isPending(w,photo),true);
 obs('Network.loadingFailed',{requestId:'r2'});
 assert.equal(c.isPending(w,photo),false,'loadingFailed clears pending state');
 assert.ok(c.settled>settled1,'loadingFailed advances settled counter');

 // Endless multipart/x-mixed-replace stream (e.g. MJPEG webcam) never fires loadingFinished:
 // responseReceived must clear pending state immediately and bump settled.
 const webcam='https://www.debian.org/webcam.mjpeg';
 obs('Network.requestWillBeSent',{requestId:'rcam',frameId:'F',loaderId:'D1',type:'Image',request:{url:webcam,method:'GET'}});
 assert.equal(c.isPending(w,webcam),true);
 const settledBeforeStream=c.settled;
 obs('Network.responseReceived',{requestId:'rcam',frameId:'F',loaderId:'D1',type:'Image',response:{url:webcam,status:200,mimeType:'multipart/x-mixed-replace',headers:{'Content-Type':'multipart/x-mixed-replace; boundary=frame'}}});
 assert.equal(c.isPending(w,webcam),false,'multipart/x-mixed-replace stream must not stay pending');
 assert.ok(c.settled>settledBeforeStream,'stream classification advances settled counter');

 // Stalled/hung download stops being pending once the bounded fallback wait elapses,
 // while hasInFlight stays true until loadingFinished so provisional bytes are replaced when it finishes.
 const hung='https://www.debian.org/hung.jpg';
 obs('Network.requestWillBeSent',{requestId:'rhung',frameId:'F',loaderId:'D1',type:'Image',request:{url:hung,method:'GET'}});
 obs('Network.responseReceived',{requestId:'rhung',frameId:'F',loaderId:'D1',type:'Image',response:{url:hung,status:200,mimeType:'image/jpeg'}});
 const until=c.pendingUntil(w,hung);
 assert.ok(until>Date.now(),'hung request returns future pendingUntil timestamp');
 assert.equal(c.isPending(w,hung,until-1),true,'still pending before bounded wait expires');
 assert.equal(c.isPending(w,hung,until),false,'pending expires once bounded wait elapses');
 assert.equal(c.pendingUntil(w,hung,until),0);
 assert.equal(c.hasInFlight(w,hung),true,'hasInFlight stays true after bounded wait until loadingFinished');
 obs('Network.loadingFinished',{requestId:'rhung'});
 assert.equal(c.hasInFlight(w,hung),false,'hasInFlight clears on loadingFinished');
});
