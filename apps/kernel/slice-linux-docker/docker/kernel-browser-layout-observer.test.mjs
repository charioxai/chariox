// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: the page-side layout observer retires the cached layout verdict on every signal
// that can change the layout viewport, zoom or scale. Page-side triggers run in a real Chrome.
import test from 'node:test';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {mkdtemp,readFile,rm} from 'node:fs/promises';
import {existsSync} from 'node:fs';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {observeLayout,MAX_AGE_MS,observerSource} from './kernel-browser-layout-observer.mjs';

// Fake connection: records installs and lets a test emit CDP events.
const fake=({fail=false,fault=null}={})=>{
  const listeners=new Set(),sent=[];
  return {sent,
    subscribe:fn=>{listeners.add(fn);return()=>listeners.delete(fn);},
    emit:message=>[...listeners].forEach(fn=>fn(message)),
    listeners,
    async send(method,params,sessionId){
      sent.push({method,params,sessionId});
      if(fault?.method===method){if(fault.reject)throw Error('timeout');return fault.result;}
      if(fail&&method==='Runtime.evaluate')return {exceptionDetails:{text:'boom'}};
      if(method==='Page.getFrameTree')return {frameTree:{frame:{id:'f'}}};
      if(method==='Page.createIsolatedWorld')return {executionContextId:7};
      return {};
    }};
};
const bindingOf=c=>c.sent.find(s=>s.method==='Runtime.addBinding').params.name;
const report=(c,name,extra={})=>c.emit({sessionId:'s',method:'Runtime.bindingCalled',params:{name,executionContextId:7,payload:'1',...extra}});
const ready=async(c=fake(),now=()=>0)=>{const o=await observeLayout(c,'s',now);await o.confirm(async()=>true);assert.equal(o.valid(),true);return [o,c];};

test('MP-11 the verdict is unproven until a fresh read matched and is reused only afterwards',async()=>{
  const c=fake(),o=await observeLayout(c,'s',()=>0);
  assert.equal(o.valid(),false,'a new observer has no verdict');
  assert.equal(await o.confirm(async()=>false),false);assert.equal(o.valid(),false,'a mismatching read never becomes the verdict');
  assert.equal(await o.confirm(async()=>true),true);assert.equal(o.valid(),true);
  assert.deepEqual(c.sent.map(s=>s.method),['Page.getFrameTree','Runtime.addBinding','Page.createIsolatedWorld','Runtime.evaluate']);
  assert.equal(c.sent[1].params.executionContextName,c.sent[2].params.worldName,'the binding lives only in the private world');
});
test('MP-11 every page report retires the verdict; an in-flight read cannot confirm across one',async()=>{
  const [o,c]=await ready();
  report(c,bindingOf(c));assert.equal(o.valid(),false);
  assert.equal(await o.confirm(async()=>{report(c,bindingOf(c));return true;}),true);
  assert.equal(o.valid(),false,'a report during the read leaves the read unconfirmed');
  assert.equal(await o.confirm(async()=>true),true);assert.equal(o.valid(),true);
  report(c,'another-binding');report(c,bindingOf(c),{executionContextId:99});assert.equal(o.valid(),true,'foreign bindings and contexts are ignored');
});
test('MP-11 the verdict is never older than MAX_AGE_MS',async()=>{
  let t=1000;const [o]=await ready(fake(),()=>t);
  t+=MAX_AGE_MS-1;assert.equal(o.valid(),true);t+=1;assert.equal(o.valid(),false);
});
for(const [name,message]of [
  ['top-level navigation',{sessionId:'s',method:'Page.frameNavigated',params:{frame:{id:'f'}}}],
  ['cleared execution contexts',{sessionId:'s',method:'Runtime.executionContextsCleared',params:{}}],
  ['destroyed observer context',{sessionId:'s',method:'Runtime.executionContextDestroyed',params:{executionContextId:7}}],
  ['target detach',{method:'Target.detachedFromTarget',params:{sessionId:'s'}}],
  ['inspector detach',{sessionId:'s',method:'Inspector.detached',params:{}}],
  ['browser disconnect',{method:'Chariox.browserDisconnected',params:{}}],
])test(`MP-11 ${name} retires the observer for good`,async()=>{
  const [o,c]=await ready();
  c.emit(message);assert.equal(o.valid(),false);
  await o.confirm(async()=>true);assert.equal(o.valid(),false,'a dead observer never confirms again');assert.equal(c.listeners.size,0);
});
test('MP-11 child frames and other sessions do not retire the verdict',async()=>{
  const [o,c]=await ready();
  c.emit({sessionId:'s',method:'Page.frameNavigated',params:{frame:{id:'child',parentId:'f'}}});
  c.emit({sessionId:'other',method:'Page.frameNavigated',params:{frame:{id:'x'}}});
  c.emit({sessionId:'other',method:'Runtime.executionContextsCleared',params:{}});
  c.emit({sessionId:'s',method:'Runtime.executionContextDestroyed',params:{executionContextId:8}});
  assert.equal(o.valid(),true);
});
test('MP-11 a failed install or a connection without events leaves no observer, so every publication reads',async()=>{
  const failing=fake({fail:true});assert.equal(await observeLayout(failing,'s'),null);assert.equal(failing.listeners.size,0);
  assert.equal(await observeLayout({send:async()=>({})},'s'),null);
});
const tornDown=c=>c.sent.some(s=>s.method==='Runtime.evaluate'&&s.params.contextId===7&&s.params.expression.includes(bindingOf(c)+'Stop'))&&c.sent.some(s=>s.method==='Runtime.removeBinding'&&s.params.name===bindingOf(c));
for(const [name,fault]of [
  ['a thrown install',{method:'Runtime.evaluate',result:{exceptionDetails:{text:'boom'}}}],
  ['an install that timed out in the page',{method:'Runtime.evaluate',reject:true}],
])test(`MP-11 ${name} tears the page-side observers down and drops the binding`,async()=>{
  const c=fake({fault});assert.equal(await observeLayout(c,'s'),null);
  assert.equal(c.listeners.size,0);
  assert.ok(tornDown(c),'stop script evaluated in the private world and binding removed');
});
test('MP-11 a failure before the world exists still removes the binding',async()=>{
  const c=fake({fault:{method:'Page.createIsolatedWorld',reject:true}});assert.equal(await observeLayout(c,'s'),null);
  assert.ok(c.sent.some(s=>s.method==='Runtime.removeBinding'&&s.params.name===bindingOf(c)));
  assert.ok(!c.sent.some(s=>s.method==='Runtime.evaluate'),'no context to tear down');
});
test('MP-11 close removes the listener and the binding',async()=>{
  const [o,c]=await ready();o.close();
  assert.equal(c.listeners.size,0);assert.equal(o.valid(),false);
  assert.ok(c.sent.some(s=>s.method==='Runtime.removeBinding'&&s.params.name===bindingOf(c)));
});
test('MP-11 close tears the page-side observers down in the private world before removing the binding',async()=>{
  const [o,c]=await ready();const before=c.sent.length;o.close();
  const after=c.sent.slice(before).map(s=>s.method);
  assert.deepEqual(after,['Runtime.evaluate','Runtime.removeBinding']);
  const stop=c.sent[before];assert.equal(stop.params.contextId,7);assert.ok(stop.params.expression.includes(bindingOf(c)+'Stop'));
  assert.equal(c.sent.slice(0,before).filter(s=>s.method==='Runtime.evaluate').length,1,'one install only');
});
test('MP-11 a dead observer (navigation) has no context left to tear down',async()=>{
  const [o,c]=await ready();c.emit({sessionId:'s',method:'Page.frameNavigated',params:{frame:{id:'f'}}});
  const before=c.sent.length;o.close();
  assert.deepEqual(c.sent.slice(before).map(s=>s.method),['Runtime.removeBinding']);
});

test('Row 1449: observeLayout retires on Inspector.targetCrashed, tears down if retired mid-install, and makes close() idempotent', async () => {
  // Case 1: Inspector.targetCrashed retires the observer and unsubscribes listener.
  const [o1, c1] = await ready();
  c1.emit({ sessionId: 's', method: 'Inspector.targetCrashed', params: {} });
  assert.equal(o1.valid(), false, 'Inspector.targetCrashed must retire layout observer');
  assert.equal(c1.listeners.size, 0, 'Inspector.targetCrashed must unsubscribe listener');

  // Case 2: close() called twice sends Runtime.removeBinding only once.
  const [o2, c2] = await ready();
  const beforeClose = c2.sent.length;
  o2.close();
  o2.close();
  const removeCount = c2.sent.slice(beforeClose).filter(s => s.method === 'Runtime.removeBinding').length;
  assert.equal(removeCount, 1, 'second close() must be a no-op');

  // Case 3: if Page.frameNavigated fires while Runtime.evaluate is in flight, observeLayout must tear down and return null.
  const c3 = fake();
  const origSend = c3.send.bind(c3);
  c3.send = async (method, params, sessionId) => {
    const res = await origSend(method, params, sessionId);
    if (method === 'Runtime.evaluate') {
      c3.emit({ sessionId: 's', method: 'Page.frameNavigated', params: { frame: { id: 'f' } } });
    }
    return res;
  };
  const o3 = await observeLayout(c3, 's');
  assert.equal(o3, null, 'observer retired during install must return null');
  assert.equal(c3.listeners.size, 0, 'observer retired during install must unsubscribe listener');
  assert.ok(c3.sent.some(s => s.method === 'Runtime.removeBinding'), 'observer retired during install must remove binding');
});

// --- real Chrome: each page-side trigger reaches Node as a report ---
const chrome=process.env.CHARIOX_TEST_CHROMIUM||(existsSync('/usr/bin/google-chrome')?'/usr/bin/google-chrome':null);
const real=chrome?test:test.skip;
const DEVTOOLS_LISTEN_RE=/DevTools listening on (ws:\/\/\S+)/;
function parseDevToolsActivePort(raw){
  const [portLine,pathLine]=raw.split(/\r?\n/);
  const port=portLine?.trim()??'';
  const browserPath=pathLine?.trim()??'';
  if(!/^\d+$/.test(port)||Number(port)<=0||!browserPath.startsWith('/'))return null;
  return `ws://127.0.0.1:${port}${browserPath}`;
}
async function stopChrome(child){
  if(child.exitCode!==null||child.signalCode!==null)return;
  await new Promise(resolve=>{
    let settled=false;
    const done=()=>{if(settled)return;settled=true;clearTimeout(killTimer);resolve();};
    child.once('exit',done);
    const killTimer=setTimeout(()=>{
      if(child.exitCode===null&&child.signalCode===null){try{child.kill('SIGKILL');}catch{}}
    },5000);
    killTimer.unref?.();
    try{child.kill('SIGTERM');}catch{done();}
    if(child.exitCode!==null||child.signalCode!==null)done();
  });
}
function waitForDevToolsUrl(child,dir,signal){
  return new Promise((resolve,reject)=>{
    let settled=false,stderr='',pollTimer=null;
    const finish=(fn,value)=>{
      if(settled)return;
      settled=true;
      if(pollTimer)clearTimeout(pollTimer);
      child.off('error',onError);
      child.off('exit',onExit);
      child.stderr?.off('data',onStderr);
      signal?.removeEventListener('abort',onAbort);
      fn(value);
    };
    const onError=error=>finish(reject,new Error(`chrome failed to start: ${error.message}`));
    const onExit=(code,sig)=>{
      const detail=stderr.trim()?` stderr=${stderr.trim()}`:'';
      finish(reject,new Error(`chrome exited before DevTools was ready (code=${code} signal=${sig})${detail}`));
    };
    const onAbort=()=>finish(reject,new Error(`chrome start aborted: ${signal.reason??'aborted'}`));
    const onStderr=chunk=>{
      stderr=(stderr+chunk.toString('utf8')).slice(-2048);
      const match=DEVTOOLS_LISTEN_RE.exec(stderr);
      if(match)finish(resolve,match[1]);
    };
    const poll=async()=>{
      if(settled)return;
      try{
        const url=parseDevToolsActivePort(await readFile(path.join(dir,'DevToolsActivePort'),'utf8'));
        if(url){finish(resolve,url);return;}
      }catch{}
      if(!settled){pollTimer=setTimeout(poll,50);pollTimer.unref?.();}
    };
    child.on('error',onError);
    child.on('exit',onExit);
    child.stderr?.on('data',onStderr);
    if(signal){
      if(signal.aborted){onAbort();return;}
      signal.addEventListener('abort',onAbort,{once:true});
    }
    if(child.exitCode!==null||child.signalCode!==null){onExit(child.exitCode,child.signalCode);return;}
    void poll();
  });
}
async function launch(signal,{chromePath=chrome,args=null}={}){
  const dir=await mkdtemp(path.join(process.env.TMPDIR??tmpdir(),'layout-observer-'));
  const chromeArgs=args??['--headless=new','--no-sandbox','--disable-gpu','--disable-dev-shm-usage','--no-first-run','--no-default-browser-check','--remote-debugging-port=0',`--user-data-dir=${dir}`,'--window-size=800,600','about:blank'];
  const child=spawn(chromePath,chromeArgs,{stdio:['ignore','ignore','pipe'],env:{...process.env,TMPDIR:dir,XDG_CONFIG_HOME:dir,XDG_CACHE_HOME:dir}});
  let ws=null;
  const cleanup=async()=>{
    try{ws?.close();}catch{}
    await stopChrome(child);
    await rm(dir,{recursive:true,force:true,maxRetries:10,retryDelay:100});
  };
  try{
    const wsUrl=await waitForDevToolsUrl(child,dir,signal);
    ws=new WebSocket(wsUrl);
    const pending=new Map(),listeners=new Set();let id=0;
    await new Promise((resolve,reject)=>{ws.onopen=resolve;ws.onerror=reject;});
    ws.onmessage=event=>{
      const m=JSON.parse(event.data);
      if(m.id&&pending.has(m.id)){const [resolve,reject]=pending.get(m.id);pending.delete(m.id);m.error?reject(Error(m.error.message)):resolve(m.result);}
      else listeners.forEach(fn=>fn(m));
    };
    const connection={
      send:(method,params={},sessionId)=>new Promise((resolve,reject)=>{pending.set(++id,[resolve,reject]);ws.send(JSON.stringify({id,method,params,...(sessionId?{sessionId}:{})}));}),
      subscribe:fn=>{listeners.add(fn);return()=>listeners.delete(fn);},
    };
    const {targetInfos}=await connection.send('Target.getTargets');
    const target=targetInfos.find(t=>t.type==='page');
    const {sessionId}=await connection.send('Target.attachToTarget',{targetId:target.targetId,flatten:true});
    for(const domain of ['Page','Runtime'])await connection.send(`${domain}.enable`,{},sessionId);
    const page=expression=>connection.send('Runtime.evaluate',{expression,awaitPromise:true},sessionId);
    return {connection,sessionId,page,close:cleanup};
  }catch(error){
    await cleanup();
    throw error;
  }
}
test('MP-11 Chrome launch waits for complete DevToolsActivePort state, fails fast on exit, and cleans up on abort',async()=>{
  // 1. Waits past a partial DevToolsActivePort write until both port and browser path are present.
  const dir1=await mkdtemp(path.join(process.env.TMPDIR??tmpdir(),'layout-observer-unit-'));
  const slowWriter=spawn(process.execPath,['-e',`
    const fs=require('node:fs'),p=require('node:path');
    fs.writeFileSync(p.join(process.argv[1],'DevToolsActivePort'),'41234\\n');
    setTimeout(()=>fs.writeFileSync(p.join(process.argv[1],'DevToolsActivePort'),'41234\\n/devtools/browser/ready\\n'),120);
    setInterval(()=>{},1000);
  `,dir1],{stdio:['ignore','ignore','pipe']});
  try{
    const url=await waitForDevToolsUrl(slowWriter,dir1);
    assert.equal(url,'ws://127.0.0.1:41234/devtools/browser/ready');
  }finally{
    await stopChrome(slowWriter);
    await rm(dir1,{recursive:true,force:true});
  }

  // 2. Fails immediately with stderr detail when Chrome exits before writing DevTools state.
  const dir2=await mkdtemp(path.join(process.env.TMPDIR??tmpdir(),'layout-observer-unit-'));
  const crashing=spawn(process.execPath,['-e','process.stderr.write("fatal chrome init\\n");process.exit(1);'],{stdio:['ignore','ignore','pipe']});
  try{
    await assert.rejects(()=>waitForDevToolsUrl(crashing,dir2),/exited before DevTools was ready.*code=1.*fatal chrome init/);
  }finally{
    await stopChrome(crashing);
    await rm(dir2,{recursive:true,force:true});
  }

  // 3. When launch() fails/aborts after spawning Chrome, the child process is terminated and its temp dir is removed.
  const pidDir=await mkdtemp(path.join(process.env.TMPDIR??tmpdir(),'layout-observer-pid-'));
  const pidFile=path.join(pidDir,'child.pid');
  const controller=new AbortController();
  const waitAndAbort=async()=>{
    const deadline=Date.now()+10_000;
    while(Date.now()<deadline){
      try{
        const n=Number((await readFile(pidFile,'utf8')).trim());
        if(Number.isInteger(n)&&n>0){
          controller.abort('startup-cancelled');
          return n;
        }
      }catch{}
      await new Promise(r=>setTimeout(r,25));
    }
    controller.abort('pid-wait-timeout');
    throw new Error('fake chrome never wrote child.pid');
  };
  try{
    const launchPromise=launch(controller.signal,{
      chromePath:process.execPath,
      args:['-e',`const fs=require('node:fs');fs.writeFileSync(process.argv[1]+'.tmp',String(process.pid));fs.renameSync(process.argv[1]+'.tmp',process.argv[1]);setInterval(()=>{},1000);`,pidFile],
    });
    const [pid]=await Promise.all([
      waitAndAbort(),
      assert.rejects(()=>launchPromise,/chrome start aborted/),
    ]);
    assert.ok(Number.isInteger(pid)&&pid>0,'fake chrome recorded its pid');
    assert.throws(()=>process.kill(pid,0),{code:'ESRCH'},'aborted launch must terminate the started Chrome process');
  }finally{
    await rm(pidDir,{recursive:true,force:true});
  }
});
// Two animation frames guarantee Chrome completed a full rendering update (style -> layout ->
// ResizeObserver -> microtask -> binding call); awaiting the CDP evaluate reply drains every
// prior Runtime.bindingCalled queued on the FIFO WebSocket.
const afterRenderFrame=page=>page(`new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(true))))`);
const waitForRetire=(connection,observer,label,timeoutMs=5000)=>{
  if(!observer.valid())return Promise.resolve();
  return new Promise((resolve,reject)=>{
    const timer=setTimeout(()=>{
      off();
      reject(new assert.AssertionError({message:`${label} must retire the verdict`,actual:observer.valid(),expected:false,operator:'strictEqual'}));
    },timeoutMs);
    const off=connection.subscribe(()=>{
      if(!observer.valid()){clearTimeout(timer);off();resolve();}
    });
    if(!observer.valid()){clearTimeout(timer);off();resolve();}
  });
};
real('MP-11 real Chrome: every layout-changing signal reaches the observer, scrolling alone does not',async t=>{
  const browser=await launch(t.signal);
  try{
    const {connection,sessionId,page}=browser;
    await page(`document.body.style.margin='0';document.body.innerHTML='<div style="height:2000px">tall</div>';`);
    const observer=await observeLayout(connection,sessionId,()=>0);
    assert.ok(observer,'the observer installs in the real page');
    await afterRenderFrame(page); // ResizeObserver reports the initial observation on the first frame
    const confirm=async()=>{await observer.confirm(async()=>true);assert.equal(observer.valid(),true);};
    const triggers={
      'DOM mutation':()=>page(`document.body.append(document.createElement('p'))`),
      'attribute change':()=>page(`document.body.setAttribute('data-x','1')`),
      'text change':()=>page(`document.body.firstChild.firstChild.data='changed'`),
      'window resize':()=>connection.send('Emulation.setDeviceMetricsOverride',{width:701,height:500,deviceScaleFactor:1,mobile:false},sessionId),
      'pinch scale (visual viewport)':()=>connection.send('Emulation.setPageScaleFactor',{pageScaleFactor:1.5},sessionId),
      'stylesheet-only layout change (no DOM mutation)':()=>page(`(()=>{const s=new CSSStyleSheet();s.replaceSync('body{width:640px;height:3000px}');document.adoptedStyleSheets=[...document.adoptedStyleSheets,s];})()`),
      'CSS transition':()=>page(`(()=>{const e=document.createElement('i');e.style.cssText='display:block;width:1px;transition:width 30ms';document.body.append(e);})()`),
      'font load':()=>page(`(async()=>{const f=new FontFace('observer-probe','local("Arial"), local("DejaVu Sans"), local("Liberation Sans")');document.fonts.add(f);await f.load();document.fonts.dispatchEvent?.call(document.fonts,new Event('loadingdone'));})()`),
    };
    for(const [name,trigger]of Object.entries(triggers)){
      await afterRenderFrame(page); // let the previous trigger's rendering frame (ResizeObserver) finish and drain its CDP reports
      await confirm();
      await afterRenderFrame(page); // full idle Chrome frame: any unprompted observer report retires the verdict
      assert.equal(observer.valid(),true,`${name}: nothing happened yet`);
      const retired=waitForRetire(connection,observer,name);
      await trigger();
      await retired;
      assert.equal(observer.valid(),false,`${name} must retire the verdict`);
    }
    await afterRenderFrame(page);await confirm();
    await page(`scrollTo(0,500)`);await afterRenderFrame(page);
    await page(`scrollTo(0,900)`);await afterRenderFrame(page);
    assert.equal(observer.valid(),true,'scrolling alone cannot change the layout viewport');
    const navigated=waitForRetire(connection,observer,'navigation');
    await connection.send('Page.navigate',{url:'data:text/html,<p>next'},sessionId);
    await navigated;
    assert.equal(observer.valid(),false,'navigation retires the observer');
    observer.close();
  }finally{await browser.close();}
});
real('MP-11 real Chrome: close disconnects every page-side observer and listener',async t=>{
  const browser=await launch(t.signal);
  try{
    const {connection,sessionId,page}=browser;
    await page(`document.body.innerHTML='<p>x</p>'`);
    // The binding stays installed, so any observer that survives close() would still reach Node.
    const keepBinding={...connection,send:(method,...rest)=>method==='Runtime.removeBinding'?Promise.resolve({}):connection.send(method,...rest)};
    const reports=[];connection.subscribe(m=>{if(m.method==='Runtime.bindingCalled')reports.push(m);});
    const observer=await observeLayout(keepBinding,sessionId,()=>0);
    const firstReport=new Promise((resolve,reject)=>{
      const timer=setTimeout(()=>{off();reject(new assert.AssertionError({message:'the live observer reports',actual:reports.length,expected:1,operator:'>'}));},5000);
      const off=connection.subscribe(m=>{if(m.method==='Runtime.bindingCalled'){clearTimeout(timer);off();resolve();}});
    });
    await page(`document.body.append(document.createElement('b'))`);
    await firstReport;
    await afterRenderFrame(page);
    assert.ok(reports.length>0,'the live observer reports');
    observer.close();await afterRenderFrame(page);reports.length=0;
    await page(`document.body.append(document.createElement('i'));document.body.style.width='500px';dispatchEvent(new Event('resize'));document.fonts.dispatchEvent(new Event('loadingdone'))`);
    await afterRenderFrame(page);
    assert.equal(reports.length,0,'no page-side observer fired after close');
  }finally{await browser.close();}
});
real('MP-11 real Chrome: an install that throws midway leaves no page-side observer behind',async t=>{
  const browser=await launch(t.signal);
  try{
    const {page}=browser;
    const res=await page(`(()=>{
      globalThis.hits=0;globalThis.cxb=()=>{globalThis.hits++;};
      MutationObserver=class{observe(){throw Error('boom');}disconnect(){}};
      let thrown=false;try{${observerSource('cxb')}}catch{thrown=true;}
      return thrown;})()`);
    assert.equal(res.result.value,true,'the poisoned install throws');
    await page(`dispatchEvent(new Event('resize'));document.fonts.dispatchEvent(new Event('loadingdone'));document.body.style.width='400px'`);
    await afterRenderFrame(page);
    assert.equal((await page(`globalThis.hits`)).result.value,0,'no listener or observer survived the failed install');
    assert.equal((await page(`typeof globalThis.cxbStop`)).result.value,'undefined');
  }finally{await browser.close();}
});
real('MP-11 real Chrome: the observer world is invisible to page scripts',async t=>{
  const browser=await launch(t.signal);
  try{
    const {connection,sessionId,page}=browser;
    const observer=await observeLayout(connection,sessionId,()=>0);
    const names=(await page(`Object.getOwnPropertyNames(globalThis).filter(n=>/charioxLayout/i.test(n)).join()`)).result.value;
    assert.equal(names,'','the binding is not exposed to the page main world');
    assert.ok(observerSource('x').includes('globalThis["x"]'));
    observer.close();
  }finally{await browser.close();}
});
