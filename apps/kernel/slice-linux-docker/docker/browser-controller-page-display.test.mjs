import test from 'node:test';
import assert from 'node:assert/strict';
import {roomPageDisplay} from './browser-controller-page-display.mjs';

function fixture({focus=true,moved=false,documentChanged=false,foreign=false,retiredWorld=false,lateDocument=false,lateRetirement=false,uniqueWorld=true}={}) {
  let native=0,after=false,evaluations=0,loader='doc';
  const selectors=[],worlds=new Map(),worldFor=()=>({contextId:7,...(uniqueWorld?{uniqueContextId:'world-doc'}:{}),
    documentId:'doc',frameId:'main',connection,sessionId:'session'});
  let owner;
  const retire=()=>{
    worlds.set('target',{...worlds.get('target'),uniqueContextId:'world-replacement'});
    owner={...owner,frame:{...owner.frame}};
  };
  const connection={async send(method,args) {
    if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'main',loaderId:after&&documentChanged?'other':loader}}};
    if(method==='Runtime.evaluate'){
      evaluations++;selectors.push(Object.hasOwn(args,'uniqueContextId')?{uniqueContextId:args.uniqueContextId}:{contextId:args.contextId});
      if(after&&retiredWorld)retire();
      if(after&&lateDocument)loader='replacement';
      return {result:{value:{width:640,height:400,dpr:2,visible:true,focused:focus}}};
    }
    if(method==='Browser.getWindowForTarget')return {bounds:{left:10+(after&&moved?1:0),top:20,width:1280,height:900,windowState:'maximized'}};
    if(method==='SystemInfo.getProcessInfo'){
      if(after&&lateRetirement)retire();
      return {processInfo:foreign?[]:[{type:'browser',id:200}]};
    }
    throw Error(method);
  }};
  const browser={connection,sessionsByTarget:new Map([['target','session']]),focusWorldsByTarget:worlds,
    currentPageFrame(){return owner;},browserGeneration:1,async snapshot(args){assert.deepEqual(args,{target_id:'target',document_id:'doc'});return {target_id:'target',document_id:'doc',browser_generation:1};},
    async ensureConnection(){return connection;},async ensureTargetSession(){return 'session';},async ensureFocusWorld(){return worlds.get('target');},
    roomComputer:{async browserPageGeometry(page,viewport,owner){native++;assert.equal(owner,browser);assert.equal(page.browser_pid,200);assert.deepEqual(page.window,[10,20,1280,900]);after=true;return {x:10,y:100,width:1280,height:800};}}};
  owner={connection,sessionId:'session',frame:{id:'main',loaderId:'doc'}};
  worlds.set('target',worldFor());
  return {browser,reads:()=>native,evaluations:()=>evaluations,selectors,worlds};
}
const params={target_id:'target',document_id:'doc',viewport:{device_scale_factor:2,desktop_pixel_width:1400,desktop_pixel_height:1000}};
test('Room read returns native measured origin with exact browser/document/viewport metadata',async()=>{
  const {browser,reads}=fixture();
  assert.deepEqual(await roomPageDisplay(browser,params),{target_id:'target',browser_generation:1,document_id:'doc',css_width:640,css_height:400,content_rect:{x:10,y:100,width:1280,height:800}});
  assert.equal(reads(),1);
});
test('Room mapping refuses unfocused or foreign browser and document/window changes around native read',async()=>{
  for(const options of [{focus:false},{foreign:true},{moved:true},{documentChanged:true}]) {
    const {browser}=fixture(options);await assert.rejects(roomPageDisplay(browser,params),error=>error.code==='user_domain_stale_reference');
  }
});

test('Room measurement uses the existing unique world selector, retaining its numeric-only fallback',async()=>{
  for(const uniqueWorld of [true,false]) {
    const {browser,selectors}=fixture({uniqueWorld});
    await roomPageDisplay(browser,params);
    assert.deepEqual(selectors,Array(2).fill(uniqueWorld?{uniqueContextId:'world-doc'}:{contextId:7}));
  }
});
test('Room measurement refuses final-read world retirement and numeric context reuse despite identical replacement layout',async()=>{
  for(const options of [{retiredWorld:true},{retiredWorld:true,uniqueWorld:false},{lateDocument:true},{lateRetirement:true}]) {
    const {browser,reads,evaluations,worlds}=fixture(options);
    await assert.rejects(roomPageDisplay(browser,params),error=>error.code==='user_domain_stale_reference');
    assert.equal(reads(),1,'the fault occurs after the first document/native measurement');
    assert.equal(evaluations(),2,'the replacement returns identical viewport/DPR/focus values in the final evaluation');
    if(options.retiredWorld||options.lateRetirement)assert.equal(worlds.get('target').contextId,7,'renderer numeric ID is recycled');
  }
});
