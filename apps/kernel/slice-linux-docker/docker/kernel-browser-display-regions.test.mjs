// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import {subscribeRegion, regionInput, regionInputTarget} from './kernel-browser-display-regions.mjs';
import {maxDisplays} from './kernel-browser-display-admission.mjs';

function fixture(kind='region') {
 const tab={tab_id:'t',target_id:'target',document_id:'doc'},calls=[];
 let alive=true,front='target';
 const lease={binding_id:'opaque',tab_id:'t',generation:2,document_id:'doc',sequence:3,input_epoch:3,
  rect:{x:10,y:20,width:100,height:50},element_offset:{x:0,y:0},device_scale_factor:2,
  isAlive:()=>alive,isCurrent:async()=>{calls.push('live');return alive;},close:async()=>{alive=false;},
  attachDisplay:s=>host.displays.set(s.subscription_id,s),resolveInput:async()=>({guard:async()=>{calls.push('hit');},input:{kind:'click',x:11,y:22}})};
 const binding={browser_generation:2,window_generation:7,role:'tabbed',xid:42,bounds:{width:2560,height:1774},content_top:174,page_rect:{left:0,top:174,width:2560,height:1600},scale:2,isCurrent:()=>alive,isPageCurrent:async target=>alive&&(target===undefined||target===front)};
 const downloads={bound:[],bind(tab,session){if(typeof session==='string'&&session)this.bound.push([tab.tab_id,session]);}};
 const host={generation:2,downloads,protection:{unknown:false},displays:new Map(),scales:new Map([['t',2]]),tabs:new Map([['t',tab]]),timing:()=>{},
  chromium:{display:{},child:{pid:42},scale:2,policy:'managed'},browser:{inputCapture:{hold:async()=>async()=>{}},resolvePageTarget:async()=>({connection:{},sessionId:'s'})},
  displayTarget:async()=>tab,displayScreenshot:async()=>{},armDisplayExpiry:()=>{},
  mirror:{v2:{regions:{resolve:async(target,scope)=>{calls.push([target,scope]);return lease;}}}},
  arbiter:{isActiveTab:async tab=>tab.target_id===front},chromeWindows:{current:()=>({tabbed:binding,auxiliary:[]}),resolve:async()=>{throw Error("MP-11 viewer must not mutate the window binding")},band:()=>({surface:'browser_chrome',window:{id:42,width:2560,height:1774},rect:{left:0,top:0,width:2560,height:174},contentHeight:1600,isCurrent:()=>alive})}};
 class Capture {constructor(options){this.options=options;this.region={css_width:options.rect.width/2,css_height:options.rect.height/2};calls.push(options);}async start(){return this;}async close(){calls.push('close');} valid(){return alive;}}
 const command={op:'display_subscribe',tab_id:'t',generation:2,codecs:['png','avc1.420033'],bitrate:2_000_000,device_scale_factor:1,
  target:kind==='region'?{kind,mirror_subscription_id:'mirror',document_id:'doc',sequence:3,region_id:'n1'}:{kind,window_generation:7}};
 return {host,tab,lease,binding,calls,command,Capture,activate:target=>{front=target;},retire:()=>{alive=false;}};
}
// Chrome that answers "no" when asked whether it can make H.264 video (row 1742: no answer at all is asked again).
const chromeWithoutVideo=()=>({resolvePageTarget:async()=>({sessionId:'s',connection:{send:async(method,params)=>{
 if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f1',loaderId:'d'}}};
 if(method==='Page.createIsolatedWorld')return {executionContextId:41};
 return params?.functionDeclaration?.includes('.probe(')?{result:{value:false}}:{result:{type:'undefined'}};
}}})});
test('MP-08/MP-11 §2a lease supplies crop; viewer density never selects geometry',async()=>{
 const f=fixture();f.command.codecs.push('chariox-stripes-v1');const result=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 assert.deepEqual(f.calls[0],[{mirror_subscription_id:'mirror',generation:2,document_id:'doc',sequence:3,region_id:'n1'},'terminal:a']);
 assert.equal(result.source_kind,'region');assert.equal(result.binding_id,'opaque');assert.equal(result.css_width,100);assert.equal(result.css_height,50);assert.equal(result.device_scale_factor,2);
 const source=[...f.host.displays.values()][0].regionSource;
 assert.equal([...f.host.displays.values()][0].stripes,false,'even tiny crops retain whole-video encoding');
 assert.deepEqual(source.options.rect,{left:20,top:214,width:200,height:100});
 assert.equal(typeof source.options.validateCurrent,'function');
 await [...f.host.displays.values()][0].close();
});
test('MP-08/MP-11 chrome band uses owner constructor shape and window epoch',async()=>{
 const f=fixture('browser_chrome'),result=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 assert.equal(result.css_width,1280);assert.equal(result.css_height,87);assert.equal(result.sequence,7);assert.notEqual(result.document_id,'doc');
 const s=[...f.host.displays.values()][0];assert.equal(s.regionSource.options.surface,'browser_chrome');await s.close();
});
test('MP-11 a guessed Chrome window epoch cannot subscribe without managed lockdown',async()=>{
 for(const policy of ['unavailable',null,undefined]){
  const f=fixture('browser_chrome');f.host.chromium.policy=policy;
  await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture}));
  assert.equal(f.calls.length,0);assert.equal(f.host.displays.size,0);
 }
});
test('MP-11 Chrome capture and input retire if managed lockdown is lost',async()=>{
 const f=fixture('browser_chrome'),r=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const s=[...f.host.displays.values()][0];f.host.chromium.policy='unavailable';
 try{
  assert.equal(s.regionSource.options.isCurrent(),false);
  assert.equal(s.regionLease.isAlive(),false);assert.equal(await s.regionCurrent(),false);
  await assert.rejects(regionInputTarget(f.host,{op:'input',tab_id:'t',generation:2,document_id:r.document_id,
   binding_id:r.binding_id,sequence:r.sequence,input:{kind:'click',x:1,y:2}},'terminal:a'));
 }finally{await s.close();}
});
for(const extra of ['rect','xid','pid','selector'])test(`MP-11 rejects client ${extra} before resolving`,async()=>{
 const f=fixture();f.command.target[extra]=1;await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture}));assert.equal(f.calls.length,0);
});
test('MP-11 stale chrome generation and inactive page bindings refuse',async()=>{
 const f=fixture('browser_chrome');f.command.target.window_generation=6;await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture}));
 const p=fixture();p.command.tab_id='foreign';await assert.rejects(subscribeRegion(p.host,p.command,'terminal:a',undefined,{Capture:p.Capture}));
});
test('MP-11 region input checks caller, epoch, live geometry and final mirror hit',async()=>{
 const f=fixture();await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const stream=[...f.host.displays.values()][0];let dispatch=0;
 const command={op:'input',tab_id:'t',generation:2,document_id:'doc',binding_id:'opaque',sequence:3,input:{kind:'click',x:1,y:2}};
 f.host.dispatchRegionInput=async(_s,resolved)=>{await resolved.guard();dispatch++;};
 await regionInput(f.host,command,'terminal:a');assert.equal(dispatch,1);assert(f.calls.includes('hit'));
 for(const changed of [{sequence:4},{document_id:'new'},{_agent_input:true}])await assert.rejects(regionInput(f.host,{...command,...changed},'terminal:a'));
 await assert.rejects(regionInput(f.host,command,'terminal:b'));f.retire();await assert.rejects(regionInput(f.host,command,'terminal:a'));assert.equal(dispatch,1);await stream.close();
});
test('MP-11 chrome pre-ledger target comes from owner arbiter; missing seam refuses',async()=>{
 const f=fixture('browser_chrome'),r=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const command={op:'input',tab_id:'t',generation:2,document_id:r.document_id,binding_id:r.binding_id,sequence:r.sequence,input:{kind:'key',key:'l',modifiers:2}};
 await assert.rejects(regionInputTarget(f.host,command,'terminal:a'));
 f.host.arbiter={resolveDisplayInput:async(command)=>{assert.equal(command.window_generation,7);return {tab_id:'t',document_id:'current'};}};
 const target=await regionInputTarget(f.host,command,'terminal:a');assert.equal(target.document_id,'current');assert.equal(target.region_document_id,r.document_id);
 await [...f.host.displays.values()][0].close();
});
test('MP-08/MP-11 fractional clips round inward and input retains canonical offset',async()=>{
 const f=fixture();f.lease.rect={x:10.2,y:20.2,width:100.1,height:50.1};
 const r=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 assert.equal(r.css_width,99);assert.equal(r.css_height,49);
 const s=[...f.host.displays.values()][0];assert.deepEqual(s.regionSource.options.rect,{left:21,top:215,width:198,height:98});
 assert(Math.abs(s.regionOffset.x-.3)<1e-9);await s.close();
});
test('MP-11 capture rejected after async geometry retirement leaves no display',async()=>{
 const f=fixture();class Capture extends f.Capture {async start(){f.retire();return this;}}
 await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture}));assert.equal(f.host.displays.size,0);assert(f.calls.includes('close'));
});
test('MP-08/MP-11 actual credit and frame path uses crop/window lifetime; retires before delivery',async()=>{
 const {displayCredit}=await import('./kernel-browser-display-credit.mjs');
 const {DisplayStream}=await import('./kernel-browser-display.mjs');
 let current=true,admitted=true,checks=0;
 const tab={tab_id:'t',target_id:'target',document_id:'window-2-7'},policy={unknown:false};
 const sample={serial:1,tab_id:'t',document_id:tab.document_id,raw:{},width:200,height:100,motion:true,data_base64:'signature',encoded:{key:true,data_base64:'YWJj'}};
 const source={native:true,attested:true,regionRevision:0,policy,tab,closed:false,valid:()=>true,allowed:()=>true,sample:()=>sample};
 const stream=new DisplayStream({subscription_id:'s',tab_id:'t',codec:'avc1.420033',bitrate:2_000_000,device_scale_factor:2,css_width:100,css_height:50,dependencies:true},{encoder:{close:async()=>{}},wait:async()=>{}});
 const producer={source,frames:[],feedback(){},retireUnsent(){},invalidate(){},take:()=>sample,close:async()=>{}};
 Object.assign(stream,{regionSource:source,regionLease:{isAlive:()=>current},regionCurrent:async()=>{checks++;return current&&admitted;},regionWindow:{isCurrent:()=>current},compositorRegionRevision:0,producer,
  refinerDocument:tab.document_id,refiner:{request:()=>null,invalidate(){},close:async()=>{}}});
 const host={generation:2,protection:policy,compositors:new Map(),inputEpochs:new Map(),inputChangedAt:new Map(),timing:()=>{},compositorFor:async()=>source,
  displayTarget:()=>{throw Error('band must not acquire a page document');}};
 try {
  const result=await displayCredit(host,stream,{generation:2,after_sequence:0,push:{congested:false}});
  assert.equal(result.frame_sent,true);assert.equal(result.display_frame.document_id,tab.document_id);assert.equal(result.display_frame.width,200);assert.equal(result.display_frame.css_width,100);assert.equal(checks,1,'MP-08/MP-10/MP-11 one final fresh region query per delivered credit');
  sample.serial=2;host.compositorFor=async()=>{admitted=false;return source};
  const retired=await displayCredit(host,stream,{generation:2,after_sequence:1,push:{congested:false}});
  assert.equal(retired.frame_sent,false);assert.equal(stream.sequence,1);assert.equal(checks,2,'retirement during preparation is checked fresh before delivery');
  current=false;await assert.rejects(displayCredit(host,stream,{generation:2,after_sequence:1}));assert.equal(stream.sequence,1);
 }finally{await stream.close();}
});
test('MP-11 page region refuses a missing or changed owner native active-tab fence',async()=>{
 const f=fixture();delete f.host.arbiter;
 await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture}));assert.equal(f.host.displays.size,0);
 const g=fixture();await subscribeRegion(g.host,g.command,'terminal:a',undefined,{Capture:g.Capture});
 const s=[...g.host.displays.values()][0];g.activate('foreign');
 assert.equal(await s.regionCurrent(),false);await assert.rejects(regionInput(g.host,{op:'input',tab_id:'t',generation:2,document_id:'doc',binding_id:'opaque',sequence:3,input:{kind:'click',x:1,y:2}},'terminal:a'));await s.close();
});

for (const scale of [1,2]) test(`MP-08/MP-10/MP-11 clipped page placement includes inward rounding at DPR${scale}`,async()=>{
 const f=fixture();f.binding.scale=scale;f.lease.device_scale_factor=scale;
 f.lease.rect={x:10.2,y:20.2,width:100.1,height:50.1};f.lease.element_offset={x:12.25,y:30.5};
 const r=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const stream=[...f.host.displays.values()][0];
 try{
  assert.deepEqual(r.region_offset,{x:12.25+Math.ceil(10.2*scale)/scale-10.2,y:30.5+Math.ceil(20.2*scale)/scale-20.2});
  assert.deepEqual(stream.regionPlacement,r.region_offset);
  // Placement is captured at admission, never taken from later lease mutation.
  f.lease.element_offset.x=999;assert.equal(r.region_offset.x,stream.regionPlacement.x);assert(r.region_offset.x<14);
  let point;f.lease.resolveInput=async p=>{point=p;return {guard:async()=>{}}};
  f.host.dispatchRegionInput=async()=>{};
  await regionInput(f.host,{tab_id:'t',generation:2,document_id:'doc',binding_id:r.binding_id,sequence:3,input:{kind:'click',x:1,y:2}},'terminal:a');
  assert.equal(point.x,1+stream.regionOffset.x,'element clipping must not be added twice to input');
  assert.equal(point.y,2+stream.regionOffset.y);
 }finally{await stream.close();}
});
test('MP-08/MP-10/MP-11 unclipped page emits zero placement; Chrome band has none',async()=>{
 for(const kind of ['region','browser_chrome']){
  const f=fixture(kind),r=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
  try{if(kind==='region')assert.deepEqual(r.region_offset,{x:0,y:0});else assert(!Object.hasOwn(r,'region_offset'));}
  finally{await [...f.host.displays.values()][0].close();}
 }
});
for(const value of [undefined,{x:-1,y:0},{x:0,y:NaN},{x:Infinity,y:0}])test(`MP-11 invalid private element offset refuses before native capture ${JSON.stringify(value)}`,async()=>{
 const f=fixture();f.lease.element_offset=value;
 await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture}));
 assert.equal(f.host.displays.size,0);assert(!f.calls.some(x=>x?.surface));assert.equal(f.lease.isAlive(),false);
});

test('MP-08/MP-10/MP-11 529 placement keeps native page origin out of CSS paint/input offsets',async()=>{
 const f=fixture();f.binding.page_rect={left:8,top:174,width:2544,height:1592};f.binding.isPageCurrent=async()=>true;
 const result=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const s=[...f.host.displays.values()][0];
 assert.deepEqual(s.regionSource.options.rect,{left:28,top:214,width:200,height:100});
 assert.deepEqual(s.regionSource.options.contentRect,f.binding.page_rect);
 assert.deepEqual(result.region_offset,{x:0,y:0});assert.deepEqual(s.regionOffset,{x:0,y:0});await s.close();
});
test('MP-08/MP-10/MP-11 page crop clips to the actual native viewport before inward rounding',async()=>{
 const f=fixture();f.binding.page_rect={left:8,top:174,width:2544,height:1592};f.binding.isPageCurrent=async()=>true;
 f.lease.rect={x:1270,y:790,width:10,height:20};
 const result=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const s=[...f.host.displays.values()][0];assert.deepEqual(s.regionSource.options.rect,{left:2548,top:1754,width:4,height:12});
 assert.equal(result.css_width,2);assert.equal(result.css_height,6);assert.deepEqual(result.region_offset,{x:0,y:0});await s.close();
});

// Protocol 530: a popup of the band's window (menu, omnibox dropdown, extension popup) by its kernel id.
test('MP-08/MP-10 region and chrome input bind the person\'s Room before they dispatch',async()=>{
 const f=fixture();await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const command={op:'input',tab_id:'t',generation:2,document_id:'doc',binding_id:'opaque',sequence:3,input:{kind:'click',x:1,y:2}};
 f.host.dispatchRegionInput=async(_s,resolved)=>{await resolved.guard();};
 await regionInput(f.host,{...command,_download_session:'room-b'},'terminal:a');
 assert.deepEqual(f.host.downloads.bound,[['t','room-b']]);
 await regionInput(f.host,command,'terminal:a');
 assert.equal(f.host.downloads.bound.length,1,'input without a Room leaves the binding alone');
 const band=fixture('browser_chrome');const r=await subscribeRegion(band.host,band.command,'terminal:a',undefined,{Capture:band.Capture});
 band.host.arbiter={input:async()=>({dispatched:true})};
 const chrome={op:'input',tab_id:'t',generation:2,document_id:r.document_id,binding_id:r.binding_id,sequence:r.sequence,input:{kind:'click',x:3,y:4},_download_session:'room-b'};
 await regionInput(band.host,chrome,'terminal:a');
 assert.deepEqual(band.host.downloads.bound,[['t','room-b']]);
});
test('MP-08/MP-11 a band popup subscribes by kernel id, retires with the popup and takes input through the arbiter',async()=>{
 const f=fixture('browser_auxiliary');let listed=true,watched=0;
 const popup={auxiliary_id:4,role:'auxiliary',xid:77,parent_xid:42,bounds:{x:2000,y:140,width:496,height:800},isCurrent:()=>listed};
 Object.assign(f.host.chromeWindows,{auxiliary:id=>{if(id!==4)throw Object.assign(Error('x'),{code:'user_domain_stale_reference'});return popup;},
  auxiliaryRegion:()=>({surface:'browser_auxiliary',window:{id:77,width:496,height:800},rect:{left:0,top:0,width:496,height:800},isCurrent:()=>listed}),
  watch:()=>(watched++,()=>{})});
 f.command.target.auxiliary_id=4;
 const r=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 assert.equal(r.css_width,248);assert.equal(r.css_height,400);assert.equal(watched,0,'only a band watches its window');
 const s=[...f.host.displays.values()][0];assert.equal(s.regionSource.options.surface,'browser_auxiliary');assert.equal(s.regionSource.options.contentHeight,undefined);
 const inputs=[];f.host.arbiter={input:async({stream,command})=>(inputs.push([stream.regionSource.options.surface,command.input.kind]),{dispatched:true})};
 const command={op:'input',tab_id:'t',generation:2,document_id:r.document_id,binding_id:r.binding_id,sequence:r.sequence,input:{kind:'click',x:3,y:4}};
 assert.deepEqual(await regionInput(f.host,command,'terminal:a'),{dispatched:true});assert.deepEqual(inputs,[['browser_auxiliary','click']]);
 listed=false;assert.equal(s.regionLease.isAlive(),false,'a closed popup retires its stream');
 await assert.rejects(regionInput(f.host,command,'terminal:a'));await s.close();
 for(const target of [{kind:'browser_auxiliary',window_generation:7,auxiliary_id:5},{kind:'browser_auxiliary',window_generation:6,auxiliary_id:4},{kind:'browser_auxiliary',window_generation:7}]){
  const g=fixture('browser_auxiliary');Object.assign(g.host.chromeWindows,f.host.chromeWindows);listed=true;g.command.target=target;
  await assert.rejects(subscribeRegion(g.host,g.command,'terminal:a',undefined,{Capture:g.Capture}));assert.equal(g.host.displays.size,0);
 }
 const band=fixture('browser_chrome');band.host.chromeWindows.watch=()=>(watched++,()=>{});
 class Watched extends band.Capture{windows(){return [];}}
 const b=await subscribeRegion(band.host,band.command,'terminal:a',undefined,{Capture:Watched});assert.equal(watched,1,'a live band follows its popups');
 await [...band.host.displays.values()][0].close();assert(b.binding_id);
});
test('MP-11 page regions never take middle/right buttons or drags',async()=>{
 const f=fixture();await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 let dispatch=0;f.host.dispatchRegionInput=async()=>{dispatch++;};
 const command={op:'input',tab_id:'t',generation:2,document_id:'doc',binding_id:'opaque',sequence:3};
 for(const input of [{kind:'click',x:1,y:2,button:'right'},{kind:'click',x:1,y:2,button:'middle'},{kind:'drag',x:1,y:2,to_x:3,to_y:4}])await assert.rejects(regionInput(f.host,{...command,input},'terminal:a'));
 assert.equal(dispatch,0);await [...f.host.displays.values()][0].close();
});

// Coordinator 12:22Z ask 1 (r8 live drill): a browser-modal dialog's page overlay shows Chrome's ACTIVE Tab.
// Its frames belong to the window epoch like every Chrome UI stream (the client binds them to it); the
// active Tab's own document and session fence its page masks and attestation.
test('MP-08/MP-11 a dialog page overlay binds the active Tab for masks and keeps the window epoch for frames',async()=>{
 const f=fixture('browser_auxiliary'),active={tab_id:'a',target_id:'target-a',document_id:'doc-a'};
 const overlay={auxiliary_id:9,role:'auxiliary',xid:42,parent_xid:42,in_window:true,page_overlay:true,bounds:{x:0,y:174,width:2560,height:1600},isCurrent:()=>true};
 const shots=[];f.host.displayScreenshot=async tab=>{shots.push(tab.tab_id);};
 const sessions=[];f.host.browser.resolvePageTarget=async target=>(sessions.push(target),{connection:{},sessionId:'s-'+target});
 Object.assign(f.host.chromeWindows,{auxiliary:()=>overlay,auxiliaryRegion:()=>({surface:'browser_auxiliary',inWindow:true,pageOverlay:true,window:{id:42,width:2560,height:1774},rect:{left:0,top:174,width:2560,height:1600},contentHeight:1600,isCurrent:()=>true})});
 let front=true;f.host.arbiter={activeTab:async()=>active,isActiveTab:async(tab)=>front&&tab===active};
 f.command.target.auxiliary_id=9;
 const r=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const s=[...f.host.displays.values()][0],o=s.regionSource.options;
 assert.deepEqual(sessions,['target-a'],'the active Tab\'s page session');assert.equal(o.sessionId,'s-target-a');
 assert.equal(o.tab.target_id,'target-a');assert.match(o.tab.document_id,/^chrome-window-/,'frames carry the window epoch');assert.equal(r.document_id,o.tab.document_id);
 assert.equal(o.pageDocument,'doc-a','the page document fences its masks');
 await o.screenshot();assert.deepEqual(shots,['a']);
 assert.equal(await o.validateCurrent(),true);front=false;assert.equal(await o.validateCurrent(),false,'another Tab in front: no readback');
 await s.close();
 const g=fixture('browser_auxiliary');Object.assign(g.host.chromeWindows,f.host.chromeWindows);g.host.arbiter={activeTab:async()=>null,isActiveTab:async()=>false};g.command.target.auxiliary_id=9;
 await assert.rejects(subscribeRegion(g.host,g.command,'terminal:a',undefined,{Capture:g.Capture}),'no confirmed active Tab: refused');
});

test('MP-11 the omnibox dropdown over the page binds the active Tab for masks and its readback fence',async()=>{
 const f=fixture('browser_auxiliary'),active={tab_id:'a',target_id:'target-a',document_id:'doc-a'};
 const popup={auxiliary_id:9,role:'auxiliary',xid:42,parent_xid:42,in_window:true,bounds:{x:238,y:174,width:2156,height:176},isCurrent:()=>true};
 const sessions=[];f.host.browser.resolvePageTarget=async target=>(sessions.push(target),{connection:{},sessionId:'s-'+target});
 Object.assign(f.host.chromeWindows,{auxiliary:()=>popup,auxiliaryRegion:()=>({surface:'browser_auxiliary',inWindow:true,window:{id:42,width:2560,height:1774},rect:{left:238,top:174,width:2156,height:176},contentHeight:1600,pageRect:{left:0,top:174,width:2560,height:1600},isCurrent:()=>true})});
 let front=true;f.host.arbiter={activeTab:async()=>active,isActiveTab:async(tab)=>front&&tab===active};
 f.command.target.auxiliary_id=9;
 await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const s=[...f.host.displays.values()][0],o=s.regionSource.options;
 assert.deepEqual(sessions,['target-a'],'the active Tab\'s page session measures the masks');assert.equal(o.tab.target_id,'target-a');
 assert.match(o.tab.document_id,/^chrome-window-/,'frames carry the window epoch');
 assert.equal(await o.validateCurrent(),true);front=false;assert.equal(await o.validateCurrent(),false,'another Tab in front: no readback');
 await s.close();
 const g=fixture('browser_auxiliary');Object.assign(g.host.chromeWindows,f.host.chromeWindows);g.host.arbiter={activeTab:async()=>null,isActiveTab:async()=>false};g.command.target.auxiliary_id=9;
 await assert.rejects(subscribeRegion(g.host,g.command,'terminal:a',undefined,{Capture:g.Capture}),'no confirmed active Tab: refused');
});

test('MP-08/MP-10/MP-11 concurrent native starts reserve the bounded display capacity',async()=>{
 const f=fixture('browser_chrome'),release=Promise.withResolvers(),entered=Promise.withResolvers();let starting=0;
 class Capture extends f.Capture {async start(){if(++starting===maxDisplays)entered.resolve();await release.promise;return this;}}
 const pending=Array.from({length:maxDisplays},()=>subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture}));
 try{
  await entered.promise;
  const over=subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture}).then(()=>null,e=>e);
  const result=await Promise.race([over,new Promise(r=>setTimeout(()=>r(null),100))]);
  assert(result instanceof Error,'pending native starts must count against the display limit');
 }finally{
  release.resolve();await Promise.allSettled(pending);await new Promise(r=>setImmediate(r));
  for(const s of [...f.host.displays.values()])await s.close();
 }
 const next=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 assert(next.subscription_id);for(const s of [...f.host.displays.values()])await s.close();
});

for(const change of ['cancel','policy','active-tab'])test(`MP-11 pending native readiness retires on ${change} before registration`,async()=>{
 const f=fixture(),entered=Promise.withResolvers(),release=Promise.withResolvers(),abort=new AbortController();
 class Capture extends f.Capture {async start(){entered.resolve();await release.promise;return this;}}
 const ready=subscribeRegion(f.host,f.command,'terminal:a',abort.signal,{Capture});
 await entered.promise;
 if(change==='cancel')abort.abort();
 if(change==='policy')f.host.protection={unknown:false};
 if(change==='active-tab')f.activate('foreign');
 release.resolve();await assert.rejects(ready);assert.equal(f.host.displays.size,0);assert(f.calls.includes('close'));
});

test('MP-08/MP-10/MP-11 one native viewport query proves both page geometry and active target',async()=>{
 const f=fixture();await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const stream=[...f.host.displays.values()][0],query=f.binding.isPageCurrent,active=f.host.arbiter.isActiveTab;
 let reads=0,activeReads=0,requested;
 f.binding.isPageCurrent=async target=>{reads++;requested=target;return query(target)};
 f.host.arbiter.isActiveTab=async(...args)=>{activeReads++;return active(...args)};
 try{
  assert.equal(await stream.regionCurrent(),true);assert.equal(reads,1);assert.equal(requested,'target');assert.equal(activeReads,0);
  f.activate('foreign');assert.equal(await stream.regionCurrent(),false,'the same fresh native query refuses a different active Tab');
 }finally{await stream.close()}
});

test('MP-08/MP-10/MP-11 frame delivery reuses one fresh source lease while input stays fresh',async()=>{
 const f=fixture();let cached=true,reads=0;const fresh=f.binding.isPageCurrent;
 f.binding.isPageCurrentCached=target=>cached&&target==='target'&&f.lease.isAlive();
 f.binding.isPageCurrent=async target=>{reads++;return fresh(target)};
 await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const stream=[...f.host.displays.values()][0];reads=0;
 try{
  assert.equal(await stream.regionSource.options.validateCurrent(),true);
  assert.equal(await (stream.regionFrameCurrent??stream.regionCurrent)(),true);
  assert.equal(reads,1,'one fresh native owner query for source publication, none for delivery');
  cached=false;f.activate('foreign');assert.equal(await stream.regionFrameCurrent(),false);assert.equal(reads,1);
  await assert.rejects(regionInputTarget(f.host,{op:'input',tab_id:'t',generation:2,document_id:'doc',binding_id:'opaque',sequence:3,input:{kind:'click',x:1,y:2}},'terminal:a'));
  assert.equal(reads,2,'input never borrows the frame cache');
  assert.equal('cachedCurrent' in stream.regionSource.options,false,'the delivery cache is separate from fresh source admission');
 }finally{await stream.close()}
});

// vidlat 07:52Z (C10): band input bumps its stream's input epoch/time and emits a numeric input_dispatch.
test('MP-08/MP-10 band input marks the band stream input epoch at dispatch',async()=>{
 const f=fixture('browser_chrome'),events=[];f.host.timing=Object.assign(()=>{},{event:(name,fields)=>events.push([name,fields.kind])});
 f.host.inputEpochs=new Map();f.host.inputChangedAt=new Map();
 const r=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 f.host.arbiter={input:async({onDispatch})=>{onDispatch();return {dispatched:true};}};
 const command={op:'input',tab_id:'t',generation:2,document_id:r.document_id,binding_id:r.binding_id,sequence:r.sequence,input:{kind:'key',key:'a'}};
 assert.deepEqual(await regionInput(f.host,command,'terminal:a'),{dispatched:true});
 assert.equal(f.host.inputEpochs.get('t'),1);assert(f.host.inputChangedAt.get('t')>0);assert.deepEqual(events,[['input_dispatch',3]]);
 await [...f.host.displays.values()][0].close();
});

test('MP-08/MP-10/MP-11 naming a visible page input target needs no renderer read; a stale lease still refuses',async()=>{
 const stream=(frame)=>({binding_id:'b',observed_by:'terminal:a',tab_id:'t',expires:Date.now()+1000,regionLease:{document_id:'d',sequence:3,isAlive:()=>true},regionWindow:{isCurrent:()=>true},regionTarget:{kind:'visible_page'},
  regionCurrent:()=>new Promise(()=>{}),regionFrameCurrent:frame});
 const host=s=>({generation:2,displays:new Map([['s',s]]),tabs:new Map()}),command={op:'input',tab_id:'t',generation:2,document_id:'d',binding_id:'b',sequence:3,input:{kind:'click',x:1,y:2}};
 assert.deepEqual(await regionInputTarget(host(stream(()=>true)),command,'terminal:a'),{tab_id:'t',document_id:'d'});
 await assert.rejects(regionInputTarget(host(stream(()=>false)),command,'terminal:a'));
});

test('MP-08/MP-10/MP-11 region capture and encoder drain concurrently before releasing the lease',async()=>{
 const f=fixture(),result=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 const stream=f.host.displays.get(result.subscription_id),release=Promise.withResolvers(),sourceStarted=Promise.withResolvers();
 let leaseClosed=false;
 stream.encoder.close=()=>release.promise;
 stream.regionSource.close=async()=>{sourceStarted.resolve(true);await release.promise;};
 stream.regionLease.close=async()=>{leaseClosed=true;};
 const closing=stream.close();
 let timer;
 try {
  const concurrent=await Promise.race([sourceStarted.promise,new Promise(resolve=>{timer=setTimeout(()=>resolve(false),100);})]);
  assert.equal(concurrent,true,'source shutdown must start while encoder shutdown is waiting');
  assert.equal(leaseClosed,false,'the source lease remains owned until both helpers settle');
 } finally {clearTimeout(timer);release.resolve();await closing;}
 assert.equal(leaseClosed,true);
});

// A resize can retire the admitted region while native startup awaits a mask or codec.
test('MP-08/MP-10 retired region startup reports the existing stale refusal and releases resources',async()=>{
 const f=fixture();
 class Capture extends f.Capture {async start(){await Promise.resolve();f.retire();throw Error('MP-11: native readback source not owned');}}
 await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture}),{code:'user_domain_stale_reference'});
 assert.equal(f.host.displays.size,0);assert.equal(f.lease.isAlive(),false);assert.equal(f.calls.filter(c=>c==='close').length,1);
});

test('MP-11 active-region startup failures retain the original ownership error',async()=>{
 const f=fixture(),failure=Error('MP-11: native readback source not owned');
 class Capture extends f.Capture {async start(){throw failure;}}
 await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture}),error=>error===failure);
 assert.equal(f.host.displays.size,0);assert.equal(f.lease.isAlive(),false);assert.equal(f.calls.filter(c=>c==='close').length,1);
});

test('MP-08/MP-10 a retired native window invalidates startup even while mirror geometry is unchanged',async()=>{
 const f=fixture();
 class Capture extends f.Capture {async start(){f.binding.isCurrent=()=>false;throw Error('MP-11: native readback source not owned');}}
 await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture}),{code:'user_domain_stale_reference'});
 assert.equal(f.host.displays.size,0);assert.equal(f.calls.filter(c=>c==='close').length,1);
});

for(const reason of ['region_epoch','region_target','region_identity','region_retired'])test(`MP-08/MP-10 private ${reason} during subscription is a stale public reference`,async()=>{
 for(const stage of ['resolve','start']){
  const f=fixture(),failure=Object.assign(Error(`MP-11: ${reason}`),{mirrorReason:reason});
  class Capture extends f.Capture {async start(){throw failure;}}
  if(stage==='resolve')f.host.mirror.v2.regions.resolve=async()=>{throw failure;};
  await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:stage==='start'?Capture:f.Capture}),{code:'user_domain_stale_reference'});
  assert.equal(f.host.displays.size,0);
  assert.equal(f.calls.filter(c=>c==='close').length,stage==='start'?1:0);
 }
});

test('MP-11 subscription keeps malformed, capacity, geometry and foreign-owner failures loud',async()=>{
 for(const reason of ['region_request','region_limit','region_geometry','region_input','region_display',undefined]){
  const f=fixture(),failure=Object.assign(Error('MP-11: rejected'),reason?{mirrorReason:reason}:{});
  f.host.mirror.v2.regions.resolve=async()=>{throw failure;};
  await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture}),error=>error===failure);
 }
});

for(const kind of ['browser_chrome','browser_auxiliary'])test(`MP-08/MP-10 retired ${kind} startup is a stale reference`,async()=>{
 const f=fixture('browser_chrome');
 if(kind==='browser_auxiliary'){
  f.command.target={kind,window_generation:7,auxiliary_id:'popup'};
  f.host.chromeWindows.auxiliary=()=>({isCurrent:()=>f.lease.isAlive()});
  f.host.chromeWindows.auxiliaryRegion=()=>f.host.chromeWindows.band();
 }
 class Capture extends f.Capture {async start(){f.retire();throw Error('MP-08: native region readback unavailable');}}
 await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture}),{code:'user_domain_stale_reference'});
 assert.equal(f.calls.filter(c=>c==='close').length,1);assert.equal(f.host.displays.size,0);
});

// R1 (proposal R, row 343): a browser without its own display (headless: macOS always, test rigs on Linux) gets region video
// from Chrome's own frames: the lease is granted, its source is a crop of the Tab's one shared screencast (lease rect in device
// pixels, no window offset), and two regions of one Tab share that screencast.
test('R1a/R1b: a headless browser grants a region lease as a crop of the Tab\'s one shared screencast',async()=>{
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null,resolve:async()=>{throw Error('no window on a headless browser')}};
 const shared=[];f.host.screencastFor=async(tab,scale)=>{let entry=shared.find(s=>s.tab===tab);if(!entry){entry={tab,scale,starts:1};shared.push(entry);}return entry;};
 class Screencast {constructor(options){this.options=options;this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};f.calls.push(['screencast',options]);}async start(){return this;}async close(){f.calls.push('close');}valid(){return true;}}
 const first=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
 assert.equal(first.source_kind,'region');assert.equal(first.css_width,100);assert.equal(first.css_height,50);assert.equal(first.device_scale_factor,2);
 const source=[...f.host.displays.values()][0].regionSource;
 assert(source instanceof Screencast,'the region source is the screencast crop');
 assert.deepEqual(source.options.rect,{left:10,top:20,width:100,height:50},'the lease rect relative to the page, at DPR1 geometry (R2)');
 await subscribeRegion(f.host,{...f.command},'terminal:a',undefined,{Screencast});
 assert.equal(shared.length,1,'two regions of one Tab share one screencast');
 for(const stream of [...f.host.displays.values()])await stream.close();
});

// Row 1524: the phone's kernel is built without `native-display`: its browser has a display, but nothing reads its windows. Its page
// video was refused five times as a lost window (native_window_inventory_retired) and stayed a still a second.
test('row 1524: a browser with a display and no window reader grants page video from the Tab\'s screencast',async()=>{
 const f=fixture();let resolved=0;
 f.host.nativeWindowInventoryAvailable=()=>false;
 f.host.chromeWindows={current:()=>null,resolveForTarget:async()=>{resolved++;throw Error('MP-11: native window inventory lease');}};
 f.host.screencastFor=async tab=>({tab});
 class Screencast {constructor(options){this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};}async start(){return this;}async close(){} valid(){return true;}}
 const result=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture,Screencast});
 assert.equal(result.source_kind,'region');assert.equal(result.css_width,100);assert.equal(result.css_height,50);
 const stream=[...f.host.displays.values()][0];
 assert.equal(stream.regionScreencast,true);assert(stream.regionSource instanceof Screencast);assert.equal(resolved,0,'no window is asked for');
 await stream.close();
 // Chrome's own UI is not in a page's screencast: it is refused as before, never served from it.
 const g=fixture('browser_chrome');g.host.nativeWindowInventoryAvailable=()=>false;g.host.chromeWindows.current=()=>null;
 await assert.rejects(subscribeRegion(g.host,g.command,'terminal:a',undefined,{Capture:g.Capture,Screencast}),{race:'region_retired'});
 // With a window reader the display itself is still read.
 const h=fixture();h.host.nativeWindowInventoryAvailable=()=>true;await subscribeRegion(h.host,h.command,'terminal:a',undefined,{Capture:h.Capture,Screencast});
 const native=[...h.host.displays.values()][0];assert(native.regionSource instanceof h.Capture);await native.close();
});

// R1: a region's view of the shared screencast: frames at the crop's size with the crop for the encoder; a fenced or closed shared
// source fences the region; closing the region only releases the shared source.
test('R1: a screencast region crops the shared frames and follows the shared fences',async()=>{
 const {ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
 const listeners=new Set(),source={closed:false,fenced:false,regionRevision:4,changedAt:1,subscribe(fn){listeners.add(fn);return()=>listeners.delete(fn);},sample:()=>({data_base64:'j',width:2560,height:1600,serial:7,signature:'s'})};
 let released=0;const shared={source,ready:Promise.resolve(),release:()=>{released++;}};
 const policy={},rect={left:20,top:40,width:200,height:100};
 const region=new ScreencastRegionCapture({shared,tab:{tab_id:'t'},scale:2,policy,rect,allowed:p=>p===policy});
 await region.start();
 assert.deepEqual(region.region,{css_width:100,css_height:50});
 assert.deepEqual(region.sample(),{data_base64:'j',width:200,height:100,serial:7,signature:'s',crop:{x:20,y:40,width:200,height:100},motion:true},'the shared frame named at the crop');
 const seen=[];region.subscribe(f=>seen.push(f));for(const l of listeners)l({data_base64:'k',width:2560,height:1600,serial:8});
 assert.deepEqual(seen.map(f=>[f.serial,f.width,f.crop.x]),[[8,200,20]]);
 source.fenced=true;assert.equal(region.valid(),false,'a fenced shared source fences the region');assert.equal(region.sample(),null);
 source.fenced=false;await region.close();assert.equal(released,1,'closing releases the shared source');assert.equal(listeners.size,0);
});

// R1c: with a guest watching, a page with a Vault-filled field gets no region video from the screencast: the lease is refused, and a
// region already streaming stops being valid once protection appears.
test('R1c: a protected page gets no screencast region video',async()=>{
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.screencastFor=async()=>({source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
 const {ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
 const tab=await f.host.displayTarget(f.command),fill={kind:'browser',target_id:tab.target_id,document_id:tab.document_id,node_ref:'backend:7'};
 for(const protection of [{unknown:true,values:[],targets:[]},{unknown:false,values:['v'],targets:[fill]},{unknown:false,values:['v'],targets:[{kind:'native',target:{}}]}]){
  f.host.protection=protection;
  await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture}),/refused|fenced/);
  assert.equal(f.host.displays.size,0,'no region stream is left');
 }
 const g=fixture();delete g.host.chromium.display;g.host.chromeWindows={current:()=>null};g.host.screencastFor=f.host.screencastFor;
 g.host.protection={unknown:false,values:[],targets:[]};
 await subscribeRegion(g.host,g.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});
 const source=[...g.host.displays.values()][0].regionSource;assert.equal(source.valid(),true);
 g.host.protection={unknown:false,values:[],targets:['t']};assert.equal(source.valid(),false,'protection appearing stops the region');
 for(const stream of [...g.host.displays.values()])await stream.close();
});

// Row 1729: the policy names every password the profile ever saved or filled, also after a restart. On the phone one saved password
// kept all page video at a still a second, and the phone locked during a film.
test('row 1729: a password saved or filled on another page does not stop this page\'s video',async()=>{
 const {ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
 const start=async protection=>{
  const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
  f.host.screencastFor=async()=>({source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
  f.host.protection=protection;await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});
  return [f,[...f.host.displays.values()][0]];
 };
 const {target_id,document_id}=await (f=>f.host.displayTarget(f.command))(fixture()),fill={kind:'browser',node_ref:'backend:7'};
 for(const targets of [[],[{...fill,target_id,document_id:'signed-in-before'}],[{...fill,target_id:'another-tab',document_id}]]){
  const [f,stream]=await start({unknown:false,values:['v'],targets});assert.equal(stream.regionSource.valid(),true);
  // A fill in this page stops it at once, also one the policy does not name yet.
  f.host.browser={...f.host.browser,fillTargets:new Map([['k',{...fill,target_id,document_id}]])};assert.equal(stream.regionSource.valid(),false);
  await stream.close();
 }
 // The owner alone: the page they filled keeps its video too, as on every other display. An agent gets no stream at all.
 const [f,stream]=await start({unknown:false,display_masked:false,values:['v'],targets:[{...fill,target_id,document_id}]});assert.equal(stream.regionSource.valid(),true);await stream.close();
 const streams=f.host.displays.size;
 for(const agent of [{_agent_input:true},{focused_agent:true}])await assert.rejects(subscribeRegion(f.host,{...f.command,...agent},'agent:a',undefined,{Screencast:ScreencastRegionCapture}));
 assert.equal(f.host.displays.size,streams);
});

test('row 1100: headless screencast region fails fast with region_video_no_display when portable encoder is unavailable',async()=>{
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.screencastFor=async()=>({source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
 f.host.protection={unknown:false,values:[],targets:[]};f.host.browser=chromeWithoutVideo();
 const {ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
 const {hostFailureMessage}=await import('./kernel-browser-error-label.mjs');
 f.host.portableEncoderUnavailable=true;
 let caught=null;
 try{await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});}catch(err){caught=err;}
 assert.ok(caught,'subscribeRegion must reject when portable encoder is unavailable');
 assert.match(hostFailureMessage(caught),/\bregion_video_no_display\b/,'public wire error label carries region_video_no_display so viewer stops retrying');
 assert.equal(f.host.displays.size,0,'no broken region stream is left');
 assert.equal(f.host.spareRegionEncoder,undefined,'does not warm a broken spare encoder');
});

test('row 1100: real PortableEncoder warm failure with unavailable python marks host unavailable even after auto-close and fails subsequent subscribe fast with region_video_no_display',async()=>{
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.screencastFor=async()=>({source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
 f.host.protection={unknown:false,values:[],targets:[]};f.host.browser=chromeWithoutVideo();
 f.host.mirror.v2.regions.resolve=async()=>{
  let live=true;
  return {...f.lease,isAlive:()=>live,isCurrent:async()=>live,close:async()=>{live=false;}};
 };
 const {ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
 const {hostFailureMessage}=await import('./kernel-browser-error-label.mjs');
 const prevPy=process.env.CHARIOX_BROWSER_DISPLAY_PYTHON;
 process.env.CHARIOX_BROWSER_DISPLAY_PYTHON='/bin/false';
 try{
  // First subscribe spawns real PortableEncoder with /bin/false; warm() fails and exchange() auto-closes it.
  let firstErr=null,firstSub=null;
  try{firstSub=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});}catch(err){firstErr=err;}
  if(firstSub){
   const s=f.host.displays.get(firstSub.subscription_id);
   await s.encoder.warming;
   assert.equal(s.encoder.unavailable,true,'failed PortableEncoder retains unavailable=true after exchange() auto-close');
   await s.close();
  }else{
   assert.match(hostFailureMessage(firstErr),/\bregion_video_no_display\b/);
  }
  assert.equal(f.host.portableEncoderUnavailable,true,'real warm/close failure marks host.portableEncoderUnavailable=true');
  assert.equal(f.host.spareRegionEncoder,undefined,'failed teardown does not warm a broken spare encoder');
  const beforeSecond=f.host.displays.size;
  let secondErr=null;
  try{await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});}catch(err){secondErr=err;}
  assert.ok(secondErr,'second subscribe rejects immediately without spawning another broken encoder');
  assert.match(hostFailureMessage(secondErr),/\bregion_video_no_display\b/,'public wire label carries region_video_no_display');
  assert.equal(f.host.displays.size,beforeSecond,'rejected second subscribe leaves no new display');
 }finally{
  if(prevPy===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_PYTHON;else process.env.CHARIOX_BROWSER_DISPLAY_PYTHON=prevPy;
  if(f.host.spareRegionEncoder){clearTimeout(f.host.spareRegionEncoder.timer);await f.host.spareRegionEncoder.encoder.close().catch(()=>{});f.host.spareRegionEncoder=null;}
  for(const stream of [...f.host.displays.values()])await stream.close().catch(()=>{});
 }
});

test('row 1100: healthy headless region close does not mark portableEncoderUnavailable and allows resubscribe',async()=>{
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.screencastFor=async()=>({source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
 f.host.protection={unknown:false,values:[],targets:[]};
 const {ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
 const makeHealthyEncoder=()=>({
  failure:null,closing:null,warm:async()=>{},
  close(){return this.closing??=(async()=>{this.failure??=new Error('MD-DISPLAY: portable encoder closed');})();},
 });
 f.host.mirror.v2.regions.resolve=async()=>{
  let live=true;
  return {...f.lease,isAlive:()=>live,isCurrent:async()=>live,close:async()=>{live=false;}};
 };
 // Inject healthy spare encoder so test does not depend on host PyAV availability.
 f.host.spareRegionEncoder={encoder:makeHealthyEncoder(),timer:setTimeout(()=>{},60_000)};
 try{
  const first=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});
  const firstStream=f.host.displays.get(first.subscription_id);
  assert.ok(firstStream,'first headless region subscribes');
  await firstStream.close();
  assert.notEqual(f.host.portableEncoderUnavailable,true,'healthy close must not disable future region subscriptions');
  if(f.host.spareRegionEncoder){clearTimeout(f.host.spareRegionEncoder.timer);await f.host.spareRegionEncoder.encoder.close().catch(()=>{});f.host.spareRegionEncoder=null;}
  f.host.spareRegionEncoder={encoder:makeHealthyEncoder(),timer:setTimeout(()=>{},60_000)};
  const second=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});
  assert.ok(second.subscription_id&&second.subscription_id!==first.subscription_id,'resubscribe succeeds after healthy close');
  await f.host.displays.get(second.subscription_id).close();
 }finally{
  if(f.host.spareRegionEncoder){clearTimeout(f.host.spareRegionEncoder.timer);await f.host.spareRegionEncoder.encoder.close().catch(()=>{});f.host.spareRegionEncoder=null;}
  for(const stream of [...f.host.displays.values()])await stream.close().catch(()=>{});
 }
});

// R1 S2/S3 (orch14 decision 11-22): a navigation fences the region screencast for good (no frame of the new document goes out on
// it); a protection event (DOM rebuilt, a target attribute) fences at once and no frame captured before that fence goes out later.
test('R1 S2/S3: navigation and protection events fence the region screencast; older frames never go out after a fence',async()=>{
 const {RegionScreencast}=await import('./kernel-browser-screencast-region.mjs');
 let clock=1_000_000;const sent=[],listeners=new Set();
 const connection={subscribe(fn){listeners.add(fn);return()=>listeners.delete(fn);},send:async(method)=>{sent.push(method);return {};}};
 const policy={unknown:false,values:[],targets:[]},tab={tab_id:'t',document_id:'doc'};
 const cast=new RegionScreencast({connection,sessionId:'s',tab,width:100,height:50,policy,allowed:p=>p===policy,now:()=>clock});
 await cast.start();
 const out=[];cast.subscribe(f=>out.push(f.capturedAt));
 const frame=at=>{for(const l of listeners)l({sessionId:'s',method:'Page.screencastFrame',params:{sessionId:1,data:'j',metadata:{timestamp:at/1000}}});};
 frame(clock-10);assert.equal(out.length,1,'a frame goes out');
 clock+=100;for(const l of listeners)l({sessionId:'s',method:'DOM.documentUpdated',params:{}});
 assert.equal(cast.sample(),null,'S3: the protection event drops the latest frame');
 frame(clock-50);assert.equal(out.length,1,'S3: a frame captured before the fence never goes out after it');
 frame(clock+5);assert.equal(out.length,2,'S3: frames after the fence go out while the policy still allows them');
 for(const l of listeners)l({sessionId:'s',method:'Page.frameNavigated',params:{frame:{id:'main',loaderId:'new'}}});
 frame(clock+50);assert.equal(out.length,2,'S2: nothing goes out after a navigation');assert.equal(cast.valid(),false);assert.equal(cast.sample(),null);
 await cast.close();assert(sent.includes('Page.stopScreencast'));
});

// R2 (P5 for screencast regions): a DPR2 viewer's region gets motion at DPR1 geometry (R0: full DPR2 frames cost 3x headed CPU
// and +43 ms P95; DPR1 geometry 1.8x and +25 ms). The shared screencast runs at the page's CSS size and the crop is the lease
// rect in CSS pixels; the exact still at rest stays the lossless DPR2 picture (unchanged).
test('R2: a DPR2 region of a display-less browser crops a DPR1-geometry screencast',async()=>{
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 const asked=[];f.host.screencastFor=async(tab,scale)=>{asked.push(scale);return {source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}};};
 class Screencast {constructor(options){this.options=options;this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};}async start(){return this;}async close(){}valid(){return true;}}
 const result=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
 assert.deepEqual(asked,[1],'the shared screencast is asked at DPR1 geometry');
 const source=[...f.host.displays.values()][0].regionSource;
 assert.deepEqual(source.options.rect,{left:10,top:20,width:100,height:50},'the crop is the lease rect in CSS pixels');
 assert.equal(result.css_width,100);assert.equal(result.css_height,50);
 for(const stream of [...f.host.displays.values()])await stream.close();
});

// R1 review 1 (P2): a screencast region returns the same validated placement as a native one: the opaque element's clip origin
// plus the inward rounding (motion runs at DPR1 geometry, R2), captured at admission; input keeps only the rounding.
const headless=f=>{delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.screencastFor=async()=>({source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
 return class Screencast {constructor(options){this.options=options;this.region={css_width:options.rect.width,css_height:options.rect.height};}async start(){return this;}async close(){}valid(){return true;}};};
for(const scale of [1,2])test(`R1: a clipped screencast region carries its placement with inward rounding at DPR${scale}`,async()=>{
 const f=fixture();f.lease.device_scale_factor=scale;const Screencast=headless(f);
 f.lease.rect={x:10.2,y:20.2,width:100.1,height:50.1};f.lease.element_offset={x:12.25,y:30.5};
 const r=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
 const stream=[...f.host.displays.values()][0];
 try{
  assert.deepEqual(r.region_offset,{x:12.25+Math.ceil(10.2)-10.2,y:30.5+Math.ceil(20.2)-20.2});
  assert.deepEqual(stream.regionPlacement,r.region_offset);
  f.lease.element_offset.x=999;assert.equal(stream.regionPlacement.x,r.region_offset.x,'captured at admission');
  assert.deepEqual(stream.regionOffset,{x:Math.ceil(10.2)-10.2,y:Math.ceil(20.2)-20.2},'input uses only the rounding');
 }finally{await stream.close();}
});
for(const value of [undefined,{x:-1,y:0},{x:0,y:NaN}])test(`R1: a screencast region refuses an invalid element offset ${JSON.stringify(value)}`,async()=>{
 const f=fixture();const Screencast=headless(f);f.lease.element_offset=value;
 await assert.rejects(subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast}));
 assert.equal(f.host.displays.size,0);
});

// R1 review 1 (P1): the lossless still at rest is the region's crop at the display's density: a DPR2 lease on a page that runs
// at scale 1 (headless) is captured through the clip scale (Chrome re-rasterizes), protected, and is css size x DPR.
test('R1: a screencast region\'s exact still is its crop at the lease density',async()=>{
 const f=fixture();f.lease.device_scale_factor=2;f.host.scales=new Map([['t',1]]);const Screencast=headless(f);
 const {encodePng}=await import('./kernel-browser-pixels.mjs'),shots=[];
 f.host.screenshot=async(tab,clip,protectedCapture)=>{shots.push({clip,protectedCapture});return {data_base64:encodePng(clip.width*clip.scale,clip.height*clip.scale,Buffer.alloc(clip.width*clip.scale*clip.height*clip.scale*4,255)),protected_regions:[]};};
 await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
 const stream=[...f.host.displays.values()][0];
 // R1 review 2: the page is scrolled to y=500; the clip is the viewport box plus that origin.
 let origins=[{pageX:0,pageY:500,scale:1}];stream.regionSource.sessionId='s';
 stream.regionSource.connection={send:async method=>{assert.equal(method,'Page.getLayoutMetrics');return {cssVisualViewport:origins.length>1?origins.shift():origins[0]};}};
 try{
  const shot=await stream.regionSource.options.exact();
  assert.deepEqual(shots,[{clip:{x:10,y:20,width:100,height:50,scale:2,origin:{pageX:0,pageY:500,scale:1}},protectedCapture:true}],'the lease rect with the page origin it was measured at');
  assert.deepEqual([shot.width,shot.height],[200,100],'css size x DPR');
  origins=[{pageX:0,pageY:500,scale:1},{pageX:0,pageY:520,scale:1}];
  await assert.rejects(stream.regionSource.options.exact(),/moved/,'a viewport that moved during the capture refuses');
  origins=[{pageX:0,pageY:0,scale:2}];
  await assert.rejects(stream.regionSource.options.exact(),/unzoomed/,'a pinch-zoomed viewport refuses');
  origins=[{pageX:0,pageY:0,scale:1}];
  f.host.screenshot=async()=>({data_base64:encodePng(1,1,Buffer.alloc(4)),protected_regions:[{x:0,y:0,width:1,height:1}]});
  await assert.rejects(stream.regionSource.options.exact(),/protected/,'a protected region in the clip refuses');
 }finally{await stream.close();}
});

// R1 review 3 (P2): a viewport that moves (or is pinch-zoomed) during an exact capture is a retryable refusal: the region's
// NativeRefiner drops that capture and refines on a later request instead of latching a failure for the subscription.
test('R1: a screencast region refines again after an exact capture the viewport moved under',async()=>{
 const {NativeRefiner}=await import('./kernel-browser-refiner.mjs'),{encodePng}=await import('./kernel-browser-pixels.mjs');
 const f=fixture();f.lease.device_scale_factor=1;f.host.scales=new Map([['t',1]]);const Screencast=headless(f);
 f.host.screenshot=async(tab,clip)=>({data_base64:encodePng(clip.width,clip.height,Buffer.alloc(clip.width*clip.height*4,255)),protected_regions:[]});
 await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
 const stream=[...f.host.displays.values()][0],source=stream.regionSource;
 let origins=[{pageX:0,pageY:0,scale:1},{pageX:0,pageY:40,scale:1}];source.sessionId='s';
 source.connection={send:async()=>({cssVisualViewport:origins.length>1?origins.shift():origins[0]})};
 let clock=1000;const pixels={run:async()=>({width:100,height:50,pixels:Buffer.alloc(4)}),close:async()=>{}};
 const refiner=new NativeRefiner(()=>source.options.exact(),{now:()=>clock,pixels,quietMs:0,verifyMs:0});
 const binding={source:{},document:'doc',policy:f.host.protection,epoch:0,serial:1,native:false,scale:1};
 try{
  assert.equal(refiner.request(binding,0,()=>true),null);await refiner.active;
  clock+=10;assert.doesNotThrow(()=>refiner.request(binding,0,()=>true),'a moved viewport is not a failure of the subscription');await refiner.active;
  const exact=refiner.request(binding,0,()=>true);
  assert(exact?.settled_verified,'the next capture refines the region');
  assert.deepEqual([exact.width,exact.height],[100,50]);
 }finally{await refiner.close();await stream.close();}
});

// Row 401 F2 (webperf-r19 A1): each subscription builds a new encoder, and its helper's cold first key frame (~96 ms: start,
// imports, first decode and crop) delayed the first picture after every re-subscribe. The encoder starts at subscribe, before
// the screencast source starts.
test('row 401 F2: a screencast region subscription starts its encoder before its source starts',async()=>{
 const {PortableEncoder}=await import('./kernel-browser-display.mjs');
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null,resolve:async()=>{throw Error('no window on a headless browser')}};
 f.host.screencastFor=async(tab,scale)=>({tab,scale});
 const order=[],warm=PortableEncoder.prototype.warm;
 PortableEncoder.prototype.warm=function(){order.push('encoder warm');return Promise.resolve();};
 class Screencast {constructor(options){this.options=options;this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};}async start(){order.push('source start');return this;}async close(){}valid(){return true;}}
 try{
  await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
  assert.deepEqual(order,['encoder warm','source start']);
 }finally{
  PortableEncoder.prototype.warm=warm;
  for(const stream of [...f.host.displays.values()])await stream.close();
 }
});

// Row 401 F2 (spare): a region retired by a mirror reset is re-subscribed 15-65 ms later, less than the helper's ~96 ms warm-up.
// Closing a screencast region stream warms one fresh helper; the next subscription takes it already warm. Unused, it closes.
test('row 401 F2: a re-subscribe takes a helper warmed when the last region closed; an unused one closes after 5 s',async t=>{
 const {PortableEncoder}=await import('./kernel-browser-display.mjs');
 t.mock.timers.enable({apis:['setTimeout']});
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null,resolve:async()=>{throw Error('no window on a headless browser')}};
 f.host.screencastFor=async(tab,scale)=>({tab,scale});
 const warmed=[],closed=[],warm=PortableEncoder.prototype.warm,close=PortableEncoder.prototype.close;
 PortableEncoder.prototype.warm=function(){warmed.push(this);return Promise.resolve();};
 PortableEncoder.prototype.close=async function(){closed.push(this);};
 class Screencast {constructor(options){this.options=options;this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};}async start(){return this;}async close(){}valid(){return true;}}
 try{
  await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
  const first=[...f.host.displays.values()][0];
  assert.equal(warmed.length,1,'the first subscription warms its own encoder');
  await first.close();f.host.displays.clear();
  assert.equal(warmed.length,2,'closing the region warms one spare helper');
  const spare=warmed[1];
  f.retire?.();
  const g=fixture();delete g.host.chromium.display;g.host.chromeWindows=f.host.chromeWindows;g.host.screencastFor=f.host.screencastFor;
  g.host.spareRegionEncoder=f.host.spareRegionEncoder;
  await subscribeRegion(g.host,g.command,'terminal:a',undefined,{Screencast});
  const second=[...g.host.displays.values()][0];
  assert.equal(second.encoder,spare,'the re-subscribe takes the warm spare');
  assert.equal(warmed.length,2,'no new cold encoder for it');
  await second.close();
  const unused=warmed[2];assert.ok(unused,'the second close warms a new spare');
  t.mock.timers.tick(5000);await Promise.resolve();
  assert.ok(closed.includes(unused),'an unused spare closes after 5 s');
 }finally{PortableEncoder.prototype.warm=warm;PortableEncoder.prototype.close=close;}
});

// Row 665: on a headed browser whose one X11 window shows another Tab, a non-active Tab's page region
// falls back to the Tab's shared screencast crop instead of refusing, enabling simultaneous video across
// panes and cards while the active Tab keeps native X11 capture and missing arbiter still fails closed.
test('row 665: headed non-active tab region falls back to screencast video simultaneously with active native tab',async()=>{
 const f=fixture();
 const bgTab={tab_id:'bg',target_id:'target-bg',document_id:'doc-bg'};
 f.host.tabs.set('bg',bgTab);f.host.scales.set('bg',2);
 const bgLease={binding_id:'opaque-bg',tab_id:'bg',generation:2,document_id:'doc-bg',sequence:3,input_epoch:3,
  rect:{x:10,y:20,width:100,height:50},element_offset:{x:0,y:0},device_scale_factor:2,
  isAlive:()=>true,isCurrent:async()=>true,close:async()=>{},
  attachDisplay:s=>f.host.displays.set(s.subscription_id,s),resolveInput:async()=>({guard:async()=>{},input:{kind:'click',x:11,y:22}})};
 f.host.displayTarget=async cmd=>cmd.tab_id==='bg'?bgTab:f.tab;
 f.host.mirror.v2.regions.resolve=async target=>target.region_id==='n-bg'?bgLease:f.lease;
 f.host.screencastFor=async(tab,scale)=>({source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
 const screencastTabs=[];
 class Screencast {
  constructor(options){this.options=options;screencastTabs.push(options.tab.tab_id);this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};}
  async start(){return this;}async close(){}valid(){return true;}
 }
 // Active tab gets native X11 capture; background tab gets screencast region simultaneously.
 const activeRes=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture,Screencast});
 const bgCmd={...f.command,tab_id:'bg',target:{kind:'region',mirror_subscription_id:'mirror-bg',document_id:'doc-bg',sequence:3,region_id:'n-bg'}};
 const bgRes=await subscribeRegion(f.host,bgCmd,'terminal:b',undefined,{Capture:f.Capture,Screencast});
 try{
  assert.equal(activeRes.source_kind,'region');
  assert.equal(bgRes.source_kind,'region');
  assert.equal(f.host.displays.size,2,'both active native and background screencast region streams live simultaneously');
  const activeStream=f.host.displays.get(activeRes.subscription_id),bgStream=f.host.displays.get(bgRes.subscription_id);
  assert.ok(!activeStream.regionScreencast,'active tab uses native X11 capture');
  assert.equal(bgStream.regionScreencast,true,'background tab uses screencast region capture');
  assert.deepEqual(screencastTabs,['bg']);
 }finally{
  for(const s of [...f.host.displays.values()])await s.close();
 }
});

// Row 1097 (reopen of Row 448): a looping transparent video over a static canvas causes headless Chrome to emit
// repeated bit-identical Page.screencastFrame JPEGs. Deduplicating unchanged frames keeps serial and changedAt
// stable so NativeRefiner reaches quietMs and delivers the lossless exact still instead of staying in lossy H.264.
test('Row 1097: identical RegionScreencast frames keep serial/changedAt stable for exact refinement; changed and post-fence frames emit',async()=>{
 const {RegionScreencast}=await import('./kernel-browser-screencast-region.mjs');
 const {NativeRefiner}=await import('./kernel-browser-refiner.mjs');
 let clock=1_000_000,mono=1_000;
 const acks=[],listeners=new Set();
 const connection={
  subscribe(fn){listeners.add(fn);return()=>listeners.delete(fn);},
  send:async(method,params)=>{if(method==='Page.screencastFrameAck')acks.push(params.sessionId);return {};},
 };
 const policy={unknown:false,values:[],targets:[]},tab={tab_id:'t',document_id:'doc'};
 const cast=new RegionScreencast({connection,sessionId:'s',tab,width:100,height:50,policy,allowed:p=>p===policy,now:()=>clock});
 await cast.start();
 const out=[];cast.subscribe(f=>out.push(f));
 const emit=(sessionId,data,at)=>{for(const l of listeners)l({sessionId:'s',method:'Page.screencastFrame',params:{sessionId,data,metadata:{timestamp:at/1000}}});};
 const origNow=performance.now;
 performance.now=()=>mono;
 let exactCalls=0;
 const pixels={run:async()=>({width:100,height:50,pixels:Buffer.alloc(4)}),close:async()=>{}};
 const refiner=new NativeRefiner(async()=>{exactCalls++;return {data_base64:'cG5n',width:100,height:50,document_id:'doc'};},{now:()=>mono,pixels,quietMs:300,verifyMs:250});
 try{
  emit(1,'same-jpeg',clock+10);
  assert.equal(out.length,1);
  assert.equal(cast.sample().serial,1);
  const firstChangedAt=cast.changedAt;
  // Repeated identical screencast frames (e.g. looping transparent video) must still ACK but not reset changedAt or serial.
  for(let k=2;k<=6;k++){
   mono+=80;clock+=80;
   emit(k,'same-jpeg',clock);
  }
  assert.deepEqual(acks,[1,2,3,4,5,6],'every screencast frame is still ACKed');
  assert.equal(out.length,1,'identical frames do not re-emit to motion encoder');
  assert.equal(cast.sample().serial,1,'serial stays stable across identical frames');
  assert.equal(cast.changedAt,firstChangedAt,'changedAt does not reset on identical frames');
  // 400 ms elapsed since firstChangedAt -> NativeRefiner reaches quietMs (300 ms) and refines to exact PNG.
  const binding={source:cast,document:'doc',policy,epoch:0,serial:cast.sample().serial,native:false,scale:1};
  assert.equal(refiner.request(binding,cast.changedAt,()=>cast.sample()?.serial===binding.serial),null);
  await refiner.active;
  const exact=refiner.request(binding,cast.changedAt,()=>cast.sample()?.serial===binding.serial);
  assert.equal(exactCalls,1,'exactCapture runs once quietMs elapses');
  assert.equal(exact?.settled_verified,true,'refiner settles to exact lossless PNG');
  // Real motion (different frame bytes) advances immediately.
  mono+=20;clock+=20;
  emit(7,'moved-jpeg',clock);
  assert.equal(out.length,2,'changed frame emits immediately');
  assert.equal(cast.sample().serial,2);
  assert.equal(cast.changedAt,mono);
  // After a protection fence, even matching bytes must re-emit.
  clock+=20;mono+=20;
  for(const l of listeners)l({sessionId:'s',method:'DOM.documentUpdated',params:{}});
  emit(8,'moved-jpeg',clock+5);
  assert.equal(out.length,3,'post-fence frame emits even if bytes match pre-fence frame');
  assert.equal(cast.sample().serial,3);
 }finally{
  performance.now=origNow;
  await refiner.close();
  await cast.close();
 }
});

// Row 1097: after a navigation commits a new document, old regions from the prior document may not have finished
// unsubscribing yet (entry.users > 0). screencastFor must replace the dead/prior-document entry cleanly after
// stopping its screencast, serialize concurrent new-document subscribers onto one shared source, and ignore late
// releases from the prior document while still refusing conflicting scale requests on a live same-document entry.
test('Row 1097: screencastFor replaces a stale-document entry while prior users are still releasing and shares one source across concurrent callers',async()=>{
 const {KernelBrowserHost}=await import('./kernel-browser-host.mjs');
 const ops=[],listeners=new Set();
 const connection={
  subscribe(fn){listeners.add(fn);return()=>listeners.delete(fn);},
  send:async(method)=>{ops.push(method);return {};},
 };
 const host=Object.create(KernelBrowserHost.prototype);
 host.generation=1;
 host.protection={unknown:false,values:[],targets:[]};
 host.timing=()=>{};
 host.pageSize=()=>({width:886,height:588});
 host.browser={resolvePageTarget:async()=>({connection,sessionId:'s1'})};
 const tab1={tab_id:'t1',target_id:'target1',document_id:'doc1'};
 const tab2={tab_id:'t1',target_id:'target1',document_id:'doc2'};
 const s1a=await host.screencastFor(tab1,1);
 const s1b=await host.screencastFor(tab1,1);
 assert.equal(s1a.source,s1b.source);
 await s1a.ready;
 // Navigation to doc2 fences doc1's screencast; doc1's two regions have not released yet.
 for(const l of listeners)l({sessionId:'s1',method:'Page.frameNavigated',params:{frame:{id:'main',loaderId:'doc2'}}});
 assert.equal(s1a.source.valid(),false);
 // Two concurrent doc2 regions subscribe before doc1 releases.
 const [s2a,s2b]=await Promise.all([host.screencastFor(tab2,1),host.screencastFor(tab2,1)]);
 assert.equal(s2a.source,s2b.source,'concurrent doc2 subscribers share one screencast');
 assert.notEqual(s2a.source,s1a.source,'doc2 gets a fresh screencast');
 await Promise.all([s2a.ready,s2b.ready]);
 assert.deepEqual(ops,['Page.startScreencast','Page.stopScreencast','Page.startScreencast'],'old screencast stops before new one starts');
 // Late releases from doc1 must not close doc2's live screencast.
 await s1a.release();
 await s1b.release();
 assert.equal(s2a.source.closed,false,'late prior-document release never closes the new document screencast');
 // Conflicting scale on a live same-document entry with active users still refuses.
 await assert.rejects(host.screencastFor(tab2,2),/stale_reference|region_retired|refused/i);
 await s2a.release();
 await s2b.release();
 assert.equal(s2a.source.closed,true);
});

test('row 1100: headless screencast region falls back to BrowserEncoder WebCodecs with crop when PortableEncoder lacks PyAV',async()=>{
 const {BrowserEncoder}=await import('./kernel-browser-webcodecs.mjs');
 const {subscribeScreencastRegion}=await import('./kernel-browser-screencast-region.mjs');
 const prevPython=process.env.CHARIOX_BROWSER_DISPLAY_PYTHON;
 const prevSw=process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE;
 process.env.CHARIOX_BROWSER_DISPLAY_PYTHON='/bin/false';
 process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE='1';
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.screencastFor=async()=>({source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
 const calls=[];
 f.host.browser={resolvePageTarget:async targetId=>({sessionId:'s-wc',connection:{send:async(method,params)=>{
  calls.push({method,params});
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f1',loaderId:'d'}}};
  if(method==='Page.createIsolatedWorld')return {executionContextId:42};
  if(method==='Runtime.evaluate')return {result:{type:'undefined'}};
  if(method==='Runtime.callFunctionOn'){
   if(params.functionDeclaration.includes('.probe('))return {result:{value:true}};
   if(params.functionDeclaration.includes('.encode('))return {result:{value:{data_base64:'AAAA',key:true}}};
   return {result:{type:'undefined'}};
  }
  return {};
 }}})};
 class Screencast {constructor(options){this.options=options;this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};}async start(){return this;}async close(){}valid(){return true;}}
 try{
  const sub=await subscribeScreencastRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
  assert.equal(f.host.portableEncoderUnavailable,true,'failed PortableEncoder warm marks portableEncoderUnavailable');
  assert.equal(sub.codec,'avc1.420033');
  const stream=f.host.displays.get(sub.subscription_id);
  assert(stream.encoder instanceof BrowserEncoder,'region falls back to isolated-world BrowserEncoder');
  const encoded=await stream.encoder.encode('ZmFrZQ==',3_000_000,true,'avc1.420033',[],{crop:{x:10,y:20,width:100,height:50}});
  assert.deepEqual(encoded,{data_base64:'AAAA',key:true});
  const encodeCall=calls.find(c=>c.method==='Runtime.callFunctionOn'&&c.params.functionDeclaration.includes('.encode('));
  assert.deepEqual(encodeCall.params.arguments[0].value.crop,{x:10,y:20,width:100,height:50});
  assert.equal(encodeCall.params.arguments[0].value.preferSoftware,true);
  await stream.close();
  assert.equal(f.host.spareRegionEncoder??null,null,'teardown does not warm a broken PortableEncoder spare');
 }finally{
  if(prevPython===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_PYTHON;else process.env.CHARIOX_BROWSER_DISPLAY_PYTHON=prevPython;
  if(prevSw===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE;else process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE=prevSw;
 }
});

test('row 1100: headless screencast region closes candidate BrowserEncoder and fails fast when WebCodecs probe is unsupported',async()=>{
 const {subscribeScreencastRegion}=await import('./kernel-browser-screencast-region.mjs');
 const {hostErrorLabel}=await import('./kernel-browser-error-label.mjs');
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.portableEncoderUnavailable=true;
 f.host.inputEpochs=new Map();f.host.inputChangedAt=new Map();f.host.compositors=new Map();f.host.scrolling=new Map();
 f.host.screencastFor=async()=>({source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
 let closedContext=false;
 f.host.browser={resolvePageTarget:async()=>({sessionId:'s-wc',connection:{send:async(method,params)=>{
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f1',loaderId:'d'}}};
  if(method==='Page.createIsolatedWorld')return {executionContextId:43};
  if(method==='Runtime.evaluate')return {result:{type:'undefined'}};
  if(method==='Runtime.callFunctionOn'){
   if(params.functionDeclaration.includes('.probe('))return {result:{value:false}};
   if(params.functionDeclaration.includes('.close()')){closedContext=true;return {result:{type:'undefined'}};}
  }
  return {};
 }}})};
 class Screencast {constructor(options){this.options=options;this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};}async start(){return this;}async close(){}valid(){return true;}}
 let caught;
 try{await subscribeScreencastRegion(f.host,f.command,'terminal:a',undefined,{Screencast});}catch(error){caught=error;}
 assert(caught,'must fail when neither PortableEncoder nor WebCodecs is available');
 assert.match(hostErrorLabel(caught),/region_video_no_display/);
 assert.equal(closedContext,true,'candidate BrowserEncoder isolated world must be closed on probe refusal');
});

test('row 1742: a region never gets a picture of another size than its page',async()=>{
 const {RegionScreencast,jpegSize}=await import('./kernel-browser-screencast-region.mjs');
 const jpeg=(width,height,tail,before=0)=>{const b=Buffer.alloc(before+27+tail.length);b.writeUInt16BE(0xffd8,0);b.writeUInt16BE(0xffe2,2);b.writeUInt16BE(before+2,4);const at=before+6;b.writeUInt16BE(0xffc0,at);b.writeUInt16BE(17,at+2);b[at+4]=8;b.writeUInt16BE(height,at+5);b.writeUInt16BE(width,at+7);b.write(tail,at+9);return b.toString('base64');};
 assert.deepEqual(jpegSize(jpeg(528,662,'a')),{width:528,height:662});
 assert.deepEqual(jpegSize(jpeg(528,662,'a',9000)),{width:528,height:662},'also behind a long colour profile');
 assert.equal(jpegSize('AAAA'),null);
 const policy={},listeners=new Set(),acks=[],marks=[],connection={subscribe:fn=>(listeners.add(fn),()=>listeners.delete(fn)),send:async method=>{if(method==='Page.screencastFrameAck')acks.push(method);}};
 const cast=await new RegionScreencast({connection,sessionId:'s',tab:{tab_id:'t',document_id:'d'},width:528,height:662,policy,allowed:p=>p===policy,timing:stage=>marks.push(stage)}).start();
 const got=[];cast.subscribe(frame=>got.push(frame.data_base64));
 const send=data=>{for(const fn of listeners)fn({sessionId:'s',method:'Page.screencastFrame',params:{data,sessionId:1,metadata:{timestamp:Date.now()/1000}}});};
 const old=jpeg(528,328,'old'),right=jpeg(528,662,'new');
 send(old);
 assert.deepEqual(got,[],'the old window shape, shrunk, never reaches a region');assert.equal(cast.sample(),null);
 assert.equal(acks.length,1,'Chrome is told to go on');assert.deepEqual(marks,['region_screencast_other_size']);
 send(right);
 assert.deepEqual(got,[right]);assert.equal(cast.sample().data_base64,right);
 // Never by waiting long enough; a rounding difference is the same page.
 for(let i=0;i<40;i++)send(old);assert.equal(got.length,1);assert.equal(marks.length,2,'one mark per run of them');
 send(jpeg(529,661,'rounded'));assert.equal(got.length,2);
 await cast.close();
});
test('row 1742: a video check without an answer is asked again; only a real no ends live video for the document',async()=>{
 const {BrowserEncoder}=await import('./kernel-browser-webcodecs.mjs');
 const {subscribeScreencastRegion}=await import('./kernel-browser-screencast-region.mjs');
 const {hostFailureMessage}=await import('./kernel-browser-error-label.mjs');
 class Screencast {constructor(options){this.options=options;this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};}async start(){return this;}async close(){}valid(){return true;}}
 // What Chrome does the first time: the worker runs into its time limit, the page context goes away, the tab does not answer.
 const passing={
  'worker time limit':method=>method==='probe'?{exceptionDetails:{text:'isolated worker failed'}}:null,
  'context gone':method=>{if(method==='probe')throw Error('Cannot find context with specified id');return null;},
  'no page yet':method=>method==='Page.getFrameTree'?{frameTree:{frame:{id:'f1'}}}:null,
  'install failed':method=>{if(method==='Runtime.evaluate')throw Error('CDP evaluate failed');return null;},
 };
 for(const [name,first] of Object.entries(passing)){
  const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
  f.host.portableEncoderUnavailable=true;
  f.host.mirror.v2.regions.resolve=async()=>{let live=true;return {...f.lease,isAlive:()=>live,isCurrent:async()=>live,close:async()=>{live=false;}};};
  f.host.screencastFor=async()=>({source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
  let ready=false;
  f.host.browser={resolvePageTarget:async()=>({sessionId:'s-wc',connection:{send:async(method,params)=>{
   const probe=method==='Runtime.callFunctionOn'&&params.functionDeclaration.includes('.probe(');
   const failure=ready?null:first(probe?'probe':method);
   if(failure)return failure;
   if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f1',loaderId:'d'}}};
   if(method==='Page.createIsolatedWorld')return {executionContextId:44};
   if(probe)return {result:{value:true}};
   return {result:{type:'undefined'}};
  }}})};
  let caught=null;
  try{await subscribeScreencastRegion(f.host,f.command,'terminal:a',undefined,{Screencast});}catch(error){caught=error;}
  assert(caught,`${name}: the first try is refused`);
  assert.match(hostFailureMessage(caught),/\bregion_video_not_ready\b/,`${name}: the reply says "not ready"`);
  assert.doesNotMatch(hostFailureMessage(caught),/region_video_no_display/,`${name}: the viewer must not give up on the document`);
  assert.equal(f.host.displays.size,0,`${name}: no broken stream is left`);
  ready=true;
  const sub=await subscribeScreencastRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
  const stream=f.host.displays.get(sub.subscription_id);
  assert(stream.encoder instanceof BrowserEncoder,`${name}: the next try gives live video`);
  await stream.close();
 }
});
test('row 1218: headless screencast region uses steady-state publishCurrent and skips unused Page.getLayoutMetrics per frame',async()=>{
 const {subscribeScreencastRegion}=await import('./kernel-browser-screencast-region.mjs');
 const {displayCredit}=await import('./kernel-browser-display-credit.mjs');
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.portableEncoderUnavailable=true;
 f.host.inputEpochs=new Map();f.host.inputChangedAt=new Map();f.host.compositors=new Map();f.host.scrolling=new Map();
 let layoutCalls=0,isCurrentCalls=0,publishCurrentCalls=0;
 const sample={serial:1,document_id:'d',tab_id:'t',width:100,height:50,data_base64:'ZmFrZQ==',motion:true};
 f.host.screencastFor=async()=>({source:{closed:false,fenced:false,regionRevision:0,changedAt:performance.now(),connection:{send:async(method)=>{if(method==='Page.getLayoutMetrics')layoutCalls++;return {cssVisualViewport:{pageX:0,pageY:0,scale:1}};}} ,sessionId:'s-sc',subscribe:()=>()=>{},sample:()=>sample},ready:Promise.resolve(),release:()=>{}});
 f.host.compositorFor=async(_tab,stream)=>stream.regionSource;
 f.host.browser={resolvePageTarget:async()=>({sessionId:'s-wc',connection:{send:async(method,params)=>{
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f1',loaderId:'d'}}};
  if(method==='Page.createIsolatedWorld')return {executionContextId:44};
  if(method==='Runtime.evaluate')return {result:{type:'undefined'}};
  if(method==='Runtime.callFunctionOn'){
   if(params.functionDeclaration.includes('.probe('))return {result:{value:true}};
   if(params.functionDeclaration.includes('.encode('))return {result:{value:{data_base64:'AAAA',key:true}}};
   return {result:{type:'undefined'}};
  }
  return {};
 }}})};
 const origResolve=f.host.mirror.v2.regions.resolve;
 f.host.mirror.v2.regions.resolve=async(...args)=>{
  const lease=await origResolve(...args);
  const origCurrent=lease.isCurrent;
  return {...lease,isCurrent:async()=>{isCurrentCalls++;return origCurrent();},publishCurrent:async()=>{publishCurrentCalls++;return true;}};
 };
 class Screencast {
  constructor(options){this.options=options;this.shared=options.shared;this.tab=options.tab;this.policy=options.policy;this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};}
  get connection(){return this.shared.source.connection;}
  get sessionId(){return this.shared.source.sessionId;}
  get regionRevision(){return this.shared.source.regionRevision;}
  get changedAt(){return this.shared.source.changedAt;}
  async start(){return this;}
  subscribe(){return ()=>{};}
  sample(){return sample;}
  allowed(){return true;}
  valid(){return true;}
  async close(){}
 }
 const sub=await subscribeScreencastRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
 const stream=f.host.displays.get(sub.subscription_id);
 try{
  assert.equal(typeof stream.regionFrameCurrent,'function','headless region must wire publishCurrent as regionFrameCurrent');
  isCurrentCalls=0;
  let reply=await displayCredit(f.host,stream,{generation:f.host.generation,after_sequence:0});
  if(!reply.frame_sent){await stream.producer.waitReady(200);reply=await displayCredit(f.host,stream,{generation:f.host.generation,after_sequence:0});}
  assert.equal(reply.frame_sent,true);
  assert.equal(layoutCalls,0,'compositor frame delivery must not invoke unused Page.getLayoutMetrics');
  assert.equal(publishCurrentCalls,1,'frame publication must validate through steady-state publishCurrent');
  assert.equal(isCurrentCalls,0,'steady-state frame publication must not invoke full per-frame isCurrent');
 }finally{await stream.close();}
});

test('row 1218: headless region prefers DirectVideoCapture over Page.startScreencast, fences on policy, and falls back when refused',async()=>{
 const {subscribeScreencastRegion}=await import('./kernel-browser-screencast-region.mjs');
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.inputEpochs=new Map();f.host.inputChangedAt=new Map();f.host.compositors=new Map();f.host.scrolling=new Map();
 let screencastCalls=0;
 f.host.screencastFor=async()=>{screencastCalls++;return {source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}};};
 const listeners=new Set();
 const directConn={
  subscribe(fn){listeners.add(fn);return()=>listeners.delete(fn);},
  async send(method,params){
   if(method==='Runtime.evaluate'&&params.expression.includes('installDirectVideoController'))return {result:{value:{ok:true,tag:'video',acceleration:'prefer-hardware'}}};
   return {};
  }
 };
 const origResolve=f.host.mirror.v2.regions.resolve;
 f.host.mirror.v2.regions.resolve=async(...args)=>{
  const lease=await origResolve(...args);
  return {...lease,directElement:()=>({connection:directConn,sessionId:'s-dv',executionContextId:99,uniqueContextId:'u-99',worldRef:'__world',regionId:'n1'})};
 };
 class Screencast {constructor(options){this.options=options;this.region={css_width:options.rect.width/options.scale,css_height:options.rect.height/options.scale};}async start(){return this;}async close(){}valid(){return true;}}
 const sub=await subscribeScreencastRegion(f.host,f.command,'terminal:a',undefined,{Screencast});
 const stream=f.host.displays.get(sub.subscription_id);
 try{
  assert.equal(screencastCalls,0,'eligible direct <video> region must not start Page.startScreencast');
  assert.equal(f.host.directVideoRegions?.size,1,'direct video source must register on host for synchronous MP-11 policy fencing');
  // Simulate host.protect(policy) synchronous fencing:
  for(const s of f.host.directVideoRegions)s.fence('policy',true);
  assert.equal(stream.regionSource.valid(),false,'policy fence must immediately invalidate direct video source');
 }finally{await stream.close();}
 assert.equal(f.host.directVideoRegions?.size,0,'closing stream must unregister direct video source');
 assert.equal(f.host.spareRegionEncoder,undefined,'closing direct video stream must not warm a spare PortableEncoder');

 // When direct start refuses (e.g. canvas / DRM / tainted), cleanly fall back to ScreencastRegionCapture.
 const g=fixture();delete g.host.chromium.display;g.host.chromeWindows={current:()=>null};
 g.host.portableEncoderUnavailable=true;
 g.host.inputEpochs=new Map();g.host.inputChangedAt=new Map();g.host.compositors=new Map();g.host.scrolling=new Map();
 let fallbackScreencastCalls=0;
 g.host.screencastFor=async()=>{fallbackScreencastCalls++;return {source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}};};
 g.host.browser={resolvePageTarget:async()=>({sessionId:'s-wc',connection:{send:async(method,params)=>{
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f1',loaderId:'d'}}};
  if(method==='Page.createIsolatedWorld')return {executionContextId:45};
  if(method==='Runtime.evaluate')return {result:{type:'undefined'}};
  if(method==='Runtime.callFunctionOn'&&params.functionDeclaration.includes('.probe('))return {result:{value:true}};
  return {};
 }}})};
 const origResolveG=g.host.mirror.v2.regions.resolve;
 g.host.mirror.v2.regions.resolve=async(...args)=>{
  const lease=await origResolveG(...args);
  return {...lease,directElement:()=>({connection:{subscribe:()=>()=>{},send:async()=>({result:{value:{ok:false,reason:'native_overlay'}}})},sessionId:'s-dv2',executionContextId:100,worldRef:'__world',regionId:'n1'})};
 };
 const subFallback=await subscribeScreencastRegion(g.host,g.command,'terminal:a',undefined,{Screencast});
 const streamFallback=g.host.displays.get(subFallback.subscription_id);
 try{
  assert.equal(fallbackScreencastCalls,1,'refused direct video (e.g. native <video controls> / showing textTracks) must cleanly fall back to Page.startScreencast');
  assert.equal(g.host.directVideoRegions?.size,0,'refused direct video must not remain registered');
 }finally{await streamFallback.close();}
});

test('row 1218 fix 4: subscribeScreencastRegion wires in-place moveRegionCrop and preencoded direct video uses 1500ms refiner quietMs',async()=>{
 const {subscribeScreencastRegion,ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
 const {displayCredit}=await import('./kernel-browser-display-credit.mjs');
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.inputEpochs=new Map();f.host.inputChangedAt=new Map();f.host.compositors=new Map();f.host.scrolling=new Map();
 f.host.compositorFor=async(_tab,s)=>s.regionSource;
 f.host.screencastFor=async()=>{throw Error('direct video must not start screencast');};
 const directConn={
  subscribe:()=>()=>{},
  async send(method,params){
   if(method==='Runtime.evaluate'&&params.expression.includes('installDirectVideoController'))return {result:{value:{ok:true,tag:'video',acceleration:'prefer-hardware'}}};
   return {};
  }
 };
 const origResolve=f.host.mirror.v2.regions.resolve;
 f.host.mirror.v2.regions.resolve=async(...args)=>{
  const lease=await origResolve(...args);
  return {...lease,directElement:()=>({connection:directConn,sessionId:'s-dv',executionContextId:99,uniqueContextId:'u-99',worldRef:'__world',regionId:'n1'})};
 };
 const sub=await subscribeScreencastRegion(f.host,f.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});
 const stream=f.host.displays.get(sub.subscription_id);
 const png1x1=Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=','base64');
 const directShots=[];
 f.host.screenshot=async(_tab,clip)=>{directShots.push(clip);return {data_base64:png1x1.toString('base64'),protected_regions:[]};};
 directConn.send=async(method,params)=>{
  if(method==='Page.getLayoutMetrics')return {cssVisualViewport:{pageX:5,pageY:7,scale:1}};
  if(method==='Runtime.evaluate'&&params.expression.includes('installDirectVideoController'))return {result:{value:{ok:true,tag:'video',acceleration:'prefer-hardware'}}};
  return {};
 };
 try{
  assert.equal(typeof stream.moveRegionCrop,'function','headless direct region must wire moveRegionCrop');
  // Pure translation (same width & height 100x50, still unclipped) must move in-place without retiring the lease.
  assert.equal(await stream.moveRegionCrop({box:[30,60,100,50],rect:{x:30,y:60,width:100,height:50},composited:false}),true);
  // Exact capture after a translation must request the moved viewport rectangle, not the stale subscription origin.
  await stream.regionSource.exactCapture();
  assert.equal(directShots.length,1);
  assert.deepEqual(directShots[0],{x:30,y:60,width:100,height:50,scale:directShots[0].scale,origin:{pageX:5,pageY:7,scale:1}});
  // Size change or clipping must return false so lease retires cleanly.
  assert.equal(await stream.moveRegionCrop({box:[30,60,140,50],rect:{x:30,y:60,width:140,height:50},composited:false}),false);
  assert.equal(await stream.moveRegionCrop({box:[30,60,100,50],rect:{x:40,y:60,width:90,height:50},composited:false}),false);

  // Verify preencoded DirectVideoCapture configures NativeRefiner with quietMs=1500 (not 300ms).
  stream.regionSource.latest={data_base64:'AA==',width:100,height:50,capturedAt:Date.now(),captured_ms:Date.now(),generation:0,document_id:'doc',tab_id:'t',motion:true,serial:1,signature:'0:1',crop:{preencoded:true,key:true,acceleration:'prefer-hardware'}};
  stream.regionSource.changedAt=performance.now();
  await displayCredit(f.host,stream,{generation:2,after_sequence:0,push:{congested:false}});
  assert.equal(stream.refiner?.quietMs,1500,'preencoded direct video refiner must use 1500ms quietMs to prevent 300ms screenshot stalls');
 }finally{await stream.close();}

 // Also verify ScreencastRegionCapture moves crop origin AND exactCapture origin in-place on translation.
 const g=fixture();delete g.host.chromium.display;g.host.chromeWindows={current:()=>null};
 g.host.portableEncoderUnavailable=true;
 g.host.inputEpochs=new Map();g.host.inputChangedAt=new Map();g.host.compositors=new Map();g.host.scrolling=new Map();
 g.host.screencastFor=async()=>({source:{closed:false,fenced:false,sessionId:'s-sc',connection:{send:async m=>m==='Page.getLayoutMetrics'?{cssVisualViewport:{pageX:10,pageY:20,scale:1}}:{}},subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}});
 const scShots=[];
 g.host.screenshot=async(_tab,clip)=>{scShots.push(clip);return {data_base64:png1x1.toString('base64'),protected_regions:[]};};
 g.host.browser={resolvePageTarget:async()=>({sessionId:'s-wc',connection:{send:async(method,params)=>{
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f1',loaderId:'doc'}}};
  if(method==='Page.createIsolatedWorld')return {executionContextId:45};
  if(method==='Runtime.evaluate')return {result:{type:'undefined'}};
  if(method==='Runtime.callFunctionOn'&&params.functionDeclaration.includes('.probe('))return {result:{value:true}};
  return {};
 }}})};
 const subSc=await subscribeScreencastRegion(g.host,g.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});
 const streamSc=g.host.displays.get(subSc.subscription_id);
 try{
  assert.equal(await streamSc.moveRegionCrop({box:[42,74,100,50],rect:{x:42,y:74,width:100,height:50},composited:false}),true);
  assert.deepEqual({left:streamSc.regionSource.rect.left,top:streamSc.regionSource.rect.top},{left:42,top:74});
  await streamSc.regionSource.exactCapture();
  assert.equal(scShots.length,1);
  assert.deepEqual(scShots[0],{x:42,y:74,width:100,height:50,scale:scShots[0].scale,origin:{pageX:10,pageY:20,scale:1}});
 }finally{await streamSc.close();}
});

test('row 1218 fix 5: subscribeScreencastRegion falls back to composited ScreencastRegionCapture when <video> has nonzero padding or border', async () => {
 const {subscribeScreencastRegion,ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
 const g=fixture();delete g.host.chromium.display;g.host.chromeWindows={current:()=>null};
 g.host.portableEncoderUnavailable=true;
 g.host.inputEpochs=new Map();g.host.inputChangedAt=new Map();g.host.compositors=new Map();g.host.scrolling=new Map();
 let screencastStarts=0;
 g.host.screencastFor=async()=>{screencastStarts++;return {source:{closed:false,fenced:false,subscribe:()=>()=>{},sample:()=>null},ready:Promise.resolve(),release:()=>{}};};
 g.host.browser={resolvePageTarget:async()=>({sessionId:'s-wc',connection:{send:async(method,params)=>{
  if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f1',loaderId:'doc'}}};
  if(method==='Page.createIsolatedWorld')return {executionContextId:46};
  if(method==='Runtime.evaluate')return {result:{type:'undefined'}};
  if(method==='Runtime.callFunctionOn'&&params.functionDeclaration.includes('.probe('))return {result:{value:true}};
  return {};
 }}})};
 const vm=await import('node:vm');
 let bindingName=null,directReply=null;
 const directConn={
  subscribe:()=>()=>{},
  async send(method,params){
   if(method==='Runtime.addBinding'){bindingName=params.name;return {};}
   if(method==='Runtime.evaluate'&&params.expression.includes('installDirectVideoController')){
    const el={localName:'video',isConnected:true,readyState:4,videoWidth:320,videoHeight:180,controls:false,hasAttribute:()=>false,textTracks:[],addEventListener(){},removeEventListener(){},requestVideoFrameCallback:()=>1,cancelVideoFrameCallback(){}};
    const scope={
     __world:{mediaNode:()=>el},
     [bindingName]:()=>{},
     VideoEncoder:class{configure(){}encode(){}close(){}},VideoFrame:class{close(){}},
     performance,setTimeout,clearTimeout,btoa,
     getComputedStyle:()=>({objectFit:'fill',paddingTop:'20px',paddingRight:'20px',paddingBottom:'20px',paddingLeft:'20px',borderTopWidth:'0px',borderRightWidth:'0px',borderBottomWidth:'0px',borderLeftWidth:'0px'}),
    };
    directReply=vm.runInNewContext(params.expression,scope);
    return {result:{value:directReply}};
   }
   return {};
  }
 };
 const origResolve=g.host.mirror.v2.regions.resolve;
 g.host.mirror.v2.regions.resolve=async(...args)=>{
  const lease=await origResolve(...args);
  return {...lease,directElement:()=>({connection:directConn,sessionId:'s-dv-pad',executionContextId:101,worldRef:'__world',regionId:'n1'})};
 };
 const sub=await subscribeScreencastRegion(g.host,g.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});
 const stream=g.host.displays.get(sub.subscription_id);
 try{
  assert.deepEqual({...directReply},{ok:false,reason:'box_inset'},'padded <video> must decline DirectVideoCapture with box_inset');
  assert.equal(screencastStarts,1,'padded <video> must fall back to composited ScreencastRegionCapture instead of DirectVideoCapture');
  assert.equal(g.host.directVideoRegions?.size??0,0,'padded <video> must not register a DirectVideoCapture');
 }finally{await stream.close();}
});

test('row 1218 fix 6: DirectVideoCapture moveRegionCrop preserves negotiated exact-still dimensions across fractional shifts and passes presenter validation', async () => {
 const {subscribeScreencastRegion,ScreencastRegionCapture}=await import('./kernel-browser-screencast-region.mjs');
 const {encodePng}=await import('./kernel-browser-pixels.mjs');
 const {BrowserDisplayPresenter}=await import('../../../browser-display/presenter.mjs');
 const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
 f.host.portableEncoderUnavailable=true;
 f.host.inputEpochs=new Map();f.host.inputChangedAt=new Map();f.host.compositors=new Map();f.host.scrolling=new Map();
 f.host.screencastFor=async()=>{throw Error('direct video must not open screencast');};
 const directShots=[];
 f.host.screenshot=async(_tab,clip)=>{
  directShots.push(clip);
  const pageScale=f.host.scales.get('t')??1;
  const w=Math.round(clip.width*pageScale*(clip.scale??1)),h=Math.round(clip.height*pageScale*(clip.scale??1));
  return {data_base64:encodePng(w,h,Buffer.alloc(w*h*4)).toString('base64'),protected_regions:[]};
 };
 const directConn={
  subscribe:()=>()=>{},
  async send(method,params){
   if(method==='Page.getLayoutMetrics')return {cssVisualViewport:{pageX:0,pageY:0,scale:1}};
   if(method==='Runtime.evaluate'&&params.expression.includes('installDirectVideoController'))return {result:{value:{ok:true,tag:'video',acceleration:'prefer-hardware'}}};
   return {};
  }
 };
 const origResolve=f.host.mirror.v2.regions.resolve;
 f.host.mirror.v2.regions.resolve=async(...args)=>{
  const lease=await origResolve(...args);
  return {...lease,rect:{x:16,y:68,width:818,height:460},element_offset:{x:0,y:0},directElement:()=>({connection:directConn,sessionId:'s-dv-sub',executionContextId:102,worldRef:'__world',regionId:'n1'})};
 };
 const sub=await subscribeScreencastRegion(f.host,f.command,'terminal:a',undefined,{Screencast:ScreencastRegionCapture});
 const stream=f.host.displays.get(sub.subscription_id);
 try{
  // Fractional 0.25 px translation previously shrank Math.floor(834.25)-Math.ceil(16.25) from 818 to 816 and retired!
  assert.equal(await stream.moveRegionCrop({box:[16.25,68.4,818,460],rect:{x:16.25,y:68.4,width:818,height:460},composited:false}),true,'fractional sub-pixel shift on DirectVideoCapture must update in place');
  // Sub-pixel upward DPR rounding (<= 1 px, >= negotiated size) must also update in place.
  assert.equal(await stream.moveRegionCrop({box:[16.25,68.4,818.5,460.5],rect:{x:16.25,y:68.4,width:818.5,height:460.5},composited:false}),true,'sub-pixel DPR rounding >= negotiated size must update in place');
  // Real vertical move with fractional phase must update in place while keeping exactCapture strictly inside nr at exact negotiated size.
  assert.equal(await stream.moveRegionCrop({box:[16.2,140.3,818,460],rect:{x:16.2,y:140.3,width:818,height:460},composited:false}),true,'real move with fractional phase must update in place');
  const exact=await stream.regionSource.exactCapture();
  assert.equal(directShots.length,1);
  assert.deepEqual({x:directShots[0].x,y:directShots[0].y,width:directShots[0].width,height:directShots[0].height},{x:16.2,y:140.3,width:818,height:460});
  assert.equal(exact.width,818*sub.device_scale_factor,'exact still width must match negotiated css_width * device_scale_factor');
  assert.equal(exact.height,460*sub.device_scale_factor,'exact still height must match negotiated css_height * device_scale_factor');
  // Deliver a live motion keyframe, then the settled exact still after fractional move, and verify DisplayPresenter.validate() accepts both.
  const presenter=Object.assign(Object.create(BrowserDisplayPresenter.prototype),{binding:{...sub,tab_id:'t'}});
  const motionFrame=await stream.frame({data_base64:'AAAA',width:818,height:460,motion:true,document_id:'doc',generation:2,crop:{preencoded:true,key:true,acceleration:'prefer-hardware'}},'doc',0,async()=>true);
  assert.ok(motionFrame,'DisplayStream.frame must emit live motion frame');
  assert.equal(presenter.validate(motionFrame,0),true,'DisplayPresenter.validate must accept live motion frame');
  const exactFrame=await stream.frame({...exact,motion:false,settled_verified:true,document_id:'doc',generation:2},'doc',motionFrame.sequence,async()=>true);
  assert.ok(exactFrame,'DisplayStream.frame must emit settled exact still after fractional move');
  assert.equal(presenter.validate(exactFrame,motionFrame.sequence),true,'DisplayPresenter.validate must accept exact still after fractional move');
  // Sub-pixel shrink below negotiated dimensions, real > 1 px resize, or clipping must return false so viewer rebinds.
  assert.equal(await stream.moveRegionCrop({box:[16.25,68.4,817.6,459.8],rect:{x:16.25,y:68.4,width:817.6,height:459.8},composited:false}),false,'shrink below negotiated width must rebind instead of emitting mismatched exact still');
  assert.equal(await stream.moveRegionCrop({box:[16,68,640,360],rect:{x:16,y:68,width:640,height:360},composited:false}),false,'real resize > 1 px must rebind');
  assert.equal(await stream.moveRegionCrop({box:[16,-40,818,460],rect:{x:16,y:0,width:818,height:420},composited:false}),false,'clipped video must retire direct capture');
 }finally{await stream.close();}
});

test('row 1218 fix 7: subscribeRegion on excluded/duplicate tiles logs region_subscribe_excluded (not navigation_race region_retired) and headless tab_display logs tab_display_no_desktop while keeping wire region_video_no_display', async () => {
 const {hostErrorLabel,hostFailureMessage}=await import('./kernel-browser-error-label.mjs');
 const {KernelBrowserHost}=await import('./kernel-browser-host.mjs');
 for (const makeErr of [
  ()=>{const e=new Error('MP-11: region_target');e.mirrorReason='region_target';e.resolveExcluded=true;return e;},
  ()=>{const e=new Error('MP-11: region_duplicate');e.mirrorReason='region_duplicate';return e;},
 ]) {
  const f=fixture();delete f.host.chromium.display;f.host.chromeWindows={current:()=>null};
  f.host.screencastFor=async()=>{throw Error('excluded region must not open screencast');};
  f.host.mirror.v2.regions.resolve=async()=>{throw makeErr();};
  let caught=null;
  try{await subscribeRegion(f.host,f.command,'terminal:a');}catch(e){caught=e;}
  assert.equal(caught?.code,'user_domain_stale_reference','excluded/duplicate must keep user_domain_stale_reference wire code');
  assert.equal(hostErrorLabel(caught),'region_subscribe_excluded','excluded/duplicate must log region_subscribe_excluded, not navigation_race region_retired');
 }
 // Headless display_subscribe with tab_display:true still returns region_video_no_display on the wire
 // (so Cloud page-navigation.ts disables Tab preview once) while recording tab_display_no_desktop in timing logs.
 const marks=[];
 const host=new KernelBrowserHost('/tmp/unused-fix7-host',{chromium:{desktop:null}});
 host.timing=(label)=>marks.push(label);
 host.isBrowserLive=()=>true;
 host.browser={};
 const reply=await host.handle({id:1,method:'host.browser',params:{op:'display_subscribe',tab_id:'t',generation:1,tab_display:true,codecs:['png','avc1.420033'],bitrate:2_000_000,device_scale_factor:2,observed_by:'terminal:a'}});
 assert.equal(reply.ok,false);
 assert.match(reply.error?.message??'',/\bregion_video_no_display\b/,'wire error reply must still carry region_video_no_display');
 assert.ok(marks.includes('tab_display_no_desktop'),`expected tab_display_no_desktop timing mark, got: ${marks.join(', ')}`);
 assert.equal(marks.some(m=>m.includes('host_error')),false,`headless tab_display capability probe must not log host_error, got: ${marks.join(', ')}`);
});

test('row 1218 fix 7 v3: display_subscribe logs display_subscribe_region vs display_subscribe_whole_page in timing marks', async () => {
 const {KernelBrowserHost}=await import('./kernel-browser-host.mjs');
 const f=fixture();
 const regionMarks=[];
 f.host.timing=m=>regionMarks.push(m);
 const sub=await subscribeRegion(f.host,f.command,'terminal:a',undefined,{Capture:f.Capture});
 try{
  assert.ok(sub.subscription_id);
  assert.ok(regionMarks.includes('display_subscribe_region'),`expected display_subscribe_region mark, got: ${regionMarks.join(', ')}`);
 }finally{
  await f.host.displays.get(sub.subscription_id)?.close?.();
 }

 const wholeMarks=[];
 const host=new KernelBrowserHost('/tmp/unused-fix7v3-host',{chromium:{desktop:null}});
 host.timing=m=>wholeMarks.push(m);
 host.isBrowserLive=()=>true;
 host.browser={};
 host.generation=1;
 host.tabs.set('t',{tab_id:'t',target_id:'target-1',document_id:'doc-1'});
 host.target=async()=>host.tabs.get('t');
 host.viewport=()=>({width:910,height:460,device_scale_factor:2});
 host.pageSize=()=>({width:910,height:460});
 const reply=await host.handle({id:2,method:'host.browser',params:{op:'display_subscribe',tab_id:'t',generation:1,codecs:['png','avc1.420033'],bitrate:2_000_000,device_scale_factor:2,observed_by:'terminal:a'}});
 try{
  assert.equal(reply.ok,true,`whole-page display_subscribe should succeed: ${JSON.stringify(reply)}`);
  assert.ok(wholeMarks.includes('display_subscribe_whole_page'),`expected display_subscribe_whole_page mark, got: ${wholeMarks.join(', ')}`);
 }finally{
  if(reply.result?.subscription_id)await host.displays.get(reply.result.subscription_id)?.close?.();
 }
});

test('row 1218 fix 7 v3: DisplayStream falls back to lossless frame on BrowserEncoder {busy:true} instead of retiring the display, then forces a fresh keyframe', async () => {
 const {DisplayStream}=await import('./kernel-browser-display.mjs');
 const {encodePng}=await import('./kernel-browser-pixels.mjs');
 const marks = [];
 const resets = [];
 let calls = 0;
 const encoder = {
  async encode(_image, _bitrate, reset) {
   calls++;
   resets.push(Boolean(reset));
   if (calls === 2) throw Object.assign(Error('MD-DISPLAY: browser encoder busy'), { busy: true });
   return { key: Boolean(reset), data_base64: Buffer.from(`f${calls}`).toString('base64') };
  },
  handedOff() {},
  retire() {},
  async close() {},
 };
 const stream = new DisplayStream(
  { whole_page: true, subscription_id: 's-busy', tab_id: 't', generation: 1, codec: 'avc1.420033', bitrate: 4_000_000, device_scale_factor: 1, css_width: 32, css_height: 24, dependencies: true, stripes: false },
  { encoder, timing: m => marks.push(m), wait: async () => {} },
 );
 try {
  const makeSource = (n, r, extra = {}) => {
   const pixels = Buffer.alloc(32 * 24 * 4);
   for (let i = 0; i < pixels.length; i += 4) { pixels[i] = r; pixels[i + 3] = 255; }
   return { generation: 1, document_id: 'd', width: 32, height: 24, motion: false, serial: n, pixels, data_base64: encodePng(32, 24, pixels), ...extra };
  };
  const f1 = await stream.frame(makeSource(1, 10), 'd', 0);
  assert.equal(f1.kind, 'video');
  assert.equal(f1.key, true);
  // Frame 2 hits transient BrowserEncoder busy/retry on a PNG capture: must survive without throwing and emit a lossless frame.
  const f2 = await stream.frame(makeSource(2, 120), 'd', 1);
  assert.equal(f2.kind, 'png', 'busy encoder must fall back to lossless png instead of crashing display');
  assert.ok(f2.data_base64 && f2.data_base64.length > 0, 'lossless fallback must carry valid png bytes');
  assert.ok(marks.includes('display_key busy'), `expected display_key busy mark, got: ${marks.join(', ')}`);
  // Frame 3 must force a fresh independent keyframe after the lossless fallback.
  const f3 = await stream.frame(makeSource(3, 240), 'd', 2);
  assert.equal(f3.kind, 'video');
  assert.equal(f3.key, true);
  assert.deepEqual(resets, [true, false, true]);
  // A motion frame hitting {busy:true} must drop cleanly (return null) rather than emitting JPEG bytes as png or crashing.
  calls = 1; // next call is calls===2 -> busy
  const f4 = await stream.frame(makeSource(4, 180, { motion: true, data_base64: '/9j/fakejpeg' }), 'd', 3);
  assert.equal(f4, null, 'busy encoder on motion frame must drop cleanly without crashing display');
 } finally {
  await stream.close();
 }
});

test('tryDirectVideoRegion captures full <video> element box so viewport clipping during scroll keeps stream alive without geometry_size retirement', async () => {
 const { tryDirectVideoRegion } = await import('./kernel-browser-screencast-region.mjs');
 const connection = {
  isOpen: () => true,
  subscribe: () => () => {},
  send: async (method, params) => {
   if (method === 'Runtime.addBinding') return {};
   if (method === 'Runtime.evaluate' && params?.expression?.includes('installDirectVideoController')) {
    return { result: { value: { ok: true, tag: 'video', acceleration: 'prefer-software' } } };
   }
   return { result: { value: true } };
  },
 };
 let alive = true, closed = false, attached = null;
 const lease = {
  binding_id: 'b-direct-full', tab_id: 't1', document_id: 'D1', sequence: 5, device_scale_factor: 1,
  rect: { x: 0, y: 0, width: 640, height: 300 },
  element_offset: { x: 0, y: 100 },
  isAlive: () => alive,
  isCurrent: async () => alive,
  publishCurrent: async () => alive,
  publishBeside: async () => alive,
  directElement: () => ({
   connection, sessionId: 's1', executionContextId: 1, uniqueContextId: null, worldRef: 'obs',
   regionId: 'n1', clipped: true, elementWidth: 640, elementHeight: 400,
  }),
  attachDisplay: d => { attached = d; },
  close: async () => { alive = false; closed = true; },
 };
 const host = {
  generation: 1,
  protection: { unknown: false, display_masked: false, targets: [] },
  displays: new Map(),
  scales: new Map([['t1', 1]]),
  displayTarget: async () => ({ tab_id: 't1', target_id: 'T1', document_id: 'D1' }),
  armDisplayExpiry: () => {},
  timing: () => {},
  mirror: { v2: { regions: { resolve: async () => lease } } },
 };
 const command = {
  tab_id: 't1', generation: 1, codecs: ['png', 'avc1.420033'], bitrate: 2_000_000, device_scale_factor: 1,
  target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'D1', sequence: 5, region_id: 'n1' },
 };
 const res = await tryDirectVideoRegion(host, command, 'owner', new AbortController().signal);
 assert.ok(res, 'eligible top-level <video> must subscribe via tryDirectVideoRegion');
 try {
  assert.equal(res.css_width, 640, 'full-element DirectVideoCapture uses full element width');
  assert.equal(res.css_height, 400, 'full-element DirectVideoCapture uses full element height even when viewport-clipped at open');
  assert.deepEqual(res.region_offset, { x: 0, y: 0 }, 'full-element DirectVideoCapture uses zero region_offset');
  assert.equal(attached.isFullElementDirect, true);

  // Scrolling further off the top (visible height shrinks 300 -> 180) must move in-place without retiring.
  assert.equal(await attached.moveRegionCrop({ box: [0, -220, 640, 400], rect: { x: 0, y: 0, width: 640, height: 180 }, composited: false }), true);
  let invalidations = 0;
  attached.refiner = { invalidate: () => { invalidations++; }, close: () => {} };
  const revBeforeUnclip = attached.regionCropRevision();
  // Scrolling back fully into view (visible height grows 180 -> 400) must bump cropRevision & invalidate refiner.
  assert.equal(await attached.moveRegionCrop({ box: [0, 80, 640, 400], rect: { x: 0, y: 80, width: 640, height: 400 }, composited: false }), true);
  assert.ok(attached.regionCropRevision() > revBeforeUnclip, 'clipped -> unclipped transition must bump cropRevision');
  assert.ok(invalidations >= 1, 'clipped -> unclipped transition must invalidate refiner');
  // Transitioning unclipped -> clipped must ALSO bump cropRevision & invalidate refiner.
  const revBeforeReclip = attached.regionCropRevision();
  const invBeforeReclip = invalidations;
  assert.equal(attached.syncFullElementBox({ box: [0, -40, 640, 400], rect: { x: 0, y: 0, width: 640, height: 360 }, composited: false }), true);
  assert.ok(attached.regionCropRevision() > revBeforeReclip, 'unclipped -> clipped transition must bump cropRevision');
  assert.ok(invalidations > invBeforeReclip, 'unclipped -> clipped transition must invalidate refiner');
  // Clipped exact capture must fail closed with busy:true.
  await assert.rejects(() => attached.regionSource.exactCapture(), err => err?.busy === true);
  // Actual element resize (640x400 -> 320x200) or composited transition must still return false so lease retires.
  assert.equal(await attached.moveRegionCrop({ box: [0, 80, 320, 200], rect: { x: 0, y: 80, width: 320, height: 200 }, composited: false }), false);
  assert.equal(await attached.moveRegionCrop({ box: [0, 80, 640, 400], rect: { x: 0, y: 80, width: 640, height: 400 }, composited: true }), false);
 } finally {
  await attached.close();
  assert.equal(closed, true);
 }
});

test('fullElementDirect resolveInput maps element-relative coordinates against clipped rect without double-offsetting and rejects clipped margins', async () => {
 const { Mirror2Regions } = await import('./kernel-browser-mirror2-regions.mjs');
 const seenActions = [];
 let currentBox = { id: 'n1', box: [0, -100, 640, 400], clip: [0, 0, 640, 300], distorted: false };
 const host = {
  generation: 1,
  protection: { key: 'p', values: [] },
  displays: new Map(),
  scales: new Map([['t1', 1]]),
  removeDisplay: async () => {},
  pageSize: () => ({ width: 1280, height: 800 }),
  tabs: new Map([['t1', { tab_id: 't1', target_id: 'T1', document_id: 'D1' }]]),
 };
 const stream = {
  id: 'm1', wire: 2, tab_id: 't1', document_id: 'D1', scope: 'owner', audience: 'owner', generation: 1,
  issued: 5, resetAt: 1, density: 1, policy: host.protection, chain: Promise.resolve(),
  attrSequence: new Map(), introduced: new Map([['n1', 1]]), identity: new Map([['n1', 1]]),
  regionRecords: new Map([['n1', { id: 'n1', kind: 'tile', tag: 'video', parent: null }]]),
  world: { connection: { isOpen: () => true }, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T1', loaderId: 'D1' } },
 };
 const mirror = {
  host,
  wake: () => {},
  service: { require: () => stream },
  regionBoxes: async () => [currentBox],
  resolveInput: async (_s, _t, req) => { seenActions.push(req.action); return { input: req.action, guard: async () => {} }; },
 };
 const regions = new Mirror2Regions(mirror);
 const lease = await regions.resolve({ mirror_subscription_id: 'm1', document_id: 'D1', sequence: 5, region_id: 'n1', generation: 1 }, 'owner');
 const display = {
  subscription_id: 'd-full-input', tab_id: 't1', observed_by: 'owner', isFullElementDirect: true,
  syncFullElementBox: () => true, moveRegionCrop: async () => true, endLease: () => {},
 };
 lease.attachDisplay(display);
 try {
  // Click inside clipped-off top margin (element y=50 < clip offset 100) must be refused.
  await assert.rejects(() => lease.resolveInput({ kind: 'click', x: 100, y: 50, sequence: 5 }, 'owner'), err => err?.mirrorReason === 'region_input');
  // Click in visible bottom portion (element y=350 -> clipped rect ry=250 < 300) must succeed and forward exact element-relative y=350 (no double-offset to 450).
  await lease.resolveInput({ kind: 'click', x: 320, y: 350, sequence: 5 }, 'owner');
  assert.deepEqual(seenActions.at(-1), { kind: 'click', node_id: 'n1', x: 320, y: 350 });
 } finally {
  await lease.close();
 }
});

test('tryDirectVideoRegion caches tainted_or_unreadable per (document_id, region_id, attrSeq) to skip redundant resolve/evaluate on re-subscribe', async () => {
 const { tryDirectVideoRegion } = await import('./kernel-browser-screencast-region.mjs');
 let resolveCalls = 0, evalCalls = 0;
 const attrSequence = new Map([['n1', 1]]);
 const conn = {
  subscribe: () => () => {},
  send: async (method) => {
   if (method === 'Runtime.evaluate') { evalCalls++; return { result: { value: { ok: false, reason: 'tainted_or_unreadable' } } }; }
   return {};
  },
 };
 const host = {
  generation: 1,
  protection: { unknown: false, targets: new Map() },
  displays: new Map(),
  displayTarget: async () => ({ tab_id: 't1', document_id: 'D1', target_id: 'tg1' }),
  mirror: {
   v2: {
    regions: {
     mirror: { service: { require: () => ({ attrSequence }) } },
     resolve: async () => {
      resolveCalls++;
      return {
       tab_id: 't1', document_id: 'D1', sequence: 1, binding_id: `b-${resolveCalls}`,
       device_scale_factor: 1, rect: { x: 0, y: 0, width: 640, height: 360 },
       element_offset: { x: 0, y: 0 },
       isCurrent: async () => true, close: async () => {},
       directElement: () => ({ connection: conn, sessionId: 's1', executionContextId: 9, uniqueContextId: 'u9', worldRef: '__w', regionId: 'n1', clipped: false, elementWidth: 640, elementHeight: 360 }),
      };
     },
    },
   },
  },
 };
 const cmd = { tab_id: 't1', codecs: ['avc1.420033'], bitrate: 2_000_000, target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'D1', sequence: 1, region_id: 'n1' } };
 // First attempt resolves and probes; declines with tainted_or_unreadable and caches.
 assert.equal(await tryDirectVideoRegion(host, cmd, 'owner'), null);
 assert.equal(resolveCalls, 1);
 const evalAfterFirst = evalCalls;
 assert.ok(evalAfterFirst >= 1);
 // Second attempt with same attrSeq skips resolve + evaluate immediately.
 assert.equal(await tryDirectVideoRegion(host, cmd, 'owner'), null);
 assert.equal(resolveCalls, 1, 'cached tainted video must skip resolve on re-subscribe');
 assert.equal(evalCalls, evalAfterFirst, 'cached tainted video must skip Runtime.evaluate on re-subscribe');
 // Attribute mutation (e.g. src swap) invalidates cache and retries.
 attrSequence.set('n1', 2);
 assert.equal(await tryDirectVideoRegion(host, cmd, 'owner'), null);
 assert.equal(resolveCalls, 2, 'attrSequence bump must invalidate tainted cache');
 assert.ok(evalCalls > evalAfterFirst, 'attrSequence bump must re-probe Runtime.evaluate');
});
