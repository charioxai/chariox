// MP-08 / MP-10 / MP-11: same native observer behind the Room controller.
import test from 'node:test';
import assert from 'node:assert/strict';
import {handleBrowserControllerRequest} from './browser-controller.mjs';
test('MP-08 Room snapshots dispatch through the live controller, retaining observer scope', async()=>{
 const calls=[];const browser={roomComputer:{request:async(params)=>{calls.push(params);return {tree_revision:1,nodes:[],fallback:'ocr'};}}};
 const result=await handleBrowserControllerRequest({id:1,method:'computer.snapshot',params:{observer:'agent:a',policy:{unknown:false,values:[],targets:[]}}},{browser});
 assert.equal(result.ok,true);assert.equal(result.result.tree_revision,1);assert.equal(calls[0].observer,'agent:a');
});
test('MP-11 Room target actions dispatch under the existing controller mutation barrier', async()=>{
 const browser={roomComputer:{request:async(params)=>({applied:params.action==='click'})}};
 const result=await handleBrowserControllerRequest({id:2,method:'computer.target_action',params:{observer:'agent:a',action:'click'}},{browser});
 assert.equal(result.ok,true);assert.equal(result.result.applied,true);
});
import {RoomNativeAccessibility} from './room-native-accessibility.mjs';
test('MP-11 native Room handles refuse cross-observer reuse, stale trees and protection changes',async()=>{
 const binding={surface_id:'slice:s',generation:'epoch',environment:{},ownedProcesses:async()=>[{pid:42,started:'1'}]};
 let name='File';let applied=0;
 const native=new RoomNativeAccessibility({binding:()=>binding,execute:async request=>{
   if(request.op==='accessibility')return {available:true,complete:true,nodes:[{pid:42,started:'1',path:[0],role:'menu item',name,states:['showing'],actions:['click']}]};
   applied++;return {applied:true};
 }});
 const policy={unknown:false,values:[],targets:[]};
 const snapshot=await native.request({op:'snapshot',observer:'agent:a',policy});
 const action={op:'target_action',observer:'agent:a',policy,tree_revision:snapshot.tree_revision,target_id:snapshot.nodes[0].target_id,action:'click'};
 await assert.rejects(native.request({...action,observer:'agent:b'}),e=>e.code==='user_domain_stale_reference');
 name='Edit';await assert.rejects(native.request(action),e=>e.code==='user_domain_stale_reference');
 const fresh=await native.request({op:'snapshot',observer:'agent:a',policy});
 const current={...action,tree_revision:fresh.tree_revision,target_id:fresh.nodes[0].target_id};
 assert.equal(applied,0);assert.equal((await native.request({...current,policy:{...policy,values:[],targets:[{kind:'native'}]}})).applied,true);
 await assert.rejects(native.request(current),e=>e.code==='user_domain_stale_reference');
 assert.equal(applied,1);
});
import {PassThrough} from 'node:stream';
import {BrowserControllerStdioServer} from './browser-controller.mjs';
test('MP-11 cancel queued/running native target actions through the existing controller cancellation',async()=>{
 const input=new PassThrough(),output=new PassThrough();let text='';output.on('data',data=>text+=data);
 const started=Promise.withResolvers();let applied=0;
 const browser={roomComputer:{request:async(params,{signal})=>{
   started.resolve();await new Promise(resolve=>signal.addEventListener('abort',resolve,{once:true}));
   assert.equal(signal.aborted,true);return {applied:false};
 }},close:async()=>{}};
 const server=new BrowserControllerStdioServer({input,output,browser});const run=server.run();
 input.write(JSON.stringify({id:1,method:'computer.target_action',params:{observer:'agent:a'}})+'\n');
 await Promise.race([started.promise,new Promise((_,reject)=>setTimeout(()=>reject(Error('native action did not start')),1000))]);
 input.write(JSON.stringify({id:2,method:'browser.cancel',params:{request_id:1}})+'\n');
 const end=Date.now()+1000;while(!text.includes('"accepted":true')&&Date.now()<end)await new Promise(resolve=>setTimeout(resolve,10));
 assert.match(text,/"accepted":true/);input.end();await run;assert.equal(applied,0);
});
test('MP-11 Room slice binding forwards CHARIOX_BROWSER_DISPLAY_CODEC_DIR',()=>{
 const prevUid=process.getuid;
 const prevSliceId=process.env.CHARIOX_SLICE_ID;
 const prevCodecDir=process.env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR;
 try {
  process.getuid=()=>1001;
  process.env.CHARIOX_SLICE_ID='slice-codec-env-test';
  process.env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR='/opt/chariox-slice/lib/chariox/display-codecs';
  const native=new RoomNativeAccessibility();
  assert.equal(native.surface.environment.CHARIOX_BROWSER_DISPLAY_CODEC_DIR,'/opt/chariox-slice/lib/chariox/display-codecs');
 } finally {
  process.getuid=prevUid;
  if(prevSliceId===undefined)delete process.env.CHARIOX_SLICE_ID;else process.env.CHARIOX_SLICE_ID=prevSliceId;
  if(prevCodecDir===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR;else process.env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR=prevCodecDir;
 }
});
test('Row 912: Room slice binding forwards LIBVA_DRIVERS_PATH alongside LIBVA_DRIVER_NAME',()=>{
 const prevUid=process.getuid;
 const prevSliceId=process.env.CHARIOX_SLICE_ID;
 const prevDriver=process.env.LIBVA_DRIVER_NAME;
 const prevDriversPath=process.env.LIBVA_DRIVERS_PATH;
 const prevSecret=process.env.CHARIOX_TEST_CONTROL_SECRET;
 try {
  process.getuid=()=>1001;
  process.env.CHARIOX_SLICE_ID='slice-vaapi-env-test';
  process.env.LIBVA_DRIVER_NAME='iHD';
  process.env.LIBVA_DRIVERS_PATH='/custom/dri:/usr/lib/x86_64-linux-gnu/dri';
  process.env.CHARIOX_TEST_CONTROL_SECRET='synthetic';
  const native=new RoomNativeAccessibility();
  assert.equal(native.surface.environment.LIBVA_DRIVER_NAME,'iHD');
  assert.equal(native.surface.environment.LIBVA_DRIVERS_PATH,'/custom/dri:/usr/lib/x86_64-linux-gnu/dri');
  assert.equal(native.surface.environment.CHARIOX_TEST_CONTROL_SECRET,undefined);
 } finally {
  process.getuid=prevUid;
  if(prevSliceId===undefined)delete process.env.CHARIOX_SLICE_ID;else process.env.CHARIOX_SLICE_ID=prevSliceId;
  if(prevDriver===undefined)delete process.env.LIBVA_DRIVER_NAME;else process.env.LIBVA_DRIVER_NAME=prevDriver;
  if(prevDriversPath===undefined)delete process.env.LIBVA_DRIVERS_PATH;else process.env.LIBVA_DRIVERS_PATH=prevDriversPath;
  if(prevSecret===undefined)delete process.env.CHARIOX_TEST_CONTROL_SECRET;else process.env.CHARIOX_TEST_CONTROL_SECRET=prevSecret;
 }
});

import {parseProcStat} from './room-native-accessibility.mjs';
test('MP-11 parseProcStat rejects truncated or malformed /proc stat lines and preserves parenthesized comm names',()=>{
 const valid='4242 (Web Content (1)) S 100 4242 4242 0 -1 4194304 1 0 0 0 1 1 0 0 20 0 1 0 987654 0 0';
 assert.deepEqual(parseProcStat(valid),{parent:100,started:'987654'});
 assert.equal(parseProcStat('4242 (missing-close S 100 1 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 987654'),null);
 assert.equal(parseProcStat('4242 (short) S 100 1 1'),null);
 assert.equal(parseProcStat('4242 (bad-ppid) S nope 1 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 987654'),null);
 assert.equal(parseProcStat('4242 (empty-ppid) S  1 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 987654'),null);
 assert.equal(parseProcStat('4242 (bad-start) S 100 1 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 notnum'),null);
});
test('MP-11 browserPageGeometry refuses before native execute when signal is already aborted',async()=>{
 const prevUid=process.getuid;
 const prevSliceId=process.env.CHARIOX_SLICE_ID;
 try {
  process.getuid=()=>1001;
  process.env.CHARIOX_SLICE_ID='slice-abort-test';
  let executed=0;
  const native=new RoomNativeAccessibility({execute:async()=>{executed++;return {ok:true};}});
  native.runtime=null;
  const abort=new AbortController();
  abort.abort();
  await assert.rejects(
   native.browserPageGeometry({browser_pid:42,window:{x:0,y:0,width:100,height:100},css_width:1280,css_height:800,dpr:1},{desktop_pixel_width:1280,desktop_pixel_height:800},{},{signal:abort.signal}),
   e=>e.code==='user_domain_stale_reference'
  );
  assert.equal(executed,0,'aborted browserPageGeometry must not invoke native execute');
 } finally {
  process.getuid=prevUid;
  if(prevSliceId===undefined)delete process.env.CHARIOX_SLICE_ID;else process.env.CHARIOX_SLICE_ID=prevSliceId;
 }
});
