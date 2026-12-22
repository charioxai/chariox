// MP-08/MP-10/MP-11: supplementary packet-order regressions, not live acceptance.
import test from 'node:test';
import assert from 'node:assert/strict';
import {setTimeout as delay} from 'node:timers/promises';
import {Mirror2, mirrorResourceType, transcodableImageType} from './kernel-browser-mirror2.mjs';
const pageSize=()=>({width:1280,height:800});

function page(fontRequirements) {
 const policy={targets:[]},tab={tab_id:'t',target_id:'T',document_id:'D'};
 const connection={isOpen:()=>true},world={connection,sessionId:'S',frame:{loaderId:'D'},ref:'m'};
 const stream={fontRequirements,tab_id:'t',world,issued:0,document_id:'D',policy,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:'',hurry:0};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,assertWebTab(){},require:()=>stream,streams:new Map([['s',stream]])});
 mirror.world=async()=>world;
 const state={ops:[],changed:[],resources:[],sheets:[],scroll:[0,0],focused:null,selection:null,fragment:null,opaque:false,pressed:0,snapshot_complete:true,loaded:1};
 const nodes=[{id:'n1',parent:null,kind:'document'},{id:'n2',parent:'n1',kind:'element',tag:'html'},{id:'n3',parent:'n2',kind:'element',tag:'body'},{id:'n4',parent:'n3',kind:'text',text:'New Tab'}];
 mirror.evaluate=async(_world,expression)=>expression.endsWith('customHosts()')?false:expression.endsWith('snapshot()')?{...state,nodes,root:'n1',resources:[{key:'r1',url:'https://public.example/font.woff2',kind:'font'}],ops:[{op:'fonts',id:'n1',required:['a'.repeat(64)]}]}:state;
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_stream,source)=>source};
 mirror.sheetOps=async()=>[];mirror.tiles=async()=>[];mirror.encode=async(_stream,packet)=>packet;
 return {mirror,stream,host,state,command:{subscription_id:'s',generation:1,after_sequence:0}};
}

test('MP-08/MP-10/MP-11 opted-in first DOM does not wait for font bytes; the next quiet credit carries them',async()=>{
 const {mirror,stream,command}=page(true),calls=[],font={key:'r1',resource_id:'b'.repeat(64),mime_type:'font/woff2',data_base64:'AAAA'};
 const gate=Promise.withResolvers();mirror.materialize=async(_world,_stream,kind)=>{calls.push(kind);await gate.promise;return [font]};
 const pending=mirror.packet(stream,command,'scope');
 try {
  const first=await Promise.race([pending,delay(150).then(()=>null)]);
  assert(first,'loaded font bytes must not hold a usable first DOM packet');
  assert.equal(first.reset,true);assert(first.nodes.length>0);assert.equal(first.resources,undefined);
  assert.deepEqual(calls,[]);assert.deepEqual(first.ops,[{op:'fonts',id:'n1',required:['a'.repeat(64)]}],'the positive native-font requirement still fences handover');
  gate.resolve();
  const next=await mirror.packet(stream,{...command,after_sequence:1},'scope',undefined,Date.now());
  assert.equal(next.sequence,2);assert.deepEqual(next.resources,[font]);assert.deepEqual(calls,[null]);
 }finally{gate.resolve();await pending.catch(()=>{});}
});

for(const typing of [false,true])test(`MP-08/MP-10/MP-11 a continuing DOM stream does not starve the opted-in viewer of font bytes${typing?' during input':''}`,async()=>{
 const {mirror,stream,state,command}=page(true),calls=[],font={key:'r1',resource_id:'b'.repeat(64),mime_type:'font/woff2',data_base64:'AAAA'};
 mirror.materialize=async(_world,_stream,kind)=>{calls.push(kind);return [font]};
 const first=await mirror.packet(stream,command,'scope');
 assert.equal(first.reset,true);assert.equal(first.resources,undefined);
 // The rest of a huge document keeps every later credit non-empty: its fonts still travel with the DOM chunks.
 state.ops=[{op:'text',id:'n4',text:'more'}];state.changed=['n4'];
 if(typing)stream.inputAt=Date.now();
 const next=await mirror.packet(stream,{...command,after_sequence:1},'scope',undefined,Date.now());
 assert.equal(next.sequence,2);assert.deepEqual(next.ops.map(op=>op.op),['text']);assert.deepEqual(next.resources,[font]);
 // P9: without recent input every due resource rides the DOM packet; an input's echo carries only the fonts.
 assert.deepEqual(calls,[typing?'font':null]);
});

test('MP-08/MP-10/MP-11 a legacy viewer still receives first-packet fonts',async()=>{
 const {mirror,stream,command}=page(false),font={key:'r1',mime_type:'font/woff2',data_base64:'AAAA'};
 mirror.materialize=async(_world,_stream,kind)=>{assert.equal(kind,'font');return [font]};
 const first=await mirror.packet(stream,command,'scope');assert.deepEqual(first.resources,[font]);
});

for(const slot of [0,1])test(`MP-08/MP-10/MP-11 pending fonts precede a near image in resource slot ${slot}`,async()=>{
 const mirror=new Mirror2({host:{}}),font={key:'r2',kind:'font',state:'ok',resource:{key:'r2',mime_type:'font/woff2',data_base64:'BBBBBBBB'}},image={key:'r1',kind:'image',state:'ok',resource:{key:'r1',mime_type:'image/png',data_base64:'AAAAAAAA'}};
 const world={ref:'m'},stream={issued:1,movedAt:0,loadedCount:2,resources:new Map([['r1',image],['r2',font]])};
 mirror.evaluate=async(_world,expression)=>expression.includes('nearImages')?{near:[['r1',10,10]],all:['r1']}:[];
 const out=await mirror.materializeWorld(world,[image,font],slot,8,stream);
 assert.deepEqual(out.map(resource=>resource.key),['r2'],'font readiness cannot queue behind image bytes');
});

test('MP-08/MP-10/MP-11 a child document font precedes the main document image budget',async()=>{
 const mirror=new Mirror2({host:{}}),image={key:'r1',kind:'image',state:'ok',resource:{key:'r1',mime_type:'image/png',data_base64:'AAAAAAAA'}},font={key:'r1000002',slot:1,kind:'font',state:'ok',resource:{key:'r1000002',mime_type:'font/woff2',data_base64:'BBBBBBBB'}};
 const main={ref:'main'},child={ref:'child'},stream={issued:1,movedAt:0,resources:new Map([['r1',image],['r1000002',font]]),frameSlots:new Map([[1,{child}]])};
 mirror.packetBytes=()=>8;mirror.evaluate=async(_world,expression)=>expression.includes('nearImages')?{near:[['r1',10,10]],all:['r1']}:expression.includes('loadedCount')?1:[];
 assert.deepEqual((await mirror.materialize(main,stream,null,1)).map(resource=>resource.key),['r1000002']);
});

test('MP-08/MP-10/MP-11 a completed font response needs no busy-renderer image or load query',async()=>{
 const body=Buffer.alloc(48);body.write('wOF2');
 const mirror=new Mirror2({host:{browser:{responseBodies:{read:async()=>body}}}}),entry={key:'r1',kind:'font',url:'https://public.example/font.woff2',state:'new'};
 mirror.evaluate=async()=>{throw Error('the busy renderer must not hold completed font bytes')};
 const out=await mirror.materializeWorld({ref:'m'},[entry],0,256*1024,{issued:1,movedAt:0,resources:new Map([['r1',entry]])});
 assert.equal(out[0].mime_type,'font/woff2');
});

for(const retirement of ['browser','connection','session'])test(`MP-08/MP-10/MP-11 deferred font bytes refuse ${retirement} retirement with the same loader`,async()=>{
 const {mirror,stream,host,command}=page(true);
 await mirror.packet(stream,command,'scope');
 const started=Promise.withResolvers(),release=Promise.withResolvers();
 mirror.materialize=async()=>{started.resolve();await release.promise;return [{key:'r1',mime_type:'font/woff2',data_base64:'AAAA'}]};
 const pending=mirror.packet(stream,{...command,after_sequence:1},'scope',undefined,Date.now());
 await started.promise;
 if(retirement==='browser')host.browser={...host.browser};
 if(retirement==='connection')host.browser.connection={};
 if(retirement==='session')host.browser.sessionsByTarget.set('T','replacement');
 release.resolve();
 await assert.rejects(pending,error=>error.code==='stale_document_reference');
 assert.equal(stream.issued,1,'a retired owner cannot publish the deferred resource packet');
});

test('MP-08/MP-10 a font-only credit does not consume the image retry that a new load count earned',async()=>{
 const mirror=new Mirror2({host:{}}),image={key:'r1',kind:'image',state:'waiting',tries:0},font={key:'r2',kind:'font',state:'new',tries:0};
 const stream={issued:1,movedAt:0,frameSlots:new Map(),resources:new Map([['r1',image]])},due=[];
 mirror.packetBytes=()=>64;mirror.evaluate=async()=>0;
 // The real materializeWorld stamps each entry it attempts with the load count (the budget-filled case has its own test).
 mirror.materializeWorld=async(_world,entries,_slot,_budget,owner)=>{due.push(entries.map(entry=>entry.key));for(const entry of entries)entry.triedAt=owner.loadedCount;return []};
 await mirror.materialize({ref:'m'},stream,null,4);
 stream.resources.set('r2',font);
 await mirror.materialize({ref:'m'},stream,'font',5);
 due.length=0;
 await mirror.materialize({ref:'m'},stream,null,5);
 assert.deepEqual(due.flat().filter(key=>key==='r1'),['r1'],'the waiting image is retried once its load count changed');
 due.length=0;
 await mirror.materialize({ref:'m'},stream,null,5);
 assert.deepEqual(due.flat().filter(key=>key==='r1'),[],'and only once per count');
});

test('MP-08/MP-10/MP-11 in-process child frame resources materialize when child loaderId differs from top-level document_id',async()=>{
 const png=Buffer.concat([Buffer.from([0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a]),Buffer.alloc(16)]);
 const font=Buffer.alloc(48);font.write('wOF2');
 const documentIdsByTarget=new Map([['T','MAIN-DOC']]);
 const host={tabs:new Map([['t',{tab_id:'t',target_id:'T',document_id:'MAIN-DOC'}]]),browser:{documentIdsByTarget,responseBodies:{read:async(_w,url)=>url.endsWith('.woff2')?font:png}}};
 const mirror=new Mirror2({host});
 const child={ref:'c',frame:{id:'F-CHILD',parentId:'F-MAIN',loaderId:'CHILD-DOC'},documentId:'CHILD-DOC'};
 const imgEntry={key:'r1000001',slot:1,kind:'image',url:'https://public.example/banner.png',state:'new',tries:0};
 const fontEntry={key:'r1000002',slot:1,kind:'font',url:'https://public.example/child.woff2',state:'new',tries:0};
 const stream={tab_id:'t',document_id:'MAIN-DOC',issued:1,movedAt:0,loadedCount:2,resources:new Map([[imgEntry.key,imgEntry],[fontEntry.key,fontEntry]]),frameSlots:new Map([[1,{slot:1,child,loaderId:'CHILD-DOC'}]])};
 const out=await mirror.materializeWorld(child,[imgEntry,fontEntry],1,256*1024,stream);
 assert.deepEqual(out.map(r=>r.key).sort(),['r1000001','r1000002'],'in-process child frame must materialize its image and font while top-level doc is unchanged');
 assert.equal(out.find(r=>r.key==='r1000001')?.mime_type,'image/png');
 assert.equal(out.find(r=>r.key==='r1000002')?.mime_type,'font/woff2');
});

test('MP-08/MP-10/MP-11 child frame materialization still aborts on top-level navigation, slot detach, or OOPIF navigation',async()=>{
 const png=Buffer.concat([Buffer.from([0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a]),Buffer.alloc(16)]);
 const documentIdsByTarget=new Map([['T','MAIN-DOC'],['OOPIF-1','OOPIF-DOC-1']]);
 const host={tabs:new Map([['t',{tab_id:'t',target_id:'T',document_id:'MAIN-DOC'}]]),browser:{documentIdsByTarget,responseBodies:{read:async()=>png}}};
 const mirror=new Mirror2({host});
 const makeEntry=key=>({key,slot:1,kind:'image',url:'https://public.example/a.png',state:'new',tries:0});
 // 1. Top-level tab navigated away -> abort
 const child1={ref:'c',frame:{id:'F-CHILD',loaderId:'CHILD-DOC'},documentId:'CHILD-DOC'};
 const s1={tab_id:'t',document_id:'MAIN-DOC',issued:1,movedAt:0,loadedCount:1,resources:new Map(),frameSlots:new Map([[1,{slot:1,child:child1}]])};
 documentIdsByTarget.set('T','MAIN-DOC-2');
 assert.deepEqual(await mirror.materializeWorld(child1,[makeEntry('r1000001')],1,256*1024,s1),[],'top-level navigation must abort child materialization');
 documentIdsByTarget.set('T','MAIN-DOC');
 // 2. Child slot detached/replaced -> abort
 const s2={tab_id:'t',document_id:'MAIN-DOC',issued:1,movedAt:0,loadedCount:1,resources:new Map(),frameSlots:new Map()};
 assert.deepEqual(await mirror.materializeWorld(child1,[makeEntry('r1000002')],1,256*1024,s2),[],'detached child slot must abort materialization');
 // 3. OOPIF child ok when unchanged, aborted when OOPIF target navigates
 const oopif={ref:'c',frame:{id:'OOPIF-1',oopif:true},documentId:'OOPIF-DOC-1'};
 const s3={tab_id:'t',document_id:'MAIN-DOC',issued:1,movedAt:0,loadedCount:1,resources:new Map(),frameSlots:new Map([[1,{slot:1,child:oopif}]])};
 assert.equal((await mirror.materializeWorld(oopif,[makeEntry('r1000003')],1,256*1024,s3)).length,1,'live OOPIF child materializes');
 documentIdsByTarget.set('OOPIF-1','OOPIF-DOC-2');
 assert.deepEqual(await mirror.materializeWorld(oopif,[makeEntry('r1000004')],1,256*1024,s3),[],'navigated OOPIF child must abort materialization');
});

test('MP-08/MP-10 JPEG XL images are detected and transcoded to WebP during materialization',async()=>{
 const jxlCodestream=Buffer.from([0xff,0x0a,0x78,0xef,0x01,0x0a,0x28,0x18]);
 const jxlContainer=Buffer.from([0x00,0x00,0x00,0x0c,0x4a,0x58,0x4c,0x20,0x0d,0x0a,0x87,0x0a,0x00,0x00]);
 const webpBytes=Buffer.concat([Buffer.from('RIFF'),Buffer.from([16,0,0,0]),Buffer.from('WEBPVP8 '),Buffer.alloc(16)]);
 assert.equal(mirrorResourceType(jxlCodestream,'image'),null,'raw JXL stays off the wire-safe MIME list');
 assert.equal(mirrorResourceType(jxlContainer,'image'),null,'raw JXL container stays off the wire-safe MIME list');
 assert.equal(transcodableImageType(jxlCodestream),'image/jxl','bare JXL codestream is recognized');
 assert.equal(transcodableImageType(jxlContainer),'image/jxl','ISOBMFF JXL container is recognized');
 assert.equal(transcodableImageType(Buffer.from('<html>not an image</html>')),null);

 for(const [label,raw] of [['codestream',jxlCodestream],['container',jxlContainer]]){
  const evals=[];
  const mirror=new Mirror2({host:{browser:{responseBodies:{read:async()=>raw}}}});
  mirror.evaluate=async(_world,expression)=>{
   evals.push(expression);
   if(expression.includes('.transcode('))return webpBytes.toString('base64');
   if(expression.includes('nearImages'))return {near:[['r1',98,98]],all:['r1']};
   return [];
  };
  const entry={key:'r1',kind:'image',url:`https://i.guim.co.uk/img/${label}.jpg`,state:'new',tries:0};
  const out=await mirror.materializeWorld({ref:'m'},[entry],0,256*1024,{issued:1,movedAt:0,loadedCount:1,resources:new Map([['r1',entry]])});
  assert.equal(out.length,1,`${label}: transcoded JXL image must materialize`);
  assert.equal(out[0].mime_type,'image/webp',`${label}: transcoded JXL travels as image/webp`);
  assert.equal(out[0].data_base64,webpBytes.toString('base64'));
  assert.ok(evals.some(expr=>expr.includes('m.transcode(')&&expr.includes('"image/jxl"')),`${label}: calls observer transcode with image/jxl`);
 }

 // Corrupt or non-image transcode output must be rejected after re-sniffing.
 const badMirror=new Mirror2({host:{browser:{responseBodies:{read:async()=>jxlCodestream}}}});
 badMirror.evaluate=async(_world,expression)=>expression.includes('.transcode(')?Buffer.from('<script>alert(1)</script>').toString('base64'):{near:[['r1',98,98]],all:['r1']};
 const badEntry={key:'r1',kind:'image',url:'https://i.guim.co.uk/img/bad.jpg',state:'new',tries:0};
 const badOut=await badMirror.materializeWorld({ref:'m'},[badEntry],0,256*1024,{issued:1,movedAt:0,loadedCount:1,resources:new Map([['r1',badEntry]])});
 assert.equal(badOut.length,0,'non-image transcode output must be refused');
 assert.equal(badEntry.state,'waiting');
});

test('MP-08/MP-10/MP-11 evicted uncacheable image falls back to observer imagePixels (including child frame slot rebasing) and rejects non-image output',async()=>{
 const webpBytes=Buffer.concat([Buffer.from('RIFF'),Buffer.from([16,0,0,0]),Buffer.from('WEBPVP8 '),Buffer.alloc(16)]);
 const evals=[];
 const world={ref:'m',frame:{id:'f1'},sessionId:'s1',connection:{send:async method=>{if(method==='Page.getResourceTree')return {frameTree:{frame:{id:'f1'},resources:[]}};throw Error('miss')}}};
 const mirror=new Mirror2({host:{browser:{responseBodies:{read:async()=>null}}}});
 mirror.cached=async()=>null;
 mirror.evaluate=async(_world,expression)=>{
  evals.push(expression);
  if(expression.includes('.loaded()'))return ['r42'];
  if(expression.includes('.imagePixels('))return webpBytes.toString('base64');
  if(expression.includes('nearImages'))return {near:[['r42',176,176]],all:['r42']};
  return [];
 };
 const entry={key:'r42',kind:'image',url:'https://developer.mozilla.org/pimg/ad.png',state:'new',tries:0};
 const out=await mirror.materializeWorld(world,[entry],0,256*1024,{issued:1,movedAt:0,loadedCount:1,resources:new Map([['r42',entry]])});
 assert.equal(out.length,1,'evicted same-origin image must materialize via imagePixels');
 assert.equal(out[0].mime_type,'image/webp');
 assert.equal(out[0].data_base64,webpBytes.toString('base64'));
 assert.ok(evals.some(expr=>expr.includes('m.imagePixels("r42","https://developer.mozilla.org/pimg/ad.png")')));

 // Child frame slot key rebasing (slot 2: r2000042 -> local key r42).
 const childEvals=[];
 mirror.evaluate=async(_world,expression)=>{
  childEvals.push(expression);
  if(expression.includes('.loaded()'))return ['r42'];
  if(expression.includes('.imagePixels('))return webpBytes.toString('base64');
  return [];
 };
 const childEntry={key:'r2000042',slot:2,kind:'image',url:'https://child.example/img.png',state:'new',tries:0};
 const childOut=await mirror.materializeWorld(world,[childEntry],2,256*1024,{issued:1,movedAt:0,loadedCount:1,resources:new Map([['r2000042',childEntry]])});
 assert.equal(childOut.length,1);
 assert.ok(childEvals.some(expr=>expr.includes('m.imagePixels("r42","https://child.example/img.png")')));

 // Corrupt or non-image fallback bytes must be refused after re-sniffing.
 mirror.evaluate=async(_world,expression)=>{
  if(expression.includes('.loaded()'))return ['r9'];
  if(expression.includes('.imagePixels('))return Buffer.from('<svg onload=alert(1)>').toString('base64');
  if(expression.includes('nearImages'))return {near:[['r9',64,64]],all:['r9']};
  return [];
 };
 const bad={key:'r9',kind:'image',url:'https://developer.mozilla.org/pimg/bad.png',state:'new',tries:0};
 const badOut=await mirror.materializeWorld(world,[bad],0,256*1024,{issued:1,movedAt:0,loadedCount:1,resources:new Map([['r9',bad]])});
 assert.equal(badOut.length,0,'non-image imagePixels output must be refused');
 assert.equal(bad.state,'waiting');
});
