// MP-08/MP-10/MP-11: crops are admitted by the kernel, never by frame geometry.
import test from 'node:test';
import assert from 'node:assert/strict';
import {BrowserDisplayPresenter,attachBrowserDisplay} from './presenter.mjs';
const lease = {subscription_id:'s',tab_id:'t',generation:2,source_kind:'region',binding_id:'lease',
 document_id:'d',sequence:7,css_width:320,css_height:180,device_scale_factor:2};
const frame = {...lease,sequence:1,width:640,height:360};
const canvas=()=>({width:1,height:1,getContext:()=>({drawImage(){}})});
test('MP-08/MP-11 only kernel-negotiated region geometry admits a cropped frame',()=>{
 const presenter=new BrowserDisplayPresenter(canvas(),lease);
 try{
  assert.equal(presenter.validate(frame,0),true);
  for(const change of [{css_width:319,width:638},{css_height:179,height:358},{device_scale_factor:1,width:320,height:180},{document_id:'other'}])
   assert.throws(()=>presenter.validate({...frame,...change},0),/geometry\/binding/);
  const page=new BrowserDisplayPresenter(canvas(),{subscription_id:'s',tab_id:'t',generation:2});
  try{assert.throws(()=>page.validate(frame,0),/geometry\/binding/)}finally{page.close()}
 }finally{presenter.close()}
});
test('MP-08/MP-11 region input carries the resolved mirror epoch and opaque binding',()=>{
 const presenter=new BrowserDisplayPresenter(canvas(),lease);presenter.documentId='d';presenter.sequence=3;
 try{assert.deepEqual(presenter.input({kind:'click',x:10,y:20}),{op:'display_input',tab_id:'t',generation:2,document_id:'d',binding_id:'lease',sequence:7,input:{kind:'click',x:10,y:20}})}finally{presenter.close()}
});
test('MP-08/MP-11 malformed or unbound region negotiations fail before displaying pixels',()=>{
 for(const change of [{binding_id:''},{document_id:''},{sequence:0},{css_width:0},{css_height:801},{device_scale_factor:3}]){
  const presenter=new BrowserDisplayPresenter(canvas(),{...lease,...change});
  try{assert.throws(()=>presenter.validate(frame,0),/geometry\/binding/)}finally{presenter.close()}
 }
});
test('MP-08/MP-10 region subscriptions require protocol519 before sending a request',async()=>{
 let requests=0;
 await assert.rejects(attachBrowserDisplay(canvas(),{kernelProtocolVersion:517,displayEventEncoding:'CXD1',request:async()=>{requests++;throw Error('unexpected RPC')}},{tab_id:'t',generation:2},{target:{kind:'region',mirror_subscription_id:'m',document_id:'d',sequence:7,region_id:'n1'}}),/protocol519/);
 assert.equal(requests,0);
});
test('MP-08/MP-11 a region request cannot silently open a whole-page display',async()=>{
 const ops=[];
 const transport={kernelProtocolVersion:519,displayEventEncoding:'CXD1',onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>{
  ops.push(command);return {KernelBrowser:{result:command.op==='display_subscribe'?{subscription_id:'s',generation:2}: {unsubscribed:true}}};
 }};
 await assert.rejects(attachBrowserDisplay(canvas(),transport,{tab_id:'t',generation:2},{codec:'avc1.420033',target:{kind:'browser_chrome',window_generation:4}}),/region negotiation/);
 assert.deepEqual(ops.map(c=>c.op),['display_subscribe','unsubscribe']);
});
test('MP-08/MP-11 a two-device-pixel crop is valid at native DPR2',()=>{
 const binding={...lease,css_width:1,css_height:1};
 const presenter=new BrowserDisplayPresenter(canvas(),binding);
 try{assert.equal(presenter.validate({...binding,sequence:1,width:2,height:2},0),true)}finally{presenter.close()}
});
test('MP-08/MP-11 negotiated wide Chrome crops use the native physical-pixel bounds',()=>{
 const binding={...lease,css_width:1920,css_height:86,device_scale_factor:1};
 const presenter=new BrowserDisplayPresenter(canvas(),binding);
 try{assert.equal(presenter.validate({...binding,sequence:1,width:1920,height:86},0),true)}finally{presenter.close()}
});
test('MP-08/MP-10/MP-11 a Tab display binding admits the Tab\'s next document, never other geometry',()=>{
 const presenter=new BrowserDisplayPresenter(canvas(),{...lease,tab_display:true});
 try{
  assert.equal(presenter.validate({...frame,document_id:'next'},0),true);
  for(const change of [{css_width:319,width:638},{device_scale_factor:1,width:320,height:180}])
   assert.throws(()=>presenter.validate({...frame,document_id:'next',...change},0),/geometry\/binding/);
 }finally{presenter.close()}
});
// Row 341 (allocated 1015): a DPR2 viewer of a DPR1 page asked for stills at its own density; only those (PNG, same CSS
// size) are admitted at that density, never video, and never on a binding that did not ask.
test('row 341: a whole-page still at the viewer\'s density is admitted only as a PNG on a binding that asked for it',()=>{
 const page={...lease,device_scale_factor:1},still={...page,sequence:1,kind:'png',device_scale_factor:2,width:640,height:360};
 const presenter=new BrowserDisplayPresenter(canvas(),{...page,viewer_scale:2});
 try{
  assert.equal(presenter.validate(still,0),true);
  assert.throws(()=>presenter.validate({...still,kind:'video'},0),/geometry\/binding/,'video stays at the page density');
  assert.throws(()=>presenter.validate({...still,css_width:319,width:638},0),/geometry\/binding/,'same CSS size only');
 }finally{presenter.close()}
 const plain=new BrowserDisplayPresenter(canvas(),page);
 try{assert.throws(()=>plain.validate(still,0),/geometry\/binding/,'a binding that did not ask keeps one density')}finally{plain.close()}
});
test('Row 487: a resize_rebind frame rebinds the crop to a later window epoch at its new size, nothing else does',async()=>{
 const {reboundBinding,regionInputBinding}=await import('./region-binding.mjs');
 const binding={source_kind:'region',binding_id:'r',document_id:'d',sequence:3,device_scale_factor:1,css_width:1032,css_height:526,resize_rebind:true};
 const frame={binding_sequence:4,css_width:1672,css_height:846,device_scale_factor:1};
 const next=reboundBinding(binding,frame);
 assert.deepEqual([next.sequence,next.css_width,next.css_height,next.binding_id],[4,1672,846,'r']);
 assert.deepEqual(regionInputBinding(next),{binding_id:'r',sequence:4},'input names the new window epoch');
 assert.equal(reboundBinding({...binding,resize_rebind:undefined},frame),null,'a subscription that did not ask');
 assert.equal(reboundBinding(binding,{...frame,binding_sequence:3}),null,'not a later epoch');
 assert.equal(reboundBinding(binding,{...frame,device_scale_factor:2}),null,'another density');
 assert.equal(reboundBinding({...binding,viewer_scale:2},{...frame,device_scale_factor:2}),null,'video stays at the page density');
 assert.equal(reboundBinding({...binding,viewer_scale:2},{...frame,kind:'png',device_scale_factor:2})?.sequence,4,'a still at the viewer density it asked for (row 341)');
 assert.equal(reboundBinding(binding,{...frame,css_width:1671}),null,'an odd crop');
 assert.equal(reboundBinding(binding,{...frame,css_width:4000}),null,'over the region bound');
});
test('V5-C region subscriptions request resize_rebind when the kernel advertises display_resize_rebind_v1',async()=>{
 const sent=[];
 const binding={subscription_id:'s',tab_id:'t',generation:2,source_kind:'region',binding_id:'lease',document_id:'d',sequence:7,css_width:320,css_height:180,device_scale_factor:1,resize_rebind:true};
 const transport={kernelProtocolVersion:1015,displayEventEncoding:'CXD1',kernelCapabilities:['display_resize_rebind_v1'],onEvent:()=>()=>{},
  request:async({KernelBrowser:{command}})=>{sent.push(command);return {KernelBrowser:{result:command.op==='display_subscribe'?binding:{unsubscribed:true}}};}};
 const stream=await attachBrowserDisplay(canvas(),transport,{tab_id:'t',generation:2},{codec:'avc1.420033',target:{kind:'region',mirror_subscription_id:'m',document_id:'d',sequence:7,region_id:'n1'}});
 try{assert.equal(sent[0].resize_rebind,true);}finally{await stream.close();}
});

test('row 1100: negotiated whole-page headless geometry admits frames at that resized size and refuses mismatched or out-of-bounds sizes',async()=>{
 const resized={subscription_id:'s',tab_id:'t',generation:2,device_scale_factor:1,css_width:1366,css_height:768};
 const presenter=new BrowserDisplayPresenter(canvas(),resized);
 try{
  assert.equal(presenter.validate({...resized,document_id:'d',sequence:1,width:1366,height:768},0),true);
  for(const change of [{css_width:1280,css_height:800,width:1280,height:800},{css_width:1364,width:1364},{device_scale_factor:2,width:2732,height:1536}])
   assert.throws(()=>presenter.validate({...resized,document_id:'d',sequence:1,width:1366,height:768,...change},0),/geometry\/binding/);
 }finally{presenter.close()}
 for(const bad of [{css_width:1365,css_height:768,width:1365,height:768},{css_width:4000,css_height:768,width:4000,height:768},{css_width:320,css_height:180,width:320,height:180}]){
  const p=new BrowserDisplayPresenter(canvas(),{...resized,...bad});
  try{assert.throws(()=>p.validate({...resized,document_id:'d',sequence:1,...bad},0),/geometry\/binding/)}finally{p.close()}
 }
 const ops=[];
 const transport={kernelProtocolVersion:1039,displayEventEncoding:'CXD1',onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>{
  ops.push(command);return {KernelBrowser:{result:command.op==='display_subscribe'?{subscription_id:'s',generation:2,device_scale_factor:1,css_width:4000,css_height:768}:{unsubscribed:true}}};
 }};
 await assert.rejects(attachBrowserDisplay(canvas(),transport,{tab_id:'t',generation:2},{codec:'avc1.420033'}),/whole-page negotiation/);
 assert.deepEqual(ops.map(c=>c.op),['display_subscribe','unsubscribe']);
});
