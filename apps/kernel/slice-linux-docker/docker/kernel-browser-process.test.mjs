// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MD-DISPLAY-04: repeated failed browser recovery settles its real owned Xvfb.
import test from 'node:test';
import assert from 'node:assert/strict';
import {chmod,mkdir,mkdtemp,readdir,rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {LinuxOwnedDesktop} from './linux-owned-desktop.mjs';
import {HostChromium} from './kernel-browser-process.mjs';
import {OwnedDisplay,ownsDisplay} from './kernel-browser-owned-display.mjs';
import {policyNamespaceAvailable} from './kernel-browser-linux.mjs';
import {pageBound,chromeBandHeight} from './kernel-browser-geometry.mjs';

// A started browser sees its root as /tmp and never the App storage, which the kernel keeps outside that root.
// So a test that starts one keeps root, browser and storage side by side, and not below the real /tmp.
const launchFolders=async name=>{
 const all=await mkdtemp(`/var/tmp/chariox-${name}-`),[root,bin,storage]=['browser','bin','app-wasm-state-test'].map(part=>path.join(all,part));
 await chmod(all,0o755);await mkdir(root,{mode:0o700});await mkdir(bin);await mkdir(storage,{mode:0o700});
 return {root,bin,storage,remove:()=>rm(all,{recursive:true,force:true})};
};

test('MP-08/MP-10 the kernel browser screen fits its largest page and Chrome band',{skip:process.platform!=='linux'},()=>{
 // Isolate from runner CHARIOX_KERNEL_BROWSER_HEADLESS=1: this checks headed desktop sizing without starting a screen.
 const host=new HostChromium('/unstarted',{environment:{}});
 // The owned desktop holds the largest headed page (its per-side bound) and Chrome's band above it.
 assert.deepEqual(host.desktop.size,{width:pageBound.headed.side,height:pageBound.headed.side+chromeBandHeight});
 assert.equal(host.scale,1,'screen capacity never selects DSF2 rendering');
});
// MP-08/MP-11 union seam (2026-10-15): the bounded TMPDIR (/proc/<kernel pid>/fd/<n>) cannot be opened
// from Chromium's private policy namespace, so every managed launch aborted ("Failed to create socket directory").
const chromium=process.env.CHARIOX_TEST_CHROMIUM;
test('MP-08/MP-11 managed Chromium starts with its singleton in the held private directory',
 {skip:!chromium||process.platform!=='linux'||process.getuid()===0||!policyNamespaceAvailable()?'needs CHARIOX_TEST_CHROMIUM, a non-root Linux user and the policy namespace':false},async()=>{
 const {root,storage,remove}=await launchFolders('managed-launch');
 const host=new HostChromium(root,{appStorageRoot:storage,environment:{...process.env,CHARIOX_KERNEL_BROWSER_EXECUTABLE:chromium,CHARIOX_KERNEL_BROWSER_HEADLESS:'1'}});
 try{
  const connection=await host.start();
  assert.equal(host.policy,'managed');
  assert.match((await connection.send('Browser.getVersion')).product,/Chrome/);
  assert((await readdir(root)).some(name=>/^(com\.google\.Chrome|org\.chromium\.Chromium)\./.test(name)),'singleton socket directory in the private directory');
 }finally{await host.stop();await remove();}
});
test('MP-08/MP-11 native window ownership selects the CDP browser only from verified descendants',async()=>{
 const {ownedBrowserPid}=await import('./kernel-browser-process.mjs');
 assert.equal(typeof ownedBrowserPid,'function');
 const processInfo=[{type:'browser',id:42},{type:'renderer',id:43}],owned=[{pid:41},{pid:42},{pid:43}];
 assert.equal(ownedBrowserPid(processInfo,owned),42,'the supervisor PID41 owns no Chromium window');
 for(const candidates of [[],[{type:'browser',id:99}],[{type:'browser',id:1}],[{type:'browser',id:42},{type:'browser',id:43}]])
  assert.throws(()=>ownedBrowserPid(candidates,owned),/owned browser PID/);
});
test('MP-08/MP-10 production Chromium exposes its shared desktop to native capture',{skip:process.platform!=='linux'},async()=>{
 const root=await mkdtemp(tmpdir()+'/chariox-desktop-native-binding-'),getuid=process.getuid;
 process.getuid=()=>1000;
 const host=new HostChromium(root,{appStorageRoot:path.join(root,"app-wasm-state-test"),environment:{CHARIOX_KERNEL_BROWSER_EXECUTABLE:'/bin/false'}});
 let linked=false;
 const desktop={runtime:root,binding:()=>({environment:{PATH:process.env.PATH}}),start:async()=>({environment:{PATH:process.env.PATH}}),
  recordOwned:async()=>{linked=host.display===desktop},stop:async()=>{},close:async()=>{}};
 host.desktop=desktop;
 try{await assert.rejects(host.start(),/host Chromium launch failed/);assert(linked,'native capture must use the desktop that launched Chromium');}
 finally{process.getuid=getuid;await host.stop();await rm(root,{recursive:true,force:true});}
});
test('MD-DISPLAY recovering an exited browser closes the previous X server before a failed restart',{skip:process.platform!=='linux'},async()=>{
 const root=await mkdtemp(tmpdir()+'/chariox-md-recovery-');
 const host=new HostChromium(root,{appStorageRoot:path.join(root,"app-wasm-state-test"),environment:{CHARIOX_KERNEL_BROWSER_EXECUTABLE:'/nonexistent/md-browser',CHARIOX_KERNEL_BROWSER_DISPLAY:'1'}});
 const displays=[];
 try{
  for(let n=0;n<3;n++){
   const display=new OwnedDisplay(root);displays.push(display);await display.start();assert.equal(ownsDisplay(display),true);
   host.display=display;host.child={pid:undefined,exitCode:1,signalCode:null};
   await assert.rejects(host.start(),/install native Chromium|root Chromium/);
   assert.equal(ownsDisplay(display),false,'the old owned X server must settle even when recovery cannot launch Chromium');
   assert.equal(host.display,null);
  }
 }finally{await host.stop();for(const display of displays)await display.close();await rm(root,{recursive:true,force:true})}
});

test('MP-08/MP-10/MP-11 the pipe-controlled browser does not announce automation to pages',async()=>{
 const {launchArguments}=await import('./kernel-browser-process.mjs');
 for(const display of [false,true]){
  const args=launchArguments('/private',false,display);
  assert(args.includes('--disable-blink-features=AutomationControlled'),'navigator.webdriver must stay false');
  assert(!args.includes('--enable-automation'));
 }
});

test('MP-08/MP-10 source browser keeps normal animation cadence rather than outrunning capture',async()=>{
 const {launchArguments}=await import('./kernel-browser-process.mjs');
 assert(!launchArguments('/private',false,true).includes('--disable-frame-rate-limit'));
});

// MP-08/MP-10/MP-11: after an unclean kernel stop Chromium's crash-restore
// bubble covered the page in the owned window, so native attestation refused
// the window until a click dismissed it. The host restores tabs itself.
test('MP-08/MP-10 relaunch after an unclean stop shows no crash-restore bubble',async()=>{
 const {launchArguments}=await import('./kernel-browser-process.mjs');
 for(const display of [false,true]){
  const args=launchArguments('/private',false,display);
  assert(args.includes('--hide-crash-restore-bubble'));
  assert(!args.includes('--disable-session-crashed-bubble'),'obsolete switch: Chromium ignores it');
 }
});

// Chromium 137+ gives WebGL no software fallback on a host without a usable GPU
// unless SwiftShader is opted in; without it getContext("webgl") returns null.
test('kernel browser renders WebGL in software on hosts without a GPU',async()=>{
 const {launchArguments}=await import('./kernel-browser-process.mjs');
 for(const [headless,display] of [[false,false],[false,true],[true,false]])
  assert(launchArguments('/private',headless,display).includes('--enable-unsafe-swiftshader'));
});

// MP-08/MP-10: LCD stripes are tied to a physical panel, whereas these
// captured pixels are shown on arbitrary remote panels at either DPR.
test('MP-08/MP-10 remote display requests grayscale text antialiasing while ordinary browser launch stays native',async()=>{
 const {launchArguments}=await import('./kernel-browser-process.mjs');
 assert(launchArguments('/private',false,true).includes('--disable-lcd-text'));
 assert(!launchArguments('/private',false,false).includes('--disable-lcd-text'));
});

// MP-08/MP-10/MP-11: physical browser scale stays independent of the
// negotiated page raster. Both clients must attest the same bounded window.
test('MP-10 host display renders at the geometry density for negotiated DPR1/2 pages',async()=>{
 const {launchArguments,HostChromium}=await import('./kernel-browser-process.mjs');
 const {displayGeometry}=await import('./kernel-browser-geometry.mjs');
 const chromium=new HostChromium('/private');
 assert.equal(chromium.scale,chromium.desktop?1:displayGeometry.dpr);
 assert(launchArguments('/private',false,true,2).includes('--force-device-scale-factor=2'));
});

// MP-08/MP-10/MP-11 review #1001 P2: an ambient desktop cannot replace a failed private renderer.
test('MP-11 headed mirror refuses an unavailable private display before spawning Chromium',{skip:process.platform!=='linux'}, async()=>{
 const root=await mkdtemp(tmpdir()+'/chariox-md-display-refusal-');
 const start=LinuxOwnedDesktop.prototype.start,uid=process.getuid;
 process.getuid=()=>2100; // Supplementary policy seam; no real browser is launched.
 LinuxOwnedDesktop.prototype.start=async()=>{throw Error('MD-DISPLAY: owned X server unavailable')};
 const host=new HostChromium(root,{appStorageRoot:path.join(root,"app-wasm-state-test"),environment:{CHARIOX_KERNEL_BROWSER_EXECUTABLE:'/bin/true',CHARIOX_KERNEL_BROWSER_MIRROR:'1',CHARIOX_KERNEL_BROWSER_DISPLAY:'0',CHARIOX_KERNEL_BROWSER_HEADLESS:'0',DISPLAY:':77',XAUTHORITY:'/ambient',WAYLAND_DISPLAY:'wayland-0'}});
 try{await assert.rejects(host.start(),/owned X server unavailable/);assert.equal(host.child,null,'ambient display must not launch a browser');assert.equal(host.display,null);}
 finally{LinuxOwnedDesktop.prototype.start=start;process.getuid=uid;await host.stop();await rm(root,{recursive:true,force:true})}
});
// MP-08/MP-10/MP-11 (BROWSER-UX-14): the native band shows no dead-end sign-in chip
// (sign-in is policy-blocked); evidence r4/strip a-ExplicitBrowserSigninUIOnDesktop.png.
test('the owned window has no "Sign in to Chrome?" chip in its band', async () => {
 const {launchArguments}=await import('./kernel-browser-process.mjs');
 assert(launchArguments('/private',false,true).includes('--disable-features=ExplicitBrowserSigninUIOnDesktop,SigninPromoOnAvatarPill'));
});

test('MP-08/MP-10 browser-only stop preserves a healthy shared desktop',async()=>{
 const root=await mkdtemp(tmpdir()+'/chariox-browser-only-stop-');
 const host=new HostChromium(root);let browserStops=0,desktopStops=0;
 const desktop={isLive:()=>true,binding:()=>({}),stopBrowser:async()=>{browserStops++},stop:async()=>{desktopStops++},close:async()=>{desktopStops++}};
 host.desktop=desktop;host.display=desktop;
 try{
  await host.stop(undefined,{preserveDesktop:true});
  assert.equal(browserStops,1);assert.equal(desktopStops,0);assert.equal(host.display,desktop);
 }finally{await host.stop();await rm(root,{recursive:true,force:true});}
});

test('MP-08/MP-10 browser death closes CDP while its supervisor remains alive',{skip:process.platform!=='linux'},async()=>{
 const {spawn}=await import('node:child_process');
 const {once}=await import('node:events');
 const {processIdentity}=await import('./linux-owned-process.mjs');
 const child=spawn(process.execPath,['-e','setTimeout(()=>{},30000)']);
 assert(Number.isSafeInteger(child.pid)&&child.pid>1);
 const host=new HostChromium('/unused');let closed=0;
 const connection={close:async()=>{closed++}};host.connection=connection;
 try{
  const identity=await processIdentity(child.pid);assert(identity);
  host.watchBrowserProcess(connection,identity,{interval:10});
  const exited=once(child,'exit');child.kill('SIGTERM');await exited;
  for(let i=0;i<100&&closed===0;i++)await new Promise(resolve=>setTimeout(resolve,10));
  assert.equal(closed,1,'the actual browser death retires the held CDP pipe');
 }finally{host.stopWatchingBrowser?.();if(child.exitCode===null&&child.signalCode===null)child.kill('SIGTERM');}
});

test('MP-08/MP-10 an old browser death check cannot close a replacement',async()=>{
 const host=new HostChromium('/unused');let resolveAlive,closed=0;
 const old={close:async()=>{closed++}},replacement={close:async()=>{closed++}};
 host.connection=old;
 try{
  host.watchBrowserProcess(old,{pid:42,started:'old'},{interval:1,alive:()=>new Promise(resolve=>{resolveAlive=resolve})});
  while(!resolveAlive)await new Promise(resolve=>setTimeout(resolve,1));
  host.connection=replacement;host.stopWatchingBrowser();resolveAlive(false);
  await new Promise(resolve=>setTimeout(resolve,10));assert.equal(closed,0);
 }finally{host.stopWatchingBrowser?.();}
});

// MP-08/MP-10: github.com's hero video is HEVC only; Linux Chrome has no software HEVC decoder and keeps VA-API off by
// default, so a host that can decode in hardware must launch with it, and a host that cannot launches unchanged.
test('MP-08/MP-10 a Linux host with a usable VA-API render node launches the browser with hardware video decode',async()=>{
 const {launchArguments}=await import('./kernel-browser-process.mjs');
 const {videoDecodeArguments}=await import('./kernel-browser-linux.mjs');
 const host=(files,denied=[])=>({readdirSync:directory=>{if(!files[directory])throw Object.assign(new Error('ENOENT'),{code:'ENOENT'});return files[directory]},accessSync:file=>{if(denied.includes(file))throw Object.assign(new Error('EACCES'),{code:'EACCES'})}});
 const gpu={'/dev/dri':['by-path','card0','renderD128'],'/usr/lib/x86_64-linux-gnu/dri':['iHD_drv_video.so']};
 const decode=videoDecodeArguments({},host(gpu));
 assert.deepEqual(decode,['--enable-features=AcceleratedVideoDecodeLinuxGL']);
 assert(launchArguments('/private',false,true,1,decode).includes('--enable-features=AcceleratedVideoDecodeLinuxGL,OverlayScrollbar'));
 for(const [files,denied,environment] of [
  [{'/dev/dri':['by-path','card0'],'/usr/lib/x86_64-linux-gnu/dri':['iHD_drv_video.so']},[],{}], // a display controller without a render node
  [gpu,['/dev/dri/renderD128'],{}], // a render node this user cannot open
  [{'/dev/dri':['renderD128']},[],{}], // no VA-API driver
  [gpu,[],{LIBVA_DRIVERS_PATH:'/opt/empty'}], // the configured driver path has none
 ])assert.deepEqual(videoDecodeArguments(environment,host(files,denied)),[]);
 assert.deepEqual(launchArguments('/private',false,true).filter(arg=>arg.startsWith('--enable-features')),['--enable-features=OverlayScrollbar'],'the default launch only adds overlay scrollbars');
});
// 2026-11-13 (elpais.com in the Room Browser view): classic Linux scrollbars take 15 px, so a banner or ad sized to 100vw overflowed the
// window by a gutter: the page scrolled sideways with nothing there and the ad's close control sat under the vertical bar.
test('MP-08/10/11 the browser launches with overlay scrollbars in one --enable-features flag, with or without hardware decode',async()=>{
 const {launchArguments}=await import('./kernel-browser-process.mjs');
 for(const headless of [false,true])for(const display of [false,true]){
  assert.deepEqual(launchArguments('/p',headless,display).filter(arg=>arg.startsWith('--enable-features')),['--enable-features=OverlayScrollbar']);
  assert.deepEqual(launchArguments('/p',headless,display,1,['--enable-features=AcceleratedVideoDecodeLinuxGL']).filter(arg=>arg.startsWith('--enable-features')),['--enable-features=AcceleratedVideoDecodeLinuxGL,OverlayScrollbar']);
 }
});
// 2026-10-31: on a Mac the kernel browser was a headed Chrome window on the person's desktop (nothing captures it there).
test('the kernel browser is headless on macOS whatever the environment says, and only the Linux owned desktop shows a window',async()=>{
 const {headlessLaunch}=await import('./kernel-browser-process.mjs');
 assert.equal(headlessLaunch('darwin',{}),true);
 assert.equal(headlessLaunch('darwin',{CHARIOX_KERNEL_BROWSER_HEADLESS:'0'}),true);
 assert.equal(headlessLaunch('linux',{}),false,'Linux keeps its owned desktop');
 assert.equal(headlessLaunch('linux',{CHARIOX_KERNEL_BROWSER_HEADLESS:'1'}),true);
 assert.throws(()=>headlessLaunch('win32',{}),/Linux and macOS only/,'Windows never launches a browser');
});

test('1127 only the private Linux desktop avoids the login keyring',async()=>{
 const {launchArguments}=await import('./kernel-browser-process.mjs');
 for(const headless of [false,true])for(const owned of [false,true]){
  const args=launchArguments('/private',headless,true,1,[],[],owned);
  assert.deepEqual(args.filter(arg=>arg.startsWith('--password-store')),owned&&!headless?['--password-store=basic']:[]);
  assert(!args.includes('--no-sandbox'));
 }
});

test('MP-08/10/11 every launch flag states what a page can observe of it',async()=>{
 const {launchArguments,launchFlagVisibility}=await import('./kernel-browser-process.mjs');
 const {headlessIdentityArguments}=await import('./kernel-browser-identity.mjs');
 const macos=await import('./kernel-browser-macos.mjs');
 const used=new Set();
 for(const headless of [false,true])for(const display of [false,true])for(const extraDisable of [[],macos.disableFeatures()])
  for(const arg of launchArguments('/p',headless,display,2,['--enable-features=AcceleratedVideoDecodeLinuxGL'],headlessIdentityArguments('linux',155),!headless,extraDisable))used.add(arg.split('=')[0]);
 used.delete('about:blank');
 const unlisted=[...used].filter(flag=>!(flag in launchFlagVisibility));
 assert.deepEqual(unlisted,[],'a new launch flag must say what pages can observe of it (launchFlagVisibility) and be covered by the signal test');
 const stale=Object.keys(launchFlagVisibility).filter(flag=>!used.has(flag));
 assert.deepEqual(stale,[],'a removed launch flag must leave the table');
});

// Chromium's namespace has a /tmp of its own: a stand-in browser there is not found, one here is.
const browserParent='/var/tmp';
// MP-08/MP-10 (transport3, 2026-11-13): on a busy host a cold Chromium answered its first CDP
// command after more than five seconds, the request bound of a running browser, so the first
// Browser open failed with browser_startup_timeout although the next attempt started fine.
test('MP-08/MP-10 a cold browser that answers its first command slowly still starts',async()=>{
 const {writeFile,chmod}=await import('node:fs/promises');
 const {root,bin,storage,remove}=await launchFolders('slow-cold-start'),getuid=process.getuid,browser=path.join(bin,'slow-browser');
 await writeFile(browser,`#!${process.execPath}
const fs=require('node:fs');
if(process.argv.includes('--version')){console.log('Google Chrome 155.0.8059.79');process.exit(0)}
const out=fs.createWriteStream(null,{fd:4});let buffer='';
fs.createReadStream(null,{fd:3}).on('data',chunk=>{buffer+=chunk;let end;while((end=buffer.indexOf('\\0'))>=0){const {id,method}=JSON.parse(buffer.slice(0,end));buffer=buffer.slice(end+1);
 const result=method==='SystemInfo.getProcessInfo'?{processInfo:[{type:'browser',id:process.pid}]}:{product:'Chrome/155.0.8059.79'};
 setTimeout(()=>out.write(JSON.stringify({id,result})+'\\0'),method==='Browser.getVersion'?6500:0)}});
setInterval(()=>{},1000);
`);await chmod(browser,0o755);await chmod(bin,0o755);
 process.getuid=()=>1000;
 const host=new HostChromium(root,{appStorageRoot:storage,environment:{...process.env,CHARIOX_KERNEL_BROWSER_EXECUTABLE:browser,CHARIOX_KERNEL_BROWSER_HEADLESS:'1'}});
 host.desktop=null;
 try{
  const connection=await host.start();
  assert.match((await connection.send('Browser.getVersion',{},undefined,{timeoutMs:10_000})).product,/Chrome/);
 }finally{process.getuid=getuid;await host.stop();await remove();}
});

test('Row 954: HostChromium logs sanitized exit signal and fatal location on unexpected crash but not on intentional stop',async()=>{
 const {writeFile,chmod}=await import('node:fs/promises');
 const {root,bin,storage,remove}=await launchFolders('exit-reason');
 const getuid=process.getuid,origWrite=process.stderr.write.bind(process.stderr);
 const logged=[];
 process.stderr.write=(chunk,...rest)=>{const text=String(chunk);if(text.includes('CHARIOX-LOG '))logged.push(text.trim());return origWrite(chunk,...rest);};
 const browser=path.join(bin,'crashing-browser');
 await writeFile(browser,`#!${process.execPath}
const fs=require('node:fs');
if(process.argv.includes('--version')){console.log('Google Chrome 155.0.8059.79');process.exit(0)}
const out=fs.createWriteStream(null,{fd:4});let buffer='';
fs.createReadStream(null,{fd:3}).on('data',chunk=>{buffer+=chunk;let end;while((end=buffer.indexOf('\\0'))>=0){const {id,method}=JSON.parse(buffer.slice(0,end));buffer=buffer.slice(end+1);
 if(method==='Browser.close'){process.exit(0);}
 if(method==='Crash.now'){process.stderr.write('[1:1:1207/150000:FATAL:chrome/browser/signin/dice.cc:42] Check failed: secret-canary https://secret.invalid\\n');process.kill(process.pid,'SIGABRT');}
 out.write(JSON.stringify({id,result:{product:'Chrome/155.0.8059.79'}})+'\\0');}});
setInterval(()=>{},1000);
`);await chmod(browser,0o755);await chmod(bin,0o755);
 process.getuid=()=>1000;
 const host=new HostChromium(root,{appStorageRoot:storage,environment:{...process.env,CHARIOX_KERNEL_BROWSER_EXECUTABLE:browser,CHARIOX_KERNEL_BROWSER_HEADLESS:'1'}});
 host.desktop=null;
 try{
  // 1. Intentional stop never logs unexpected browser_exited.
  const first=await host.start();
  await host.stop(first);
  assert.equal(logged.some(l=>l.includes('browser_exited')),false,'intentional stop must not log unexpected exit');

  // 2. Unexpected crash logs cause, signal and Chromium source file:line without leaking secrets.
  const second=await host.start();
  await assert.rejects(second.send('Crash.now'));
  const exitInfo=await host.awaitExitInfo(1000,second);
  assert.equal(exitInfo?.cause,'browser_crashed_sigabrt');
  assert.equal(exitInfo?.signal,'SIGABRT');
  assert.equal(exitInfo?.fatalLocation,'chrome/browser/signin/dice.cc:42');
  const exitLog=logged.find(l=>l.includes('CHARIOX-LOG browser_exited '));
  assert.ok(exitLog,`expected CHARIOX-LOG browser_exited, got: ${JSON.stringify(logged)}`);
  assert.match(exitLog,/cause=browser_crashed_sigabrt/);
  assert.match(exitLog,/signal=SIGABRT/);
  assert.match(exitLog,/fatal=chrome\/browser\/signin\/dice\.cc:42/);
  assert.equal(exitLog.includes('secret-canary'),false,'never log raw stderr message');
  assert.equal(exitLog.includes('secret.invalid'),false,'never log URLs from stderr');
 }finally{
  process.stderr.write=origWrite;process.getuid=getuid;
  await host.stop();await remove();
 }
});

test('Row 954: HostChromium logs browser_exited at most once even if Chrome exits long after CDP pipe closes',async()=>{
 const {writeFile,chmod}=await import('node:fs/promises');
 const {root,bin,storage,remove}=await launchFolders('exit-once');
 const getuid=process.getuid,origWrite=process.stderr.write.bind(process.stderr);
 const logged=[];
 process.stderr.write=(chunk,...rest)=>{const text=String(chunk);if(text.includes('CHARIOX-LOG browser_exited '))logged.push(text.trim());return origWrite(chunk,...rest);};
 const browser=path.join(bin,'slow-exit-browser');
 await writeFile(browser,`#!${process.execPath}
const fs=require('node:fs');
if(process.argv.includes('--version')){console.log('Google Chrome 155.0.8059.79');process.exit(0)}
const out=fs.createWriteStream(null,{fd:4});let buffer='';
fs.createReadStream(null,{fd:3}).on('data',chunk=>{buffer+=chunk;let end;while((end=buffer.indexOf('\\0'))>=0){const {id,method}=JSON.parse(buffer.slice(0,end));buffer=buffer.slice(end+1);
 if(method==='Drop.pipe'){out.end();setTimeout(()=>process.kill(process.pid,'SIGABRT'),550);return;}
 out.write(JSON.stringify({id,result:{product:'Chrome/155.0.8059.79'}})+'\\0');}});
setInterval(()=>{},1000);
`);await chmod(browser,0o755);await chmod(bin,0o755);
 process.getuid=()=>1000;
 const host=new HostChromium(root,{appStorageRoot:storage,environment:{...process.env,CHARIOX_KERNEL_BROWSER_EXECUTABLE:browser,CHARIOX_KERNEL_BROWSER_HEADLESS:'1'}});
 host.desktop=null;
 try{
  const conn=await host.start();
  await assert.rejects(conn.send('Drop.pipe'));
  await host.awaitExitInfo(1500,conn);
  assert.equal(logged.length,1,`expected exactly one browser_exited log line, got: ${JSON.stringify(logged)}`);
 }finally{
  process.stderr.write=origWrite;process.getuid=getuid;
  await host.stop();await remove();
 }
});

test('ordinary hidden tabs rely on Chrome native throttling instead of global disable-backgrounding flags',async()=>{
 const {launchArguments,launchFlagVisibility}=await import('./kernel-browser-process.mjs');
 for(const [headless,display] of [[true,false],[false,false],[false,true]]){
  const args=launchArguments('/private',headless,display);
  for(const flag of ['--disable-renderer-backgrounding','--disable-background-timer-throttling','--disable-backgrounding-occluded-windows']){
   assert.ok(!args.includes(flag),`unexpected global ${flag} for headless=${headless} display=${display}`);
   assert.equal(Object.hasOwn(launchFlagVisibility,flag),false,`retired ${flag} must leave launchFlagVisibility`);
  }
 }
});

test('row 532: HostChromium installs screenshot presentationFence on non-desktop OwnedDisplay',async()=>{
 const {writeFile,chmod}=await import('node:fs/promises');
 const {root,bin,storage,remove}=await launchFolders('owned-fence');
 const getuid=process.getuid;
 const browser=path.join(bin,'owned-display-browser');
 await writeFile(browser,`#!${process.execPath}
const fs=require('node:fs');
if(process.argv.includes('--version')){console.log('Google Chrome 155.0.8059.79');process.exit(0)}
const out=fs.createWriteStream(null,{fd:4});let buffer='';
fs.createReadStream(null,{fd:3}).on('data',chunk=>{buffer+=chunk;let end;while((end=buffer.indexOf('\\0'))>=0){const {id}=JSON.parse(buffer.slice(0,end));buffer=buffer.slice(end+1);
 out.write(JSON.stringify({id,result:{product:'Chrome/155.0.8059.79'}})+'\\0');}});
setInterval(()=>{},1000);
`);await chmod(browser,0o755);await chmod(bin,0o755);
 process.getuid=()=>1000;
 const env={...process.env,CHARIOX_KERNEL_BROWSER_EXECUTABLE:browser,CHARIOX_KERNEL_BROWSER_HEADLESS:'0',CHARIOX_KERNEL_BROWSER_DISPLAY:'1'};
 delete env.DISPLAY;delete env.XAUTHORITY;
 const host=new HostChromium(root,{appStorageRoot:storage,environment:env});
 host.desktop=null;
 try{
  const conn=await host.start();
  assert.ok(host.display,'non-desktop OwnedDisplay started');
  assert.ok(conn.presentationFence,'OwnedDisplay must install screenshot presentationFence on CDP connection');
 }finally{
  process.getuid=getuid;
  await host.stop();await remove();
 }
});

test('Row 846: macOS disables MacAppCodeSignClone in one merged --disable-features flag while Linux stays unchanged',async()=>{
 const {launchArguments}=await import('./kernel-browser-process.mjs');
 const macos=await import('./kernel-browser-macos.mjs');
 const linux=await import('./kernel-browser-linux.mjs');
 assert.deepEqual(macos.disableFeatures(),['MacAppCodeSignClone']);
 assert.deepEqual(linux.disableFeatures(),[]);
 assert.deepEqual(
  launchArguments('/private',true,false,1,[],[],false,macos.disableFeatures()).filter(arg=>arg.startsWith('--disable-features')),
  ['--disable-features=MacAppCodeSignClone'],
 );
 assert.deepEqual(
  launchArguments('/private',true,true,2,[],[],false,macos.disableFeatures()).filter(arg=>arg.startsWith('--disable-features')),
  ['--disable-features=ExplicitBrowserSigninUIOnDesktop,SigninPromoOnAvatarPill,MacAppCodeSignClone'],
 );
 assert.deepEqual(
  launchArguments('/private',false,false,1,[],[],false,linux.disableFeatures()).filter(arg=>arg.startsWith('--disable-features')),
  [],
 );
 assert.deepEqual(
  launchArguments('/private',false,true,1,[],[],false,linux.disableFeatures()).filter(arg=>arg.startsWith('--disable-features')),
  ['--disable-features=ExplicitBrowserSigninUIOnDesktop,SigninPromoOnAvatarPill'],
 );
});

test('Row 846: resolveTranslocationDir only accepts macOS per-user /var/folders/.../T sibling X',async()=>{
 const {resolveTranslocationDir}=await import('./kernel-browser-macos.mjs');
 assert.equal(
  await resolveTranslocationDir({},async()=>({stdout:'/var/folders/c4/ygf_t4gn0tx0k1y1hm32hh6w00b_4p/T/\n'})),
  '/var/folders/c4/ygf_t4gn0tx0k1y1hm32hh6w00b_4p/X',
 );
 assert.equal(
  await resolveTranslocationDir({},async()=>({stdout:'/private/var/folders/ab/cd123/T\n'})),
  '/private/var/folders/ab/cd123/X',
 );
 assert.equal(
  await resolveTranslocationDir({TMPDIR:'/var/folders/ab/cd123/T/'},async()=>{throw new Error('no getconf')}),
  '/var/folders/ab/cd123/X',
 );
 for(const bad of ['/tmp/chariox','/var/folders/ab/cd123/T/../etc','/var/folders/ab/T','/var/tmp/T','']){
  assert.equal(await resolveTranslocationDir({TMPDIR:bad},async()=>({stdout:bad})),null,`must reject ${bad}`);
 }
});

test('Row 846: pruneOrphanedCodeSignClones removes aged orphans and preserves live, fresh, cleanup-in-progress, symlink and foreign entries',async()=>{
 const {mkdir,symlink,utimes,writeFile,access}=await import('node:fs/promises');
 const {pruneOrphanedCodeSignClones}=await import('./kernel-browser-macos.mjs');
 const root=await mkdtemp(tmpdir()+'/chariox-r846-clones-');
 const xDir=path.join(root,'X');
 const sentinel=path.join(root,'outside-sentinel');
 const chromeDir=path.join(xDir,'com.google.Chrome.code_sign_clone');
 const chromiumDir=path.join(xDir,'org.chromium.Chromium.code_sign_clone');
 const foreignDir=path.join(xDir,'com.example.Other.code_sign_clone');
 const nowMs=Date.now()+24*3600_000;
 const fmtUtcLstart=ms=>{
  const d=new Date(ms);
  const w=['Sun','Mon','Tue','Wed','Thu','Fri','Sat'][d.getUTCDay()];
  const m=['Jan','Feb','Mar','Apr','May','Jun','Jul','Aug','Sep','Oct','Nov','Dec'][d.getUTCMonth()];
  const day=String(d.getUTCDate()).padStart(2,' ');
  const hh=String(d.getUTCHours()).padStart(2,'0');
  const mm=String(d.getUTCMinutes()).padStart(2,'0');
  const ss=String(d.getUTCSeconds()).padStart(2,'0');
  return `${w} ${m} ${day} ${hh}:${mm}:${ss} ${d.getUTCFullYear()}`;
 };
 const setAge=async(dir,ageMs)=>{const at=new Date(nowMs-ageMs);await utimes(dir,at,at);};
 const exists=async p=>{try{await access(p);return true;}catch{return false;}};
 try{
  await mkdir(sentinel,{recursive:true});
  await writeFile(path.join(sentinel,'keep.txt'),'important');
  await mkdir(chromeDir,{recursive:true});
  await mkdir(chromiumDir,{recursive:true});
  await mkdir(foreignDir,{recursive:true});

  const orphanChrome=path.join(chromeDir,'code_sign_clone.Orph01');
  const orphanChromium=path.join(chromiumDir,'code_sign_clone.Orph-2');
  const liveLstart=path.join(chromeDir,'code_sign_clone.Live01');
  const liveEtime=path.join(chromeDir,'code_sign_clone.Skew01');
  const freshClone=path.join(chromeDir,'code_sign_clone.New001');
  const activeCleanup=path.join(chromeDir,'code_sign_clone.Cln001');
  const symlinkClone=path.join(chromeDir,'code_sign_clone.Sym001');
  const wrongName=path.join(chromeDir,'code_sign_clone.short');
  const foreignClone=path.join(foreignDir,'code_sign_clone.For001');

  for(const dir of [orphanChrome,orphanChromium,liveLstart,liveEtime,freshClone,activeCleanup,wrongName,foreignClone]){
   await mkdir(dir,{recursive:true});
   await writeFile(path.join(dir,'marker'),'x');
  }
  await symlink(sentinel,symlinkClone);

  await setAge(orphanChrome,2*3600_000);       // 2 h old, no browser started near 04:00
  await setAge(orphanChromium,2*3600_000);     // 2 h old, no Chromium running
  await setAge(liveLstart,3*3600_000-5_000);   // created 5s after live Chrome lstart (03:00:00)
  await setAge(liveEtime,1*3600_000);          // matches live Chrome etime (01:00:00 -> 05:00:00)
  await setAge(freshClone,2*60_000);           // 2 min old (< 10 min grace)
  await setAge(activeCleanup,2*3600_000);      // 2 h old, active --type=code-sign-clone-cleanup helper
  await setAge(wrongName,2*3600_000);
  await setAge(foreignClone,2*3600_000);

  const psOutput=[
   `  501 01:00:00 ${fmtUtcLstart(nowMs-3*3600_000)} /Applications/Google Chrome.app/Contents/MacOS/Google Chrome --flag`,
   `  502 00:00:02 ${fmtUtcLstart(nowMs-2_000)} /Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper --type=code-sign-clone-cleanup --unique-temp-dir-suffix=Cln001`,
   '  503 1-02:03:04 Mon Dec  4 03:56:56 2026 /usr/sbin/syslogd',
   '  504 - - <defunct>',
   '    0 10-00:00:01 Fri Dec  4 00:00:00 2026',
  ].join('\n');

  // Non-darwin is a no-op.
  const linuxResult=await pruneOrphanedCodeSignClones({platform:'linux',translocationDir:xDir,now:()=>nowMs,runCommand:async()=>({stdout:psOutput})});
  assert.equal(linuxResult.removed,0);
  assert.equal(await exists(orphanChrome),true);

  // Failed ps fails closed (deletes nothing).
  const failPs=await pruneOrphanedCodeSignClones({platform:'darwin',translocationDir:xDir,now:()=>nowMs,runCommand:async()=>{throw new Error('ps failed')}});
  assert.equal(failPs.removed,0);
  assert.equal(await exists(orphanChrome),true);

  // Unparseable Chrome line fails closed even if other lines parse.
  const badChromeLine=await pruneOrphanedCodeSignClones({
   platform:'darwin',translocationDir:xDir,now:()=>nowMs,
   runCommand:async()=>({stdout:'  503 1-02:03:04 Mon Dec  4 03:56:56 2026 /usr/sbin/syslogd\n  505 bad-etime /Applications/Google Chrome.app/Contents/MacOS/Google Chrome'}),
  });
  assert.equal(badChromeLine.removed,0);
  assert.equal(await exists(orphanChrome),true);

  // Active cleanup helper without parseable suffix fails closed.
  const ambiguousCleanup=await pruneOrphanedCodeSignClones({
   platform:'darwin',translocationDir:xDir,now:()=>nowMs,
   runCommand:async()=>({stdout:'  502 00:00:02 Mon Dec 14 05:59:58 2026 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome Helper --type=code-sign-clone-cleanup'}),
  });
  assert.equal(ambiguousCleanup.removed,0);
  assert.equal(await exists(orphanChrome),true);

  // Zero-ms deadline budget stops cleanly without removing anything.
  const zeroBudget=await pruneOrphanedCodeSignClones({
   platform:'darwin',translocationDir:xDir,now:()=>nowMs,deadlineMs:0,
   runCommand:async()=>({stdout:psOutput}),
  });
  assert.equal(zeroBudget.removed,0);
  assert.equal(await exists(orphanChrome),true);

  // Real prune removes ONLY the two verified orphans.
  const result=await pruneOrphanedCodeSignClones({
   platform:'darwin',translocationDir:xDir,now:()=>nowMs,
   runCommand:async()=>({stdout:psOutput}),
  });
  assert.equal(result.removed,2);
  assert.equal(await exists(orphanChrome),false,'aged orphan Chrome clone must be removed');
  assert.equal(await exists(orphanChromium),false,'aged orphan Chromium clone must be removed');
  assert.equal(await exists(liveLstart),true,'live personal Chrome clone (lstart match) must be preserved');
  assert.equal(await exists(liveEtime),true,'live personal Chrome clone (etime skew match) must be preserved');
  assert.equal(await exists(freshClone),true,'fresh clone inside grace window must be preserved');
  assert.equal(await exists(activeCleanup),true,'clone with live cleanup helper must be preserved');
  assert.equal(await exists(symlinkClone),true,'symlink entry must never be removed or followed');
  assert.equal(await exists(path.join(sentinel,'keep.txt')),true,'symlink target outside X/ must stay intact');
  assert.equal(await exists(wrongName),true,'non-matching directory name must be preserved');
  assert.equal(await exists(foreignClone),true,'foreign bundle clone dir must be preserved');
 }finally{
  await rm(root,{recursive:true,force:true});
 }
});

test('Row 846: pruneOrphanedCodeSignClones bounds total foreground time across discovery, ps and slow removal',async()=>{
 const {mkdir,utimes,writeFile}=await import('node:fs/promises');
 const {pruneOrphanedCodeSignClones}=await import('./kernel-browser-macos.mjs');
 const root=await mkdtemp(tmpdir()+'/chariox-r846-deadline-');
 const xDir=path.join(root,'X');
 const chromeDir=path.join(xDir,'com.google.Chrome.code_sign_clone');
 const baseNow=Date.now()+24*3600_000;
 const setOld=async dir=>{const at=new Date(baseNow-2*3600_000);await utimes(dir,at,at);};
 try{
  await mkdir(chromeDir,{recursive:true});
  const orphan1=path.join(chromeDir,'code_sign_clone.Slow01');
  const orphan2=path.join(chromeDir,'code_sign_clone.Slow02');
  for(const dir of [orphan1,orphan2]){
   await mkdir(dir,{recursive:true});
   await writeFile(path.join(dir,'marker'),'x');
   await setOld(dir);
  }
  const psOutput='  503 1-02:03:04 Mon Dec  4 03:56:56 2026 /usr/sbin/syslogd';

  // 1. Elapsed discovery/ps time counts against the entry deadline and prevents removal from starting.
  let clock=baseNow;
  const removedDuringDiscoveryTimeout=[];
  const discoveryBounded=await pruneOrphanedCodeSignClones({
   platform:'darwin',
   translocationDir:xDir,
   now:()=>clock,
   deadlineMs:100,
   runCommand:async()=>{clock+=150;return {stdout:psOutput};},
   removeEntry:async target=>{removedDuringDiscoveryTimeout.push(target);},
  });
  assert.equal(discoveryBounded.timedOut,true);
  assert.equal(discoveryBounded.removed,0);
  assert.deepEqual(removedDuringDiscoveryTimeout,[]);

  // 2. A hung in-progress removal cannot hold startup/stop past deadlineMs or start deleting the next orphan.
  const startedRemovals=[];
  let settleHungRemoval;
  const hungPromise=new Promise((_,reject)=>{settleHungRemoval=reject;});
  const wallStart=Date.now();
  const removalBounded=await pruneOrphanedCodeSignClones({
   platform:'darwin',
   translocationDir:xDir,
   now:()=>baseNow,
   deadlineMs:40,
   runCommand:async()=>({stdout:psOutput}),
   removeEntry:target=>{startedRemovals.push(target);return hungPromise;},
  });
  const wallElapsed=Date.now()-wallStart;
  assert.equal(removalBounded.timedOut,true);
  assert.equal(removalBounded.removed,0);
  assert.equal(startedRemovals.length,1,'must not start deleting a second orphan after deadline');
  assert(wallElapsed<1000,`expected bounded foreground return, took ${wallElapsed}ms`);
  // Settle the background removal with an error to verify zero unhandled rejections.
  settleHungRemoval(new Error('late rm failure'));
  await new Promise(resolve=>setTimeout(resolve,10));
 }finally{
  await rm(root,{recursive:true,force:true});
 }
});

test('Row 448: headless Linux HostChromium creates no LinuxOwnedDesktop and keeps native DPR 2 scale while headed Linux keeps its 1x owned desktop', { skip: process.platform !== 'linux' }, async () => {
 const { KernelBrowserHost } = await import('./kernel-browser-host.mjs');
 const { displayGeometry } = await import('./kernel-browser-geometry.mjs');
 const headless = new HostChromium('/nonexistent', { environment: { CHARIOX_KERNEL_BROWSER_HEADLESS: '1' } });
 assert.equal(headless.desktop, null, 'headless Linux must not instantiate an unused LinuxOwnedDesktop');
 assert.equal(headless.scale, displayGeometry.dpr, 'headless Linux must keep native displayGeometry.dpr (2x)');
 const headlessHost = new KernelBrowserHost('/nonexistent', { chromium: headless, browserFactory: () => null });
 assert.equal(headlessHost.viewport().device_scale_factor, displayGeometry.dpr, 'headless Linux host viewport must advertise native DPR 2');

 const headed = new HostChromium('/nonexistent', { environment: { CHARIOX_KERNEL_BROWSER_HEADLESS: '0' } });
 assert.ok(headed.desktop, 'headed Linux must keep its LinuxOwnedDesktop');
 assert.equal(headed.scale, 1, 'headed Linux owned desktop must stay at 1x');
 const headedHost = new KernelBrowserHost('/nonexistent', { chromium: headed, browserFactory: () => null });
 assert.equal(headedHost.viewport().device_scale_factor, 1, 'headed Linux owned desktop viewport must stay at 1x');
});

// A Chrome that speaks just enough of its private pipe, under the real supervisor. A helper of its own keeps that pipe open after it.
async function supervisedChrome(run) {
 const {writeFile, readFile, chmod} = await import('node:fs/promises');
 const {processIdentity, descendants} = await import('./linux-owned-process.mjs');
 // As above: the browser lives beside, not inside, the root. No App storage: hiding one rebuilds its parents, folder by folder,
 // and a folder of another test that goes away meanwhile ends the launch.
 // Neither is in /tmp: the confined browser gets a private one, so a program there does not exist for it.
 const [root, bin] = await Promise.all(['', 'chrome-'].map(name => mkdtemp('/var/tmp/chariox-supervised-' + name)));
 const chrome = path.join(bin, 'chrome');
 await writeFile(chrome, `#!${process.execPath}
const fs=require('node:fs'),helper=require('node:child_process').spawn('/usr/bin/sleep',['60'],{stdio:['ignore','ignore','ignore',3,4]});
fs.writeFileSync('${bin}/helper',String(helper.pid));process.on('SIGTERM',()=>process.exit(0));
const out=fs.createWriteStream(null,{fd:4});let buffer='';
new (require('node:net').Socket)({fd:3,writable:false}).on('data',chunk=>{buffer+=chunk;let end;while((end=buffer.indexOf('\\0'))>=0){const {id,method}=JSON.parse(buffer.slice(0,end));buffer=buffer.slice(end+1);
 if(method==='Browser.close')process.exit(0);
 out.write(JSON.stringify({id,result:method==='SystemInfo.getProcessInfo'?{processInfo:[{type:'browser',id:process.pid}]}:{product:'Chrome/155.0.8059.79'}})+'\\0')}});
setInterval(()=>{},60000);
`); await chmod(chrome, 0o755);
 // The confined browser is another user than a host started by root, and it leaves its helper's number here.
 await chmod(bin, 0o777);
 const host = new HostChromium(root, {appStorageRoot: '/chariox-no-app-storage', environment: {...process.env, CHARIOX_KERNEL_BROWSER_EXECUTABLE: chrome}});
 let roots = [], helper = null;
 host.desktop = {binding: () => ({}), isLive: () => true, runtime: root, start: async () => ({environment: {...process.env}}), stop: async () => {}, stopBrowser: async () => {}, close: async () => {},
  recordOwned: async child => { roots = [await processIdentity(child.pid)]; }, browserProcesses: () => descendants(roots)};
 try {
  const connection = await host.start();
  helper = Number(await readFile(path.join(bin, 'helper'), 'utf8'));
  const closed = new Promise(resolve => connection.subscribe(event => { if (event.method === 'Chariox.browserDisconnected') resolve(performance.now()); }));
  await run({host, identity: (await descendants(roots)).find(item => item.pid === host.browserPid), connection, chrome: host.browserPid, supervisor: host.child.pid, helper, closedWithin: ms => Promise.race([closed, new Promise(resolve => setTimeout(resolve, ms, null))])});
 } finally {
  if (helper) try { process.kill(helper, 'SIGKILL'); } catch {}
  await host.stop().catch(() => {});
  await Promise.all([root, bin].map(name => rm(name, {recursive: true, force: true})));
 }
}
const linuxOnly = {skip: process.platform !== 'linux'};

test('row 2072 a Chrome that ends is known at once from its supervisor, also while a helper keeps its pipe open', linuxOnly, async () => {
 const {isOwnedAlive} = await import('./linux-owned-process.mjs');
 for (const [signal, cause] of [['SIGSEGV', 'browser_crashed_sigsegv'], ['SIGKILL', 'browser_killed_sigkill'], ['SIGTERM', 'browser_exited_cleanly']])
  await supervisedChrome(async ({host, identity, connection, chrome, closedWithin}) => {
   await new Promise(resolve => setTimeout(resolve, 30));
   // Counted from the end itself: writing a crash's memory out comes before it and takes its own time.
   process.kill(chrome, signal);
   const sent = performance.now(); let from = sent;
   while (isOwnedAlive(identity) && from - sent < 5000) { await new Promise(resolve => setTimeout(resolve, 1)); from = performance.now(); }
   const closed = await closedWithin(3000);
   assert(closed && closed - from < 250, `${signal}: known after ${closed ? Math.round(closed - from) : 'more than 3000'} ms`);
   await new Promise(resolve => setTimeout(resolve, 50));
   assert.equal((await host.awaitExitInfo(80, connection))?.cause, cause);
  });
});

test('row 2072 a killed supervisor ends the connection at once', linuxOnly, async () => {
 await supervisedChrome(async ({chrome, supervisor, closedWithin}) => {
  const from = performance.now(); process.kill(supervisor, 'SIGKILL');
  try { const closed = await closedWithin(3000); assert(closed && closed - from < 250, `known after ${closed ? Math.round(closed - from) : 'more than 3000'} ms`); }
  finally { process.kill(chrome, 'SIGKILL'); }
 });
});

test('row 2072 the end of another process of the browser leaves the connection alone', linuxOnly, async () => {
 await supervisedChrome(async ({connection, helper, closedWithin}) => {
  process.kill(helper, 'SIGKILL');
  assert.equal(await closedWithin(700), null); assert.equal(connection.isOpen(), true);
 });
});

test('row 2072 a supervisor that reports nothing still leaves the slow look', linuxOnly, async () => {
 const {spawn} = await import('node:child_process');
 const {processIdentity} = await import('./linux-owned-process.mjs');
 const child = spawn('sleep', ['60']), host = new HostChromium('/unused'); let closed = 0;
 host.connection = {close: async () => { closed++; }};
 try {
  host.watchBrowserProcess(host.connection, await processIdentity(child.pid), {interval: 20});
  await new Promise(resolve => setTimeout(resolve, 100)); assert.equal(closed, 0);
  child.kill('SIGKILL'); await new Promise(resolve => child.once('exit', resolve));
  await new Promise(resolve => setTimeout(resolve, 60)); assert.equal(closed, 1);
 } finally { host.stopWatchingBrowser(); child.kill('SIGKILL'); }
});

test('row 2072 at rest the host asks its helper threads for nothing', linuxOnly, async () => {
 const {createHook} = await import('node:async_hooks');
 await supervisedChrome(async () => {
  await new Promise(resolve => setTimeout(resolve, 100));
  const seen = []; const hook = createHook({init(id, type) { if (/^(FSREQ|FILEHANDLE|Timeout)/i.test(type)) seen.push(type); }}).enable();
  await new Promise(resolve => setTimeout(resolve, 1300)); hook.disable();
  assert.deepEqual(seen.filter(type => type !== 'Timeout'), [], 'no file is read through the thread pool');
  assert(seen.length <= 1, `${seen.length - 1} looks in 1.3 seconds`);
 });
});

test('row 2406: launchArguments passes saved windowLayout to --window-size and keeps default geometry when absent', async () => {
 const {launchArguments} = await import('./kernel-browser-process.mjs');
 const {displayGeometry} = await import('./kernel-browser-geometry.mjs');
 const withSaved = launchArguments('/private', false, true, 1, [], [], true, [], {width: 390, height: 704});
 assert(withSaved.includes(`--window-size=390,${704 + chromeBandHeight}`), `expected saved --window-size in ${JSON.stringify(withSaved)}`);
 const headlessSaved = launchArguments('/private', true, false, 1, [], [], false, [], {width: 900, height: 600});
 assert(headlessSaved.includes('--window-size=900,600'), `expected headless saved --window-size in ${JSON.stringify(headlessSaved)}`);
 const defaultArgs = launchArguments('/private', false, true, 1, [], [], true, [], null);
 assert(defaultArgs.includes(`--window-size=${displayGeometry.width},${displayGeometry.height + chromeBandHeight}`));
});

test('row 2647: isKeychainPromptWaiting detects macOS SecurityAgent only on darwin and never false-positives on Linux or helper names', async () => {
 const macos = await import('./kernel-browser-macos.mjs');
 assert.equal(typeof macos.isKeychainPromptWaiting, 'function');
 let called = 0;
 assert.equal(await macos.isKeychainPromptWaiting({ platform: 'linux', runCommand: async () => { called++; return { stdout: 'SecurityAgent\n' }; } }), false);
 assert.equal(called, 0, 'non-darwin never spawns ps');
 assert.equal(await macos.isKeychainPromptWaiting({
  platform: 'darwin',
  runCommand: async (cmd, args) => {
   assert.equal(cmd, '/bin/ps');
   assert.deepEqual(args, ['-axo', 'comm=']);
   return { stdout: '/usr/sbin/syslogd\n/System/Library/Frameworks/Security.framework/Versions/A/MachServices/SecurityAgent.bundle/Contents/MacOS/SecurityAgent\n' };
  },
 }), true);
 assert.equal(await macos.isKeychainPromptWaiting({
  platform: 'darwin',
  runCommand: async () => ({ stdout: 'launchd\nSecurityAgent\n' }),
 }), true);
 assert.equal(await macos.isKeychainPromptWaiting({
  platform: 'darwin',
  runCommand: async () => ({ stdout: '/System/Library/Frameworks/Security.framework/Versions/A/MachServices/SecurityAgent.bundle/Contents/XPCServices/SecurityAgentHelper.xpc/Contents/MacOS/SecurityAgentHelper\nMySecurityAgent\nGoogle Chrome\n' }),
 }), false);
 assert.equal(await macos.isKeychainPromptWaiting({
  platform: 'darwin',
  runCommand: async () => { throw new Error('ps failed'); },
 }), false);
});

test('row 2647: HostChromium keeps Chrome alive across startup Keychain waits and completes on the same connection once answered', async () => {
 const { HostChromium } = await import('./kernel-browser-process.mjs');
 const { BrowserControllerError } = await import('./browser-controller-cdp.mjs');
 let keychainOpen = true;
 let versionCalls = 0;
 let stops = 0;
 const host = new HostChromium('/unused', {
  keychainPromptWaiting: async () => keychainOpen,
  keychainProbeMs: 25,
  startupAnswerMs: 200,
 });
 host.stop = async () => { stops++; };
 const child = { pid: 424242, exitCode: null, signalCode: null };
 const connection = {
  isOpen: () => true,
  send: async (method, _params, _session, { timeoutMs, signal } = {}) => {
   if (method === 'Browser.getVersion') {
    versionCalls++;
    if (!keychainOpen) return { product: 'Chrome/155' };
    return await new Promise((_resolve, reject) => {
     const onAbort = () => { clearTimeout(t); reject(Object.assign(new Error('aborted'), { code: 'browser_action_cancelled' })); };
     const t = setTimeout(() => { signal?.removeEventListener('abort', onAbort); reject(new BrowserControllerError('browser_cdp_timeout', `browser CDP method ${method} timed out after ${timeoutMs}ms`)); }, timeoutMs ?? 200);
     signal?.addEventListener('abort', onAbort, { once: true });
    });
   }
   return {};
  },
 };
 const launchState = { started: false, stopping: false, observedCode: null, observedSignal: null, cdpCloseReason: null, stderr: '', cdpTimer: null, exitWaiters: [], exitResolved: false, loggedExit: false, startupStderr: '', spawnCode: undefined, waitingForKeychain: false };
 host.child = child;
 host.connection = connection;
 host.activeLaunch = launchState;

 await assert.rejects(host.start(), { code: 'browser_macos_keychain_waiting' });
 assert.equal(stops, 0, 'startup Keychain wait must never kill Chrome');
 assert.equal(host.child, child);
 assert.equal(host.connection, connection);
 assert.equal(launchState.started, false);

 // Answering the stand-in Keychain window lets the next start() complete on the exact same live connection.
 keychainOpen = false;
 const live = await host.start();
 assert.equal(live, connection);
 assert.equal(stops, 0);
 assert.equal(launchState.started, true);
 assert.ok(versionCalls >= 2);
});

test('row 2647: isKeychainPromptWaiting ignores SecurityAgent older than our Chrome launch and matches one started at or after Chrome launch', async () => {
 const macos = await import('./kernel-browser-macos.mjs');
 const chromeLaunchMs = Date.parse('Fri Jan  1 23:30:10 2027');
 const olderPs = [
  '  100 Fri Jan  1 23:25:00 2027 /System/Library/Frameworks/Security.framework/Versions/A/MachServices/SecurityAgent.bundle/Contents/MacOS/SecurityAgent',
  '  4242 Fri Jan  1 23:30:10 2027 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
 ].join('\n');
 assert.equal(await macos.isKeychainPromptWaiting({
  platform: 'darwin',
  startedAfterMs: chromeLaunchMs,
  chromePid: 4242,
  runCommand: async (cmd, args) => {
   assert.equal(cmd, '/bin/ps');
   assert.deepEqual(args, ['-axo', 'pid=,lstart=,comm=']);
   return { stdout: olderPs };
  },
 }), false, 'SecurityAgent started before our Chrome must never count as ours');

 const youngerPs = [
  '  100 Fri Jan  1 23:25:00 2027 /System/Library/Frameworks/Security.framework/Versions/A/MachServices/SecurityAgent.bundle/Contents/MacOS/SecurityAgent',
  '  4242 Fri Jan  1 23:30:10 2027 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '  4300 Fri Jan  1 23:30:12 2027 /System/Library/Frameworks/Security.framework/Versions/A/MachServices/SecurityAgent.bundle/Contents/MacOS/SecurityAgent',
 ].join('\n');
 assert.equal(await macos.isKeychainPromptWaiting({
  platform: 'darwin',
  startedAfterMs: chromeLaunchMs,
  chromePid: 4242,
  runCommand: async () => ({ stdout: youngerPs }),
 }), true, 'SecurityAgent started after our Chrome must count as ours');
});

test('row 2647: finishStartup with older SecurityAgent and slow start opens normally without Keychain notice', async () => {
 const { HostChromium } = await import('./kernel-browser-process.mjs');
 const { BrowserControllerError } = await import('./browser-controller-cdp.mjs');
 const macos = await import('./kernel-browser-macos.mjs');
 const launchedAt = Date.parse('Fri Jan  1 23:30:10 2027');
 const olderPs = [
  '  100 Fri Jan  1 23:25:00 2027 /System/Library/Frameworks/Security.framework/Versions/A/MachServices/SecurityAgent.bundle/Contents/MacOS/SecurityAgent',
  '  4242 Fri Jan  1 23:30:10 2027 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
 ].join('\n');
 let stops = 0;
 const host = new HostChromium('/unused', {
  keychainPromptWaiting: (opts) => macos.isKeychainPromptWaiting({ platform: 'darwin', runCommand: async () => ({ stdout: olderPs }), ...opts }),
  keychainProbeMs: 20,
  startupAnswerMs: 200,
 });
 host.stop = async () => { stops++; };
 const child = { pid: 4242, exitCode: null, signalCode: null };
 const connection = {
  isOpen: () => true,
  send: async (method, _params, _session, { timeoutMs, signal } = {}) => {
   if (method === 'Browser.getVersion') {
    return await new Promise((resolve, reject) => {
     const onAbort = () => { clearTimeout(t1); clearTimeout(t2); reject(Object.assign(new Error('aborted'), { code: 'browser_action_cancelled' })); };
     const t1 = setTimeout(() => { clearTimeout(t2); signal?.removeEventListener('abort', onAbort); resolve({ product: 'Chrome/155' }); }, 60);
     const t2 = setTimeout(() => { clearTimeout(t1); signal?.removeEventListener('abort', onAbort); reject(new BrowserControllerError('browser_cdp_timeout', 'timeout')); }, timeoutMs ?? 200);
     signal?.addEventListener('abort', onAbort, { once: true });
    });
   }
   return {};
  },
 };
 const launchState = { started: false, stopping: false, observedCode: null, observedSignal: null, cdpCloseReason: null, stderr: '', cdpTimer: null, exitWaiters: [], exitResolved: false, loggedExit: false, startupStderr: '', spawnCode: undefined, waitingForKeychain: false, startedAtMs: launchedAt };
 host.child = child;
 host.connection = connection;
 host.activeLaunch = launchState;

 const live = await host.start();
 assert.equal(live, connection, 'slow start with older SecurityAgent must open normally');
 assert.equal(stops, 0);
 assert.equal(launchState.waitingForKeychain, false);
 assert.equal(launchState.started, true);
});

test('row 2647: finishStartup with older SecurityAgent and hanging Chrome ends as browser_startup_timeout and never loops on Keychain wait', async () => {
 const { HostChromium } = await import('./kernel-browser-process.mjs');
 const { BrowserControllerError } = await import('./browser-controller-cdp.mjs');
 const macos = await import('./kernel-browser-macos.mjs');
 const launchedAt = Date.parse('Fri Jan  1 23:30:10 2027');
 const olderPs = [
  '  100 Fri Jan  1 23:25:00 2027 /System/Library/Frameworks/Security.framework/Versions/A/MachServices/SecurityAgent.bundle/Contents/MacOS/SecurityAgent',
  '  4242 Fri Jan  1 23:30:10 2027 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
 ].join('\n');
 let stops = 0;
 const host = new HostChromium('/unused', {
  keychainPromptWaiting: (opts) => macos.isKeychainPromptWaiting({ platform: 'darwin', runCommand: async () => ({ stdout: olderPs }), ...opts }),
  keychainProbeMs: 20,
  startupAnswerMs: 70,
 });
 host.stop = async () => { stops++; host.child = null; host.connection = null; host.activeLaunch = null; };
 const makeHanging = () => {
  const child = { pid: 4242, exitCode: null, signalCode: null };
  const connection = {
   isOpen: () => true,
   send: async (method, _params, _session, { timeoutMs, signal } = {}) => {
    if (method === 'Browser.getVersion') {
     return await new Promise((_resolve, reject) => {
      const onAbort = () => { clearTimeout(t); reject(Object.assign(new Error('aborted'), { code: 'browser_action_cancelled' })); };
      const t = setTimeout(() => { signal?.removeEventListener('abort', onAbort); reject(new BrowserControllerError('browser_cdp_timeout', 'timeout')); }, timeoutMs ?? 70);
      signal?.addEventListener('abort', onAbort, { once: true });
     });
    }
    return {};
   },
  };
  const launchState = { started: false, stopping: false, observedCode: null, observedSignal: null, cdpCloseReason: null, stderr: '', cdpTimer: null, exitWaiters: [], exitResolved: false, loggedExit: false, startupStderr: '', spawnCode: undefined, waitingForKeychain: false, startedAtMs: launchedAt };
  host.child = child; host.connection = connection; host.activeLaunch = launchState;
  return launchState;
 };
 // Three consecutive hangs with an older SecurityAgent all fail with browser_startup_timeout and stop Chrome (allowing host rebuild after 3).
 for (let attempt = 1; attempt <= 3; attempt++) {
  const st = makeHanging();
  await assert.rejects(host.start(), { code: 'browser_startup_timeout' }, `attempt ${attempt} must fail with browser_startup_timeout`);
  assert.equal(st.waitingForKeychain, false);
 }
 assert.equal(stops, 3, 'every hanging start with an older SecurityAgent must stop Chrome so recovery/rebuild runs');
});

test('row 2647: finishStartup with younger SecurityAgent answered after two minutes keeps the same Chrome and continues', async () => {
 const { HostChromium } = await import('./kernel-browser-process.mjs');
 const { BrowserControllerError } = await import('./browser-controller-cdp.mjs');
 const macos = await import('./kernel-browser-macos.mjs');
 const launchedAt = Date.parse('Fri Jan  1 23:30:10 2027');
 const youngerPs = [
  '  4242 Fri Jan  1 23:30:10 2027 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '  4300 Fri Jan  1 23:30:12 2027 /System/Library/Frameworks/Security.framework/Versions/A/MachServices/SecurityAgent.bundle/Contents/MacOS/SecurityAgent',
 ].join('\n');
 let youngerOpen = true;
 let stops = 0;
 const host = new HostChromium('/unused', {
  keychainPromptWaiting: (opts) => macos.isKeychainPromptWaiting({ platform: 'darwin', runCommand: async () => ({ stdout: youngerOpen ? youngerPs : '  4242 Fri Jan  1 23:30:10 2027 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n' }), ...opts }),
  keychainProbeMs: 15,
  startupAnswerMs: 80,
 });
 host.stop = async () => { stops++; };
 const child = { pid: 4242, exitCode: null, signalCode: null };
 const connection = {
  isOpen: () => true,
  send: async (method, _params, _session, { timeoutMs, signal } = {}) => {
   if (method === 'Browser.getVersion') {
    if (!youngerOpen) return { product: 'Chrome/155' };
    return await new Promise((_resolve, reject) => {
     const onAbort = () => { clearTimeout(t); reject(Object.assign(new Error('aborted'), { code: 'browser_action_cancelled' })); };
     const t = setTimeout(() => { signal?.removeEventListener('abort', onAbort); reject(new BrowserControllerError('browser_cdp_timeout', 'timeout')); }, timeoutMs ?? 80);
     signal?.addEventListener('abort', onAbort, { once: true });
    });
   }
   return {};
  },
 };
 const launchState = { started: false, stopping: false, observedCode: null, observedSignal: null, cdpCloseReason: null, stderr: '', cdpTimer: null, exitWaiters: [], exitResolved: false, loggedExit: false, startupStderr: '', spawnCode: undefined, waitingForKeychain: false, startedAtMs: launchedAt };
 host.child = child; host.connection = connection; host.activeLaunch = launchState;

 // Repeated polls across a long wait (e.g. >2 min) keep the same Chrome alive while younger SecurityAgent is present.
 for (let poll = 0; poll < 5; poll++) {
  await assert.rejects(host.start(), { code: 'browser_macos_keychain_waiting' });
  assert.equal(stops, 0);
  assert.equal(host.child, child);
 }
 // Answering after two minutes lets the exact same Chrome continue.
 youngerOpen = false;
 const live = await host.start();
 assert.equal(live, connection);
 assert.equal(stops, 0);
 assert.equal(launchState.started, true);
});

test('row 2647: finishStartup with younger SecurityAgent that goes away while Chrome still hangs resets startup timeout and ends as browser_startup_timeout', async () => {
 const { HostChromium } = await import('./kernel-browser-process.mjs');
 const { BrowserControllerError } = await import('./browser-controller-cdp.mjs');
 const macos = await import('./kernel-browser-macos.mjs');
 const launchedAt = Date.parse('Fri Jan  1 23:30:10 2027');
 const youngerPs = [
  '  4242 Fri Jan  1 23:30:10 2027 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '  4300 Fri Jan  1 23:30:12 2027 /System/Library/Frameworks/Security.framework/Versions/A/MachServices/SecurityAgent.bundle/Contents/MacOS/SecurityAgent',
 ].join('\n');
 let youngerOpen = true;
 let stops = 0;
 const timeoutsSeen = [];
 const host = new HostChromium('/unused', {
  keychainPromptWaiting: (opts) => macos.isKeychainPromptWaiting({ platform: 'darwin', runCommand: async () => ({ stdout: youngerOpen ? youngerPs : '  4242 Fri Jan  1 23:30:10 2027 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n' }), ...opts }),
  keychainProbeMs: 15,
  startupAnswerMs: 75,
 });
 host.stop = async () => { stops++; host.child = null; host.connection = null; host.activeLaunch = null; };
 const child = { pid: 4242, exitCode: null, signalCode: null };
 const connection = {
  isOpen: () => true,
  send: async (method, _params, _session, { timeoutMs, signal } = {}) => {
   if (method === 'Browser.getVersion') {
    timeoutsSeen.push(timeoutMs);
    return await new Promise((_resolve, reject) => {
     const onAbort = () => { clearTimeout(t); reject(Object.assign(new Error('aborted'), { code: 'browser_action_cancelled' })); };
     const t = setTimeout(() => { signal?.removeEventListener('abort', onAbort); reject(new BrowserControllerError('browser_cdp_timeout', 'timeout')); }, timeoutMs ?? 75);
     signal?.addEventListener('abort', onAbort, { once: true });
    });
   }
   return {};
  },
 };
 const launchState = { started: false, stopping: false, observedCode: null, observedSignal: null, cdpCloseReason: null, stderr: '', cdpTimer: null, exitWaiters: [], exitResolved: false, loggedExit: false, startupStderr: '', spawnCode: undefined, waitingForKeychain: false, startedAtMs: launchedAt };
 host.child = child; host.connection = connection; host.activeLaunch = launchState;

 // Phase 1: younger SecurityAgent is present -> browser_macos_keychain_waiting, Chrome kept alive.
 await assert.rejects(host.start(), { code: 'browser_macos_keychain_waiting' });
 assert.equal(stops, 0);
 assert.equal(launchState.waitingForKeychain, true);

 // Phase 2: younger SecurityAgent goes away while Chrome still hangs -> gets a fresh startupAnswerMs window, then ends as browser_startup_timeout and stops Chrome.
 youngerOpen = false;
 const t0 = Date.now();
 await assert.rejects(host.start(), { code: 'browser_startup_timeout' });
 const elapsed = Date.now() - t0;
 assert.ok(elapsed >= 70, `must grant a fresh startupAnswerMs window after SecurityAgent leaves (elapsed=${elapsed}ms)`);
 assert.ok(timeoutsSeen.includes(75), `must re-arm full startupAnswerMs (75ms) after SecurityAgent leaves: ${JSON.stringify(timeoutsSeen)}`);
 assert.equal(stops, 1, 'hanging Chrome after SecurityAgent leaves must be stopped so recovery rebuilds it');
 assert.equal(launchState.waitingForKeychain, false);
});
