// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The owner's H.264 switch (kernel config `browser.h264`): off, nothing downloads or runs OpenH264, and video goes on in VP8.
import test from 'node:test';
import assert from 'node:assert/strict';
import { chmod, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { KernelBrowserHost } from './kernel-browser-host.mjs';
import { subscribeRegion } from './kernel-browser-display-regions.mjs';
import { DesktopDisplay } from './kernel-desktop-display.mjs';
import { DesktopSource } from './kernel-desktop-source.mjs';
import { hostFailureMessage } from './kernel-browser-error-label.mjs';

const tab={tab_id:'t',target_id:'target',document_id:'doc'};
const offer=['png','avc1.420033','vp8'];
const switchTo=(host,h264)=>host.handle({id:1,method:'host.video_codecs',params:{h264}});
function browserHost(){
  const host=new KernelBrowserHost('/tmp/unused-h264-host',{chromium:{display:{},policy:'managed',desktop:{binding:()=>({surface_id:'s',generation:'g'})}}});
  Object.assign(host,{browser:{},generation:1,isBrowserLive:()=>true,start:async()=>{},wakeTarget:async()=>{},releaseWatchedWindow:async()=>{},releaseTabScale:async()=>{}});
  host.tabs.set('t',tab);
  return host;
}
const stream=id=>({subscription_id:id,tab_id:'t',observed_by:'terminal:a',closed:false,async close(){this.closed=true}});

test('turning H.264 off ends the running streams, so their viewers open new ones; the same value again changes nothing',async()=>{
  const host=browserHost(),first=stream('a');host.displays.set('a',first);
  assert.deepEqual((await switchTo(host,true)).result,{updated:true});
  assert.equal(host.displays.size,1);
  assert.deepEqual((await switchTo(host,false)).result,{updated:true});
  assert.equal(host.displays.size,0);assert.equal(first.closed,true);
  const second=stream('b');host.displays.set('b',second);
  await switchTo(host,true);
  assert.equal(second.closed,true,'a VP8 stream ends too: its viewer comes back in H.264');
});

test('with H.264 off a tab crop is refused by name, the toolbar band is not offered, and no other request offers H.264',async()=>{
  const host=browserHost();
  host.chromeWindows={bound:{tabbed:{window_generation:7,isCurrent:()=>true}},auxiliaryState:()=>[]};
  const display=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
  try{
    assert.equal(host.chromeWindow().window_generation,7);
    await switchTo(host,false);
    assert.equal(host.chromeWindow(),null);
  }finally{if(display===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=display;}
  const command={op:'display_subscribe',tab_id:'t',generation:1,codecs:offer,bitrate:2_000_000,device_scale_factor:1,observed_by:'terminal:a'};
  const reply=await host.handle({id:2,method:'host.browser',params:{...command,tab_display:true}});
  assert.equal(reply.ok,false);assert.match(reply.error.message,/\btab_video_h264_off\b/);
  assert.deepEqual(host.admittedOffer(command).codecs,['png','vp8']);
  await switchTo(host,true);
  assert.deepEqual(host.admittedOffer(command).codecs,offer);
});

test('with H.264 off a page video is read from the page in VP8, even in a browser that has a display',async()=>{
  const lease={binding_id:'opaque',tab_id:'t',generation:2,document_id:'doc',sequence:3,input_epoch:3,rect:{x:10,y:20,width:100,height:50},
    element_offset:{x:0,y:0},device_scale_factor:2,isAlive:()=>true,isCurrent:async()=>true,close:async()=>{},attachDisplay:stream=>host.displays.set(stream.subscription_id,stream)};
  const host={h264:false,generation:2,protection:{unknown:false,values:[],targets:[]},displays:new Map(),scales:new Map([['t',2]]),tabs:new Map([['t',tab]]),timing(){},
    chromium:{display:{},policy:'managed'},browser:{},displayTarget:async()=>tab,armDisplayExpiry(){},mirror:{v2:{regions:{resolve:async()=>lease}}},
    screencastFor:async()=>({source:{},ready:Promise.resolve(),release(){}})};
  class Screencast{constructor(options){this.region={css_width:options.rect.width,css_height:options.rect.height};}async start(){}valid(){return true}async close(){}}
  class Capture{constructor(){throw Error('the native window reader needs H.264');}}
  const command={op:'display_subscribe',tab_id:'t',generation:2,codecs:['png','vp8'],bitrate:2_000_000,device_scale_factor:1,
    target:{kind:'region',mirror_subscription_id:'mirror',document_id:'doc',sequence:3,region_id:'n1'}};
  const opened=await subscribeRegion(host,command,'terminal:a',undefined,{Capture,Screencast});
  assert.equal(opened.codec,'vp8');
  await host.displays.get(opened.subscription_id).close();
  await assert.rejects(subscribeRegion(host,{...command,codecs:['png']},'terminal:a',undefined,{Capture,Screencast}),{code:'user_domain_stale_reference'});
});

const surface={surface_id:'desktop-one',generation:'native-one',width:1280,height:800};
const screen=codecs=>({op:'display_subscribe',...surface,codecs,bitrate:8_000_000,device_scale_factor:1});
function desktop(options={}){
  const sources=[],host={h264:true,generation:1,protection:{values:[],targets:[],unknown:false},displays:new Map(),chromium:{desktop:{binding:()=>surface}},armDisplayExpiry(){},timing(){}};
  const display=new DesktopDisplay(host,{createSource:async(_binding,_policy,h264)=>{const source={h264,closed:false,sample:()=>null,valid:()=>!source.closed,close:async()=>{source.closed=true}};sources.push(source);return source},...options});
  return {host,display,sources};
}

test('a screen loads OpenH264 only for a viewer that takes H.264, and one source then serves both',async()=>{
  const {display,sources}=desktop();
  await display.subscribe(screen(['vp8']),'a');
  assert.deepEqual(sources.map(source=>source.h264),[false]);
  assert.equal((await display.subscribe(screen(['avc1.420033','vp8']),'b')).codec,'avc1.420033');
  assert.deepEqual(sources.map(source=>[source.h264,source.closed]),[[false,true],[true,false]]);
  await display.subscribe(screen(['vp8']),'c');
  assert.equal(sources.length,2);
  await display.close();
});

test('a viewer that joins while the switch goes off gets a source without OpenH264',async()=>{
  const {host,display,sources}=desktop({videoLibrary:async()=>true});
  await display.subscribe(screen(['avc1.420033']),'first');
  const watched=[...host.displays.values()][0],close=watched.close.bind(watched);
  let closed;const slow=new Promise(resolve=>{closed=resolve;});
  watched.close=async()=>{await slow;await close();};
  host.h264=false;
  const removed=display.remove(watched);
  await display.subscribe(screen(['vp8']),'second');
  closed();await removed;
  assert.deepEqual(sources.map(source=>[source.h264,source.closed]),[[true,true],[false,false]]);
  await display.close();
});
test('with H.264 off a screen without the Python video library says what the person can do',async()=>{
  const {host,display,sources}=desktop({videoLibrary:async()=>false});host.h264=false;
  const refused=await display.subscribe(screen(['vp8']),'a').then(()=>null,error=>error);
  assert.match(hostFailureMessage(refused),/Turn H\.264 video back on in Settings .* or install the library/);
  assert.equal(sources.length,0);
  await assert.rejects(new DesktopDisplay(host).subscribe(screen(['png']),'a'),{code:'user_domain_not_granted'});
});

test('the screen reader installs OpenH264 before an H.264 stream and never for another one',async()=>{
  const root=await mkdtemp(path.join(tmpdir(),'chariox-h264-')),log=path.join(root,'log'),codecs=path.join(root,'codecs');
  const script=async(name,body)=>{const file=path.join(root,name);await writeFile(file,`#!/bin/sh\n${body}\n`);await chmod(file,0o700);return file;};
  const worker=await script('worker',`if [ "$1" = --display-native-codec-probe ]; then [ -n "$CHARIOX_BROWSER_DISPLAY_OPENH264" ]; exit; fi\nread -r config; echo "worker $CHARIOX_BROWSER_DISPLAY_OPENH264 $config" >> ${log}`);
  const python=await script('python',`case "$1" in *install-display-codec.py) echo install >> ${log}; echo ${codecs}/libopenh264.so.8;; esac`);
  const saved=process.env.CHARIOX_BROWSER_DISPLAY_CODEC_ROOT;process.env.CHARIOX_BROWSER_DISPLAY_CODEC_ROOT=codecs;
  const run=async h264=>{
    await writeFile(log,'');
    const binding={width:1280,height:800,ownedProcesses:async()=>[],browserProcesses:async()=>[],environment:{PATH:process.env.PATH,CHARIOX_BROWSER_DISPLAY_PYTHON:python}};
    await assert.rejects(new DesktopSource(binding,{values:[],targets:[],unknown:false},{h264,native:{executable:worker,root}}).start());
    return (await readFile(log,'utf8')).trim().split('\n');
  };
  try{
    const off=await run(false);
    assert.equal(off.length,1,'no install');assert.match(off[0],/^worker  \{.*"h264":false\}$/);
    const on=await run(true);
    assert.equal(on[0],'install');assert.match(on[1],/^worker .*libopenh264\.so\.8 \{.*"h264":true\}$/);
  }finally{
    if(saved===undefined)delete process.env.CHARIOX_BROWSER_DISPLAY_CODEC_ROOT;else process.env.CHARIOX_BROWSER_DISPLAY_CODEC_ROOT=saved;
    await rm(root,{recursive:true,force:true});
  }
});
