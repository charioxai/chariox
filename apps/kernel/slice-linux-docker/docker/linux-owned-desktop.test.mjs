// MP-08 / MP-11: fail-first host lifecycle contracts.
import test from 'node:test';
import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';
import { mkdtemp, mkdir, writeFile, rm, stat } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import readline from 'node:readline';
import { namespaceLauncher } from './kernel-browser-linux.mjs';
import os from 'node:os';
import path from 'node:path';
import { LinuxOwnedDesktop, desktopEnvironment, desktopBusAddress, ownsDesktopDisplay, desktopCommand } from './linux-owned-desktop.mjs';
import { validOwnedPid, processIdentity, descendants, signalOwned, settleOwned } from './linux-owned-process.mjs';

test('MP-08 owned desktop sizes are bounded and keep the ordinary desktop default',()=>{
 assert.deepEqual(new LinuxOwnedDesktop('/unstarted').size,{width:1280,height:800});
 for(const size of [null,{width:0,height:800},{width:1280,height:NaN},{width:4097,height:800}])
  assert.throws(()=>new LinuxOwnedDesktop('/unstarted',{size}),/invalid owned desktop dimensions/);
});

test('MP-11 a fabricated desktop binding and live PID cannot mint display ownership',()=>{
 const desktop=new LinuxOwnedDesktop('/unstarted');
 desktop.current={environment:{DISPLAY:':0'}};
 desktop.children.push({name:'bwrap',child:{pid:process.pid,exitCode:null,signalCode:null}});
 assert.equal(ownsDesktopDisplay(desktop),false);
 assert.equal(ownsDesktopDisplay({binding:()=>desktop.current,child:desktop.child}),false);
});

test('MP-11 rejects root and inherited desktop authority', () => {
  assert.throws(() => desktopEnvironment({ DISPLAY: ':0' }, '/tmp/x', 0), /non-root/);
  const env = desktopEnvironment({ PATH: '/usr/bin', TMPDIR:'/foreign-temp', DISPLAY: ':0', XAUTHORITY: '/secret', DBUS_SESSION_BUS_ADDRESS: 'foreign', ACCESS_TOKEN: 'private' }, '/tmp/x', 1000);
  assert.equal(env.DISPLAY, undefined);
  assert.equal(env.DBUS_SESSION_BUS_ADDRESS, undefined);
  assert.equal(env.ACCESS_TOKEN, undefined);
  assert.equal(env.XAUTHORITY, '/tmp/x/Xauthority');
  assert.equal(env.TMPDIR,'/tmp/x');
  assert.equal(env.ACCESSIBILITY_ENABLED, '1');
  assert.equal(env.NO_AT_BRIDGE, '0');
});
test('MP-08/MP-10/MP-11 encoder settings cross the owned desktop environment boundary', () => {
  const native = {
    CHARIOX_BROWSER_DISPLAY_OPENH264: '/public/libopenh264.so.8',
    CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER: 'libopenh264',
    CHARIOX_BROWSER_DISPLAY_SOFTWARE: '1',
    LIBVA_DRIVER_NAME: 'iHD',
    CHARIOX_BROWSER_DISPLAY_STRIPE_WORKERS: '4',
  };
  const env = desktopEnvironment({ ...native, CHARIOX_TEST_CONTROL_SECRET: 'synthetic', DISPLAY: ':0' }, '/owned/runtime', 1000);
  for (const [name, value] of Object.entries(native)) assert.equal(env[name], value, name);
  assert.equal(env.CHARIOX_TEST_CONTROL_SECRET, undefined);
  assert.equal(env.DISPLAY, undefined);
  assert.equal(env.XAUTHORITY, '/owned/runtime/Xauthority');
});

test('Row 912: owned desktop environment forwards LIBVA_DRIVERS_PATH for bundled libva driver discovery', () => {
  const env = desktopEnvironment(
    {
      LIBVA_DRIVER_NAME: 'iHD',
      LIBVA_DRIVERS_PATH: '/custom/dri:/usr/lib/x86_64-linux-gnu/dri',
      CHARIOX_TEST_CONTROL_SECRET: 'synthetic',
    },
    '/owned/runtime',
    1000,
  );
  assert.equal(env.LIBVA_DRIVER_NAME, 'iHD');
  assert.equal(env.LIBVA_DRIVERS_PATH, '/custom/dri:/usr/lib/x86_64-linux-gnu/dri');
  assert.equal(env.CHARIOX_TEST_CONTROL_SECRET, undefined);
});

test('MP-11 root helpers never execute Python startup code from the browser home', {skip:process.platform!=='linux'||process.geteuid?.()!==0}, async () => {
  const root=await mkdtemp(path.join(os.tmpdir(),'culinux-python-home-'));
  try {
    const env=desktopEnvironment({HOME:root,PATH:'/usr/bin:/bin'},root,1000);
    const site=execFileSync('/usr/bin/python3',['-s','-c','import site;print(site.getusersitepackages())'],{env,encoding:'utf8'}).trim();
    await mkdir(site,{recursive:true});
    await writeFile(path.join(site,'browser-home.pth'),'import builtins; builtins.browser_home_hook=True\n');
    assert.equal(execFileSync('/usr/bin/python3',['-c','import builtins;print(getattr(builtins,"browser_home_hook",False))'],{env,encoding:'utf8'}).trim(),'False');
  } finally { await rm(root,{recursive:true,force:true}); }
});

test('MP-11 process identity rejects system and invalid signal targets', async () => {
  for (const pid of [0, 1, -1, undefined, NaN, 1.1, Infinity]) assert.equal(validOwnedPid(pid), false);
  assert.equal(await processIdentity(1), null);
  assert.equal(await processIdentity(process.pid), null); // not our child
});

test('MP-08 / MP-11 owned bus names stay bounded and distinct for long state roots', () => {
  const first = desktopBusAddress();
  const second = desktopBusAddress();
  assert.match(first, /^unix:abstract=chariox-desktop-[a-f0-9-]{36}$/);
  assert(first.length < 100);
  assert.notEqual(first, second);
});
test('MP-08 desktop is lazy and failed start cleans its private runtime', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'culinux-unit-'));
  const desktop = new LinuxOwnedDesktop(root, { uid: 1000, screen: { offer: () => ({ kind: 'software', reason: 'no_render_node' }), log: () => {} }, commands: { Xvfb: '/does/not/exist' } });
  try {
    assert.equal(desktop.binding(), null);
    await assert.rejects(desktop.start(), /desktop/);
    assert.equal(desktop.binding(), null);
    assert.equal((await stat(root)).isDirectory(), true);
    await desktop.stop();
  } finally { await rm(root, { recursive: true, force: true }); }
});

test('MP-08 / MP-10 / MP-11 detached GUI survives its successful launcher exit', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'culinux-session-test-'));
  const desktop = new LinuxOwnedDesktop(root, { commands: { openbox: '/usr/bin/python3' } });
  let detached;
  try {
    const code = `import os,json,time
r,w=os.pipe()
first=os.fork()
if first==0:
 os.close(r)
 if os.fork()!=0:os._exit(0)
 fields=open('/proc/self/stat').read().rsplit(') ',1)[1].split()
 os.write(w,json.dumps({'pid':os.getpid(),'started':fields[19]}).encode())
 os.close(w);time.sleep(30);os._exit(0)
os.close(w);data=os.read(r,4096);os.close(r);os.waitpid(first,0)
time.sleep(.2);print(data.decode(),flush=True);os._exit(0)
`;
    const child = await desktop.launch('openbox', ['-c', code], process.env, ['ignore','pipe','ignore']);
    const lines = readline.createInterface({ input: child.stdout });
    detached = await new Promise((resolve,reject) => {
      const timer=setTimeout(()=>reject(new Error('MP-08: fixture launch timeout')),5000);
      lines.once('line',line=>{clearTimeout(timer);resolve(JSON.parse(line));});
    });
    lines.close();
    await delay(300);
    assert.equal(child.exitCode, null, 'supervision must remain live after launcher success');
    assert((await desktop.ownedProcesses()).some(item=>item.pid===detached.pid));
  } finally {
    // The base deliberately loses this child; the creating fixture supplied
    // its exact PID/start fingerprint, so cleanup never signals a foreign PID.
    if(detached){const orphan=await processIdentity(detached.pid,1);if(orphan?.started===detached.started)await signalOwned(orphan,'SIGTERM');}
    await desktop.stop();await rm(root,{recursive:true,force:true});
  }
});

test('MP-11 stale root identity cannot acquire descendants or signal a replacement',async()=>{
 const {spawn}=await import('node:child_process');
 const child=spawn('/usr/bin/python3',['-c','import time;time.sleep(30)'],{stdio:'ignore'});
 const identity=await processIdentity(child.pid);assert(identity);
 try{
  const stale={...identity,started:'0'};
  assert.deepEqual(await descendants([stale]),[]);
  assert.equal(await signalOwned(stale,'SIGTERM'),false);
  for(const pid of [0,1,-1,undefined,NaN])await assert.rejects(signalOwned({pid},'SIGTERM'),/invalid/);
 }finally{await settleOwned([{child,identity}]);}
});

test('MP-08 / MP-11 Xvfb uses owned private tmp without global socket or keymap writes', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'culinux-private-tmp-'));
  const desktop = new LinuxOwnedDesktop(root, { size: { width: 1920, height: 1167 }, screen: { offer: () => ({ kind: 'software', reason: 'no_render_node' }), log: () => {} } });
  desktop.uid = 1000;
  let launched;
  desktop.launch = async (name, args, env) => {
    launched = { name, args, env, runtime: desktop.runtime };
    throw new Error('MP-08: stop before executing Xvfb');
  };
  try {
    await assert.rejects(desktop.start(), /stop before executing/);
    assert.equal(launched.name, 'bwrap');
    assert.deepEqual(launched.args.slice(0, 7), [
      '--dev-bind', '/', '/', '--bind', launched.runtime, '/tmp', '--die-with-parent',
    ]);
    assert.equal(launched.env.TMPDIR, '/tmp');
    assert.equal(launched.env.XAUTHORITY, '/tmp/Xauthority');
    assert(launched.args.includes('-displayfd'));
    assert(launched.args.includes('1920x1167x24'), 'the private screen must fit the admitted browser viewport and band');
    assert(launched.args.includes('tcp'));
    assert(!launched.args.includes('-ac'));
    assert(!launched.args.includes('--unshare-net'));
    await assert.rejects(stat(launched.runtime), { code: 'ENOENT' });
  } finally { await desktop.stop(); await rm(root, { recursive: true, force: true }); }
});

// MP-08/MP-10/MP-11 fresh real host: identify missing desktop programs without exposing PATH entries.
test('missing owned-desktop prerequisites name the fixed program before spawning',async()=>{
 const root=await mkdtemp(path.join(os.tmpdir(),'mdmain-desktop-prereq-'));
 try{for(const name of ['bwrap','Xvfb','dbus-daemon','openbox','setxkbmap']){
  const commands=Object.fromEntries(['bwrap','Xvfb','dbus-daemon','openbox','setxkbmap'].map(n=>[n,process.execPath]));commands[name]='/private-canary/missing';
  const desktop=new LinuxOwnedDesktop(root,{commands});desktop.uid=1000;
  await assert.rejects(desktop.start(),error=>{assert.equal(error.message,`MP-08: owned desktop prerequisite unavailable (${name})`);assert(!error.message.includes('private-canary'));return true});
  assert.equal(desktop.children.length,0);assert.equal(desktop.binding(),null);await desktop.stop();
 }}finally{await rm(root,{recursive:true,force:true})}
});

test('MP-08/MP-10 retiring browser processes preserves other desktop applications',async()=>{
 const root=await mkdtemp(path.join(os.tmpdir(),'browser-only-retire-')),desktop=new LinuxOwnedDesktop(root);
 try{
  const browser=await desktop.launch('/bin/sleep',['60'],process.env),app=await desktop.launch('/bin/sleep',['60'],process.env);
  desktop.children.find(record=>record.child===browser).browser=true;
  const identity=desktop.binding();
  await desktop.stopBrowser();
  assert(browser.exitCode!==null||browser.signalCode!==null);assert.equal(app.exitCode,null);assert.equal(app.signalCode,null);
  assert.equal(desktop.children.some(record=>record.child===app),true);assert.equal(desktop.binding(),identity);
 }finally{await desktop.stop();await rm(root,{recursive:true,force:true});}
});

// Ubuntu restricts userns at exec; the installed launcher carries its scoped profile.
test('MP-08 / MP-11 owned Xvfb enters the installed browser namespace before bubblewrap', () => {
  const command = desktopCommand('bwrap', ['--dev-bind', '/', '/', '--', 'Xvfb']);
  assert.deepEqual(command.args.slice(1), [
    namespaceLauncher(), '--user', '--map-root-user', '--mount', '--',
    'bwrap', '--dev-bind', '/', '/', '--', 'Xvfb',
  ]);
});

// Row 548 (2026-11-24): the browser's reset stopped the desktop while the restart it triggered created the next one. The late stop
// emptied the new desktop's child list and removed the new desktop's directory (its X socket and Xauthority), so Chromium
// found a running X server it could not open, and nothing owned that server any more.
test('row 548: a desktop stop that overlaps a start leaves the new desktop its children and its directory', {skip:process.platform!=='linux'}, async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'row548-desktop-'));
  const desktop = new LinuxOwnedDesktop(root);
  const { spawn } = await import('node:child_process');
  const old = spawn('/bin/sleep', ['30'], { stdio: 'ignore' });
  const created = [];
  try {
    desktop.runtime = path.join(root, 'desktop-old'); await mkdir(desktop.runtime);
    desktop.current = Object.freeze({ environment: { DISPLAY: ':0' } });
    desktop.children.push({ name: 'sleep', core: false, child: old, identity: await processIdentity(old.pid) });
    desktop.create = async function () {
      this.runtime = await (await import('node:fs/promises')).mkdtemp(path.join(root, 'desktop-'));
      const child = { pid: undefined, exitCode: null, signalCode: null, stdio: [] };
      this.children.push({ name: 'Xvfb', core: true, child, identity: null }); created.push(this.runtime);
      return (this.current = Object.freeze({ environment: { DISPLAY: ':1' } }));
    };
    const stopping = desktop.stop();               // kills the old desktop; waits for its process to leave
    const starting = (async () => { desktop.current = null; return desktop.start(); })(); // the restart a reset triggers
    await Promise.all([stopping, starting]);
    assert.equal(created.length, 1, 'the new desktop was created');
    assert.equal((await stat(created[0]).catch(() => null))?.isDirectory(), true, 'the new desktop directory is still there');
    assert.equal(desktop.runtime, created[0], 'the desktop still knows its own directory');
    assert.deepEqual(desktop.children.map(item => item.name), ['Xvfb'], 'the new desktop keeps its own child record');
    assert.equal(await stat(path.join(root, 'desktop-old')).catch(() => null), null, 'the old desktop directory is gone');
  } finally { try { old.kill('SIGKILL'); } catch {} await rm(root, { recursive: true, force: true }); }
});

test('row 1346: same-UID non-root desktop passes only a verified local PulseAudio/PipeWire socket and keeps XDG/D-Bus/Xvfb private', async () => {
  const { chmod, symlink } = await import('node:fs/promises');
  const { lstatSync } = await import('node:fs');
  const net = await import('node:net');
  const root = await mkdtemp(path.join(os.tmpdir(), 'culinux-audio-'));
  const xdg = path.join(root, 'xdg');
  const pulseDir = path.join(xdg, 'pulse');
  const socketPath = path.join(pulseDir, 'native');
  const linkPath = path.join(pulseDir, 'linked');
  const regularFile = path.join(pulseDir, 'not-a-socket');
  const ownedRuntime = path.join(root, 'owned-runtime');
  await mkdir(pulseDir, { recursive: true, mode: 0o700 });
  await chmod(xdg, 0o700);
  await chmod(pulseDir, 0o700);
  await writeFile(regularFile, 'plain');
  await mkdir(ownedRuntime, { recursive: true, mode: 0o700 });
  const server = net.createServer();
  try {
    await new Promise((resolve, reject) => {
      server.once('error', reject);
      server.listen(socketPath, resolve);
    });
    await symlink(socketPath, linkPath);
    const fakeUid = 1000;
    const realUid = process.geteuid?.() ?? 0;
    // Remap uid when the test runner executes as root so real lstatSync/isSocket/mode bits are exercised.
    const lstatForUser = (target) => {
      const info = lstatSync(target);
      if (realUid !== 0) return info;
      return { isSocket: () => info.isSocket(), isDirectory: () => info.isDirectory(), uid: info.uid === 0 ? fakeUid : info.uid, mode: info.mode };
    };
    const uid = realUid === 0 ? fakeUid : realUid;

    // 1. Same-UID non-root kernel user gets PULSE_SERVER derived from XDG_RUNTIME_DIR/pulse/native.
    const env = desktopEnvironment(
      { PATH: '/usr/bin', XDG_RUNTIME_DIR: xdg, DBUS_SESSION_BUS_ADDRESS: 'unix:path=/run/user/1000/bus', DISPLAY: ':0' },
      ownedRuntime,
      uid,
      { effectiveUid: uid, lstat: lstatForUser },
    );
    assert.equal(env.PULSE_SERVER, `unix:${socketPath}`);
    assert.equal(
      env.PULSE_PROP_OVERRIDE,
      'application.name=chariox-browser application.id=chariox-kernel-browser state.restore-props=false',
    );
    assert.equal(
      env.PIPEWIRE_PROPS,
      '{ application.name = chariox-browser application.id = chariox-kernel-browser state.restore-props = false }',
    );
    assert.equal(env.XDG_RUNTIME_DIR, ownedRuntime, 'XDG_RUNTIME_DIR stays private');
    assert.equal(env.DBUS_SESSION_BUS_ADDRESS, undefined, 'host D-Bus is never inherited');
    assert.equal(env.DISPLAY, undefined, 'host DISPLAY is never inherited');
    assert.equal(env.XAUTHORITY, path.join(ownedRuntime, 'Xauthority'));

    // 2. Explicit verified unix: PULSE_SERVER is accepted for same-UID non-root user.
    const explicit = desktopEnvironment(
      { PATH: '/usr/bin', PULSE_SERVER: `unix:${socketPath}` },
      ownedRuntime,
      uid,
      { effectiveUid: uid, lstat: lstatForUser },
    );
    assert.equal(explicit.PULSE_SERVER, `unix:${socketPath}`);

    // 3. Root -> browserUser isolation (effectiveUid 0, target uid non-root) NEVER receives host audio socket.
    const isolated = desktopEnvironment(
      { PATH: '/usr/bin', XDG_RUNTIME_DIR: xdg, PULSE_SERVER: `unix:${socketPath}` },
      ownedRuntime,
      uid,
      { effectiveUid: 0, lstat: lstatForUser },
    );
    assert.equal(isolated.PULSE_SERVER, undefined, 'root->browserUser isolation must never receive host PULSE_SERVER');
    assert.equal(isolated.PULSE_PROP_OVERRIDE, undefined);
    assert.equal(isolated.PIPEWIRE_PROPS, undefined);

    // 4. allowHostAudio: false explicitly suppresses host audio even for same-UID user.
    const suppressed = desktopEnvironment(
      { PATH: '/usr/bin', XDG_RUNTIME_DIR: xdg },
      ownedRuntime,
      uid,
      { effectiveUid: uid, lstat: lstatForUser, allowHostAudio: false },
    );
    assert.equal(suppressed.PULSE_SERVER, undefined);
    assert.equal(suppressed.PULSE_PROP_OVERRIDE, undefined);
    assert.equal(suppressed.PIPEWIRE_PROPS, undefined);

    // 5. Rejects TCP, relative paths, traversal, symlinks, regular files, wrong UID, and group/world-writable parent dirs.
    for (const bad of [
      { PULSE_SERVER: 'tcp:127.0.0.1:4713' },
      { PULSE_SERVER: 'unix:relative/pulse/native' },
      { PULSE_SERVER: `unix:${pulseDir}/../pulse/native` },
      { PULSE_SERVER: `unix:${linkPath}` },
      { PULSE_SERVER: `unix:${regularFile}` },
      { PULSE_SERVER: `unix:${path.join(pulseDir, 'missing')}` },
    ]) {
      const denied = desktopEnvironment({ PATH: '/usr/bin', XDG_RUNTIME_DIR: xdg, ...bad }, ownedRuntime, uid, { effectiveUid: uid, lstat: lstatForUser });
      assert.equal(denied.PULSE_SERVER, undefined, `must reject ${bad.PULSE_SERVER}`);
    }
    const wrongUidLstat = (target) => {
      const info = lstatForUser(target);
      return { isSocket: () => info.isSocket(), isDirectory: () => info.isDirectory(), uid: target === socketPath ? uid + 1 : info.uid, mode: info.mode };
    };
    assert.equal(
      desktopEnvironment({ PATH: '/usr/bin', XDG_RUNTIME_DIR: xdg }, ownedRuntime, uid, { effectiveUid: uid, lstat: wrongUidLstat }).PULSE_SERVER,
      undefined,
      'must reject socket owned by another uid',
    );
    await chmod(pulseDir, 0o777);
    assert.equal(
      desktopEnvironment({ PATH: '/usr/bin', XDG_RUNTIME_DIR: xdg }, ownedRuntime, uid, { effectiveUid: uid, lstat: lstatForUser }).PULSE_SERVER,
      undefined,
      'must reject socket in world-writable directory',
    );
  } finally {
    await new Promise(resolve => server.close(() => resolve()));
    await rm(root, { recursive: true, force: true });
  }
});
