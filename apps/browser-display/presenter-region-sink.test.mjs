// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: cropped page pixels must reach the paint surface without
// a second animation-frame wait; ordinary full-page/desktop policy is separate.
import test from 'node:test';import assert from 'node:assert/strict';
import {attachBrowserDisplay} from './presenter.mjs';
for(const explicit of [true,false])test(`MP-08/MP-10/MP-11 ${explicit?'opaque region':'visible page crop'} commits decoded pixels before another rAF`,async()=>{
 const binding={subscription_id:'s',tab_id:'t',generation:2,source_kind:'region',binding_id:'lease',document_id:'d',sequence:7,css_width:320,css_height:180,device_scale_factor:1};
 let draws=0,raf=0;const canvas={width:320,height:180,isConnected:true,getContext:()=>({drawImage(){draws++}}),ownerDocument:{hidden:false,defaultView:{requestAnimationFrame(){raf++;return 1},cancelAnimationFrame(){}}}};
 const transport={kernelProtocolVersion:536,displayEventEncoding:'CXD1',onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>({KernelBrowser:{result:command.op==='display_subscribe'?binding:{push:'running'}}})};
 const options={codec:'avc1.420033',...(explicit?{target:{kind:'region',mirror_subscription_id:'m',document_id:'d',sequence:7,region_id:'n1'}}:{})};
 const stream=await attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:2},options);
 try{
  const pending=stream.presenter.videoSink.commit({image:{close(){},clone(){return {close(){}}}},decodedAt:1},{...binding,sequence:1,width:320,height:180});
  assert.equal(draws,1,'a crop must draw before another viewer animation frame');
  if(explicit)assert.equal(raf,1,'the only animation frame requested marks the end of this frame; the draw never waited for it');
  else assert.equal(raf,0,'whole-page visible_page fallback draws immediately without rAF pacing');
  assert.equal((await pending).drawn,true);
 }finally{await stream.close()}
});

// The Chrome UI band is region-bound too, but its keystroke echo must never wait for a compositor frame.
for(const kind of ['browser_chrome','browser_auxiliary'])test(`MP-08/MP-10/MP-11 the ${kind} band draws immediately and is never paced`,async()=>{
 const binding={subscription_id:'s',tab_id:'t',generation:2,source_kind:'region',binding_id:'lease',document_id:'d',sequence:7,css_width:320,css_height:180,device_scale_factor:1};
 const canvas={width:320,height:180,isConnected:true,getContext:()=>({drawImage(){}}),ownerDocument:{hidden:false,defaultView:{requestAnimationFrame(){assert.fail('the band must not wait for a compositor frame')},cancelAnimationFrame(){}}}};
 const transport={kernelProtocolVersion:536,displayEventEncoding:'CXD1',onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>({KernelBrowser:{result:command.op==='display_subscribe'?binding:{push:'running'}}})};
 const stream=await attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:2},{codec:'avc1.420033',target:{kind,window_generation:1}});
 try{assert.equal(stream.presenter.videoSink.paced,false);assert.equal(stream.presenter.videoSink.direct,true)}finally{await stream.close()}
});
for(const [name,options,paced,offscreen] of [
 ['visible page crop',{},false,true],
 ['mirror region',{target:{kind:'region',mirror_subscription_id:'m',document_id:'d',sequence:7,region_id:'n1'}},true,false],
])test(`Row 3030: ${name} sets paced=${paced} offscreen=${offscreen} without sending tab_display`,async()=>{
 const binding={subscription_id:'s',tab_id:'t',generation:2,source_kind:'region',binding_id:'lease',document_id:'d',sequence:7,css_width:320,css_height:180,device_scale_factor:1};
 let subscribeCommand=null;
 const canvas={width:320,height:180,isConnected:true,getContext:()=>({drawImage(){}}),ownerDocument:{hidden:false,defaultView:{requestAnimationFrame(){return 1},cancelAnimationFrame(){}}}};
 const transport={kernelProtocolVersion:720,displayEventEncoding:'CXD1',onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>{if(command.op==='display_subscribe')subscribeCommand=command;return {KernelBrowser:{result:command.op==='display_subscribe'?binding:{push:'running'}}};}};
 const stream=await attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:2},{codec:'avc1.420033',...options});
 try{
  assert.equal(stream.presenter.videoSink.paced,paced);
  assert.equal(stream.presenter.videoSink.offscreen,offscreen);
  assert.equal(subscribeCommand?.tab_display,undefined,'whole-page fallback must not send tab_display on the wire');
 }finally{await stream.close()}
});
for(const [name,options,extra] of [['requested tabDisplay',{tabDisplay:true},{}],['negotiated tab_display',{},{tab_display:true}]])test(`MP-08/MP-10/MP-11 ${name} draws immediately and is never paced`,async()=>{
 const binding={subscription_id:'s',tab_id:'t',generation:2,source_kind:'region',binding_id:'lease',document_id:'d',sequence:7,css_width:320,css_height:180,device_scale_factor:1,...extra};
 let draws=0;const canvas={width:320,height:180,isConnected:true,getContext:()=>({drawImage(){draws++}}),ownerDocument:{hidden:false,defaultView:{requestAnimationFrame(){assert.fail('a Tab display must not queue frames behind rAF pacing')},cancelAnimationFrame(){}}}};
 const transport={kernelProtocolVersion:720,displayEventEncoding:'CXD1',onEvent:()=>()=>{},request:async({KernelBrowser:{command}})=>({KernelBrowser:{result:command.op==='display_subscribe'?binding:{push:'running'}}})};
 const stream=await attachBrowserDisplay(canvas,transport,{tab_id:'t',generation:2},{codec:'avc1.420033',...options});
 try{
  assert.equal(stream.presenter.videoSink.direct,true);
  assert.equal(stream.presenter.videoSink.paced,false);
  const first=await stream.presenter.videoSink.commit({image:{close(){},clone(){return {close(){}}}},decodedAt:1},{...binding,sequence:1,width:320,height:180});
  const second=await stream.presenter.videoSink.commit({image:{close(){},clone(){return {close(){}}}},decodedAt:2},{...binding,sequence:2,width:320,height:180});
  assert.equal(first.drawn,true);assert.equal(second.drawn,true);assert.equal(draws,2);
 }finally{await stream.close()}
});
