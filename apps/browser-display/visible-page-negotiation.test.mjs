// MP-08/MP-10/MP-11:536 is the default-crop activation floor, not a519 region bump.
import test from 'node:test';import assert from 'node:assert/strict';
import {attachBrowserDisplay} from './presenter.mjs';
import {displayGeometryMatches,regionBindingCurrent} from './region-binding.mjs';
const result={source_kind:'region',binding_id:'r',document_id:'d',sequence:3,generation:2,subscription_id:'s',codec:'avc1.420033',bitrate:8000000,device_scale_factor:1,css_width:1264,css_height:712};
for(const version of [535,536])test(`MP-08/MP-10/MP-11 default crop floor${version}`,async()=>{
 const ops=[],document=Object.assign(new EventTarget(),{hidden:false});
 const canvas={ownerDocument:document,width:1,height:1,getContext:()=>({})};
 const transport={kernelProtocolVersion:version,displayEventEncoding:'CXD1',onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>{ops.push(command.op);return {KernelBrowser:{result:command.op==='display_subscribe'?result:{}}}}};
 const create=()=>attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:2},{codec:'avc1.420033',deviceScaleFactor:2});
 if(version===535){await assert.rejects(create(),/protocol536/);assert.deepEqual(ops,['display_subscribe','unsubscribe']);}
 else{const stream=await create();assert.equal(stream.binding.device_scale_factor,1);assert.equal(stream.binding.css_height,712);await stream.close();}
});
test('MP-11:536 default crop refuses malformed lease and unsubscribes',async()=>{
 const ops=[];const transport={kernelProtocolVersion:536,displayEventEncoding:'CXD1',onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>{ops.push(command.op);return {KernelBrowser:{result:{...result,binding_id:''}}}}};
 await assert.rejects(attachBrowserDisplay({},transport,{tab_id:'t',generation:2},{codec:'avc1.420033'}),/invalid region/);assert.deepEqual(ops,['display_subscribe','unsubscribe']);
});
for(const version of [636,720])test(`MP-08/MP-10 a Tab display is negotiated only at protocol 720 (kernel ${version})`,async()=>{
 const commands=[],document=Object.assign(new EventTarget(),{hidden:false});
 const canvas={ownerDocument:document,width:1,height:1,getContext:()=>({})};
 const transport={kernelProtocolVersion:version,displayEventEncoding:'CXD1',onEvent:()=>()=>{},subscribeDisplay:async()=>{},unsubscribeDisplay:async()=>{},
  request:async({KernelBrowser:{command}})=>{commands.push(command);return {KernelBrowser:{result:command.op==='display_subscribe'?{...result,...(command.tab_display?{tab_display:true}:{})}:command.op==='display_ack'?{push:'running'}:{}}}}};
 const stream=await attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:2},{codec:'avc1.420033',tabDisplay:true});
 try{
  const subscribe=commands.find(c=>c.op==='display_subscribe');
  assert.equal(subscribe.tab_display,version>=720?true:undefined);
  if(version>=720){await stream.park(true);assert.deepEqual(commands.at(-1),{op:'display_park',subscription_id:'s',generation:2,parked:true});}
  else await assert.rejects(stream.park(true),/not a Tab display/);
 }finally{await stream.close();}
});
// Row 1363: only a page region of a kernel that says it can put a film below the page has the request for one.
for(const [capabilities,kind] of [[['display_film_v1'],'region'],[['display_film_v1'],'page'],[[],'region']])test(`row 1363: a film below the page is offered only for a region of a kernel that can (${JSON.stringify(capabilities)}, ${kind})`,async()=>{
 const commands=[],document=Object.assign(new EventTarget(),{hidden:false});
 const canvas={ownerDocument:document,width:1,height:1,getContext:()=>({})};
 const target=kind==='region'?{kind,mirror_subscription_id:'m',document_id:'doc',sequence:1,region_id:'r'}:undefined;
 const region={...result,source_kind:'region',binding_id:'b',document_id:'doc',sequence:1,region_offset:{x:0,y:0}};
 const transport={kernelProtocolVersion:1067,kernelCapabilities:capabilities,displayEventEncoding:'CXD1',onEvent:()=>()=>{},subscribeDisplay:async()=>{},unsubscribeDisplay:async()=>{},
  request:async({KernelBrowser:{command}})=>{commands.push(command);return {KernelBrowser:{result:command.op==='display_subscribe'?(target?region:result):command.op==='display_film'?{film:Boolean(command.spot),pictures:3}:command.op==='display_ack'?{push:'running'}:{}}}}};
 const stream=await attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:2,...(target?{target}:{})},{codec:'avc1.420033',...(target?{target}:{})});
 try{
  if(!target||!capabilities.length){assert.equal(stream.film,undefined);return;}
  const spot={place:[0,1,2,3],view:[4,5]};
  assert.deepEqual(await stream.film(spot),{film:true,pictures:3});
  assert.deepEqual(commands.at(-1),{op:'display_film',subscription_id:'s',generation:2,spot});
  assert.deepEqual(await stream.film(),{film:false,pictures:3});
  assert.deepEqual(commands.at(-1),{op:'display_film',subscription_id:'s',generation:2});
 }finally{await stream.close();}
});
// Row 341: a DPR2 viewer's whole-page subscribe asks for stills at its own density only of a kernel that advertises them;
// its protocol number alone does not (another change can carry the same number).
for(const [capabilities,dpr,expected] of [[undefined,2,undefined],[[],2,undefined],[['viewer_density_stills_v1'],2,true],[['viewer_density_stills_v1'],1,undefined]])test(`row 341: viewer-density stills are asked for with capabilities ${JSON.stringify(capabilities)}, DPR${dpr}`,async()=>{
 const commands=[],document=Object.assign(new EventTarget(),{hidden:false});
 const canvas={ownerDocument:document,width:1,height:1,getContext:()=>({})};
 const transport={kernelProtocolVersion:1015,...(capabilities?{kernelCapabilities:capabilities}:{}),displayEventEncoding:'CXD1',onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>{commands.push(command);return {KernelBrowser:{result:command.op==='display_subscribe'?result:{}}}}};
 const stream=await attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:2},{codec:'avc1.420033',deviceScaleFactor:dpr});
 try{
  assert.equal(commands.find(c=>c.op==='display_subscribe').viewer_density_stills,expected);
  assert.equal(stream.binding.viewer_scale,expected?2:undefined);
 }finally{await stream.close();}
});
// Row 487: a default page crop asks to follow a resize in the same subscription only of a kernel that advertises it; a frame
// that names a later window epoch rebinds it (same binding, new size), and input names that epoch.
for(const [capabilities,expected] of [[undefined,undefined],[[],undefined],[['viewer_density_stills_v1'],undefined],[['display_resize_rebind_v1'],true]])test(`Row 487 resize_rebind is asked only of a kernel that advertises it (${JSON.stringify(capabilities)})`,async()=>{
 const commands=[],document=Object.assign(new EventTarget(),{hidden:false});
 const canvas={ownerDocument:document,width:1,height:1,getContext:()=>({})};
 const transport={kernelProtocolVersion:1015,...(capabilities?{kernelCapabilities:capabilities}:{}),displayEventEncoding:'CXD1',onEvent:()=>()=>{},
  request:async({KernelBrowser:{command}})=>{commands.push(command);return {KernelBrowser:{result:command.op==='display_subscribe'?{...result,...(command.resize_rebind?{resize_rebind:true}:{})}:{}}}}};
 const stream=await attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:2},{codec:'avc1.420033'});
 try{assert.equal(commands.find(c=>c.op==='display_subscribe').resize_rebind,expected);assert.equal(stream.binding.resize_rebind,expected);}
 finally{await stream.close();}
});
// Row 3241 (C1): a Retina (scale=2) region encodes motion at CSS size (motion=1); compare against the
// 2560x1600 encoded-picture bound (matching wholePageBindingCurrent) without raising the limit.
test('Row 3241 C1: admits 1290x768 region at scale 2 and still refuses pictures above 2560x1600',async()=>{
 const wide={...result,source_kind:'region',binding_id:'b-wide',document_id:'doc',sequence:1,device_scale_factor:2,css_width:1290,css_height:768,region_offset:{x:0,y:0}};
 assert.equal(regionBindingCurrent(wide),true,'1290x768 at scale 2 fits within 2560x1600 encoded bound');
 assert.equal(displayGeometryMatches(wide,{document_id:'doc',css_width:1290,css_height:768,device_scale_factor:2}),true);
 const ops=[],document=Object.assign(new EventTarget(),{hidden:false});
 const canvas={ownerDocument:document,width:1,height:1,getContext:()=>({})};
 const target={kind:'region',mirror_subscription_id:'m',document_id:'doc',sequence:1,region_id:'n1'};
 const transport={kernelProtocolVersion:1067,displayEventEncoding:'CXD1',onEvent:()=>()=>{},
  request:async({KernelBrowser:{command}})=>{ops.push(command.op);return {KernelBrowser:{result:command.op==='display_subscribe'?wide:{}}}}};
 const stream=await attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:2,target},{codec:'avc1.420033',deviceScaleFactor:2,target});
 try{assert.equal(stream.binding.css_width,1290);assert.equal(stream.binding.css_height,768);assert.equal(stream.binding.device_scale_factor,2);}
 finally{await stream.close();}
 assert.deepEqual(ops,['display_subscribe','unsubscribe']);

 for(const [css_width,css_height,scale] of [[2562,768,2],[1290,1602,2],[2562,768,1],[1290,1602,1]]){
  const oversized={...wide,css_width,css_height,device_scale_factor:scale};
  assert.equal(regionBindingCurrent(oversized),false,`${css_width}x${css_height} at scale ${scale} must remain refused`);
  const badOps=[];
  const badTransport={kernelProtocolVersion:1067,displayEventEncoding:'CXD1',onEvent:()=>()=>{},
   request:async({KernelBrowser:{command}})=>{badOps.push(command.op);return {KernelBrowser:{result:command.op==='display_subscribe'?oversized:{}}}}};
  await assert.rejects(
   attachBrowserDisplay(canvas,badTransport,{tab_id:'t',generation:2,target},{codec:'avc1.420033',deviceScaleFactor:scale,target}),
   /invalid region negotiation/,
   `oversized ${css_width}x${css_height} at scale ${scale} must be refused and unsubscribed`,
  );
  assert.deepEqual(badOps,['display_subscribe','unsubscribe']);
 }
});
