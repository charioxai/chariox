// MP-08 / MP-11: one lazy owned desktop per kernel user, never the login session.
import { spawn } from 'node:child_process';
import { lstatSync } from 'node:fs';
import { access, mkdtemp, mkdir, rm, open, writeFile } from 'node:fs/promises';
import { randomBytes, randomUUID } from 'node:crypto';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import { setTimeout as delay } from 'node:timers/promises';
import { rootBrowserUser } from './linux-browser-user.mjs';
import { desktopApplication } from './desktop-applications.mjs';
import { namespaceLauncher } from './kernel-browser-linux.mjs';
import { screenOffer, screenLogLine, offersDri3, compositorSettings, compositorEnvironment } from './linux-owned-screen.mjs';
import { processIdentity, settleOwned, descendants, observedDescendants } from './linux-owned-process.mjs';
const readyDesktops = new WeakSet();
export const ownsDesktopDisplay = desktop => readyDesktops.has(desktop) && Boolean(desktop.binding()) &&
  Number.isSafeInteger(desktop.child?.pid) && desktop.child.pid > 1 && desktop.child.exitCode === null && desktop.child.signalCode === null;

function isSafeAbsolutePath(value) {
  return typeof value === 'string' && value.startsWith('/') && !/[\s\x00-\x1f\x7f]/.test(value) && !value.split('/').includes('..');
}

function isOwnerPrivateDir(info, uid) {
  return Boolean(info && info.isDirectory() && info.uid === uid && (info.mode & 0o022) === 0);
}

// Row 1346 (MP-11): pass only a verified local PulseAudio/PipeWire Unix socket for a same-UID
// non-root kernel user so local Linux/phone Browser audio reaches the speaker without exposing
// the host's XDG_RUNTIME_DIR, D-Bus session bus, or root->browserUser isolation boundary.
export function verifiedPulseServer(source, runtime, uid, { effectiveUid = process.geteuid?.(), lstat = lstatSync } = {}) {
  if (!Number.isInteger(uid) || uid <= 0 || effectiveUid !== uid) return null;
  let socketPath = null;
  let xdgRoot = null;
  if (typeof source.PULSE_SERVER === 'string' && source.PULSE_SERVER.length > 0) {
    if (!source.PULSE_SERVER.startsWith('unix:')) return null;
    socketPath = source.PULSE_SERVER.slice('unix:'.length);
    if (!isSafeAbsolutePath(socketPath) || path.posix.normalize(socketPath) !== socketPath) return null;
  } else if (isSafeAbsolutePath(source.XDG_RUNTIME_DIR)) {
    xdgRoot = path.posix.normalize(source.XDG_RUNTIME_DIR).replace(/\/+$/, '') || '/';
    socketPath = path.posix.join(xdgRoot, 'pulse', 'native');
  } else {
    return null;
  }
  const runtimeNorm = typeof runtime === 'string' ? path.posix.normalize(runtime).replace(/\/+$/, '') : '';
  if (runtimeNorm && (socketPath === runtimeNorm || socketPath.startsWith(`${runtimeNorm}/`))) return null;
  try {
    if (xdgRoot && !isOwnerPrivateDir(lstat(xdgRoot), uid)) return null;
    const parent = path.posix.dirname(socketPath);
    if (!isOwnerPrivateDir(lstat(parent), uid)) return null;
    const info = lstat(socketPath);
    if (!info || !info.isSocket() || info.uid !== uid) return null;
    return `unix:${socketPath}`;
  } catch {
    return null;
  }
}

export function desktopEnvironment(source, runtime, uid = process.getuid?.(), { effectiveUid = process.geteuid?.(), lstat = lstatSync, allowHostAudio = true } = {}) {
  if (!Number.isInteger(uid) || uid <= 0) throw new Error('MP-11: owned desktop requires a non-root kernel user');
  const env = {};
  for (const key of ['PATH', 'HOME', 'USER', 'LOGNAME', 'LANG', 'LC_ALL', 'TMPDIR', 'CHARIOX_KERNEL_BROWSER_EXECUTABLE', 'CHARIOX_KERNEL_BROWSER_HEADLESS', 'CHARIOX_KERNEL_BROWSER_DISPLAY', 'CHARIOX_KERNEL_BROWSER_MIRROR', 'CHARIOX_BROWSER_DISPLAY_PYTHON', 'CHARIOX_BROWSER_DISPLAY_TIMING', 'CHARIOX_BROWSER_DISPLAY_OPENH264', 'CHARIOX_BROWSER_DISPLAY_CODEC_DIR', 'CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER', 'CHARIOX_BROWSER_DISPLAY_SOFTWARE', 'LIBVA_DRIVER_NAME', 'LIBVA_DRIVERS_PATH', 'CHARIOX_BROWSER_DISPLAY_STRIPE_WORKERS']) if (source[key] !== undefined) env[key] = source[key];
  // Root capture/supervisor helpers share the browser HOME, which cannot supply Python startup code.
  if (process.geteuid?.() === 0) env.PYTHONNOUSERSITE = '1';
  const pulseServer = allowHostAudio ? verifiedPulseServer(source, runtime, uid, { effectiveUid, lstat }) : null;
  if (pulseServer) env.PULSE_SERVER = pulseServer;
  // MP-08 / MP-11: Chromium's native ATK bridge has a separate enablement
  // check from renderer accessibility. Keep both on this owned desktop.
  return { ...env, CHARIOX_OWNED_VIRTUAL_DISPLAY: '1', TMPDIR: runtime, XAUTHORITY: path.join(runtime, 'Xauthority'), XDG_RUNTIME_DIR: runtime, NO_AT_BRIDGE: '0', GTK_A11Y: 'always', ACCESSIBILITY_ENABLED: '1' };
}
export const desktopBusAddress = () => `unix:abstract=chariox-desktop-${randomUUID()}`;
export const desktopCommand = (binary, args) => ({ binary: '/usr/bin/python3',
  // Ubuntu's userns exception belongs to the installed launcher. Bubblewrap's
  // private Xvfb /tmp must enter through it too, before creating its namespace.
  args: [fileURLToPath(new URL('./linux-desktop-session.py', import.meta.url)),
    ...(binary === 'bwrap' ? [namespaceLauncher(), '--user', '--map-root-user', '--mount', '--'] : []),
    binary, ...args] });
function authorityCookie(cookie, display) {
  // FamilyWild; the cookie is valid only on this server, whose displayfd is not yet known.
  const field = value => { const size = Buffer.alloc(2); size.writeUInt16BE(value.length); return Buffer.concat([size, value]); };
  return Buffer.concat([display === undefined ? Buffer.from([255, 255]) : Buffer.from([1, 0]), field(display === undefined ? Buffer.alloc(0) : Buffer.from(os.hostname())), field(display === undefined ? Buffer.alloc(0) : Buffer.from(display)), field(Buffer.from('MIT-MAGIC-COOKIE-1')), field(cookie)]);
}
async function firstLine(stream, child) {
  return new Promise((resolve, reject) => {
    let data = '';
    let settled = false;
    const finish = (error, line) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      stream.off('data', onData);
      stream.off('end', onEnd);
      stream.off('close', onEnd);
      stream.off('error', onError);
      child.off('exit', onExit);
      child.off('error', onError);
      error ? reject(error) : resolve(line);
    };
    const timer = setTimeout(() => finish(new Error('MP-08: desktop readiness timeout')), 5000);
    const onData = chunk => { data += chunk; if (data.length > 4096) finish(new Error('MP-11: invalid desktop readiness')); else if (data.includes('\n')) finish(null, data.split('\n')[0]); };
    const onEnd = () => finish(new Error('MP-08: desktop child closed readiness pipe'));
    const onExit = () => finish(new Error('MP-08: desktop child exited before readiness'));
    const onError = () => finish(new Error('MP-08: desktop executable unavailable'));
    if (child.exitCode !== null || child.signalCode !== null) { onExit(); return; }
    if (stream.readableEnded || stream.destroyed) { onEnd(); return; }
    stream.on('data', onData);
    stream.once('end', onEnd);
    stream.once('close', onEnd);
    stream.once('error', onError);
    child.once('exit', onExit);
    child.once('error', onError);
  });
}
export class LinuxOwnedDesktop {
  constructor(root, { environment = process.env, commands = {}, size = {width:1280,height:800}, screen = {}, readsScreen = Boolean(environment.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER) } = {}) {
    if(!size||![size.width,size.height].every(n=>Number.isSafeInteger(n)&&n>0&&n<=4096))throw new Error('MP-08: invalid owned desktop dimensions');
    this.size=Object.freeze({width:size.width,height:size.height});
    this.root = root; this.source = environment; this.uid = process.getuid?.(); this.commands = commands;
    this.children = []; this.known = new Map(); this.browserKnown = new Map(); this.current = null; this.starting = null;
    this.lifecycle = Promise.resolve();
    this.readsScreen = readsScreen; this.refused = null;
    this.screen = { offer: screenOffer, offersDri3, log: line => process.stderr.write(`${line}\n`), ...screen };
  }
  binding() { return this.current; }
  isLive() { return readyDesktops.has(this) && Boolean(this.current) && !this.children.some(({child,core})=>core&&(child.exitCode!==null||child.signalCode!==null)); }
  get child() { return this.children.find(item => item.name === 'bwrap')?.child ?? null; }
  get environment() { return this.current?.environment; }
  async launch(name, args, env, stdio = ['ignore', 'ignore', 'ignore'], { supervisor = false, role = name } = {}) {
    const core = ['Xvfb', 'bwrap', 'openbox', 'dbus-daemon'].includes(name);
    const target = this.browserUser && !supervisor ? this.browserUser.command(this.commands[name] ?? name, args) : {binary:this.commands[name] ?? name,args};
    const command = core ? desktopCommand(target.binary, target.args) : target;
    const child = spawn(command.binary, command.args, { env, stdio });
    // Attach before the first asynchronous boundary to prevent unhandled spawn errors.
    child.on('error', () => {});
    const record = { child, identity: null, core, name: role }; this.children.push(record);
    if (!child.pid) throw new Error('MP-08: desktop executable unavailable');
    record.identity = await processIdentity(child.pid);
    if (!record.identity) throw new Error('MP-11: desktop child ownership unavailable');
    return child;
  }
  // MP-08/MP-11: installed descriptors are resolved inside this desktop user.
  async installedApplications({signal}={}) {
    const binding=this.current;
    if(!binding)throw Error('MP-08: native desktop unavailable');
    const result=await desktopApplication({op:'list'},binding.environment,signal);
    if(this.current!==binding)throw Error('MP-11: stale application desktop');
    return result;
  }
  async launchApplication(applicationId,{signal,observe}={}) {
    const binding=this.current;
    if(!binding)throw Error('MP-08: native desktop unavailable');
    const app=await desktopApplication({op:'resolve',application_id:applicationId},binding.environment,signal);
    if(signal?.aborted || this.current!==binding)throw Error('MP-11: application launch cancelled');
    const target=this.browserUser?this.browserUser.command(app.argv[0],app.argv.slice(1)):{binary:app.argv[0],args:app.argv.slice(1)};
    const command=desktopCommand(target.binary,target.args);
    const child=await this.launch(command.binary,command.args,binding.environment,undefined,{supervisor:true});
    const record=this.children.find(item=>item.child===child);
    let settling=null;
    const settleRecord=()=>{
      this.children=this.children.filter(item=>item!==record);
      return settling??=settleOwned([record]);
    };
    const stop=()=>void settleRecord().catch(()=>{});
    signal?.addEventListener('abort',stop,{once:true});
    try {
      if(signal?.aborted || this.current!==binding)throw Error('MP-11: application launch cancelled');
      const observation=await observe?.();
      if(signal?.aborted || this.current!==binding)throw Error('MP-11: application launch cancelled');
      return {application_id:app.application_id,name:app.name,launched:true,...(observation?{observation}:{})};
    } catch(error) {await settleRecord();throw error;}
    finally {signal?.removeEventListener('abort',stop);}

  }
  async renderProcesses() {
    const roots=this.children.filter(({child,identity})=>identity&&child.exitCode===null&&child.signalCode===null);
    const processes=await observedDescendants(roots.map(({identity})=>identity));
    const browserIds=new Set(roots.filter(({browser})=>browser).map(({identity})=>identity.pid));
    for(let changed=true;changed;){changed=false;for(const item of processes)if(!browserIds.has(item.pid)&&browserIds.has(item.parent)){browserIds.add(item.pid);changed=true}}
    for(const item of processes)if(browserIds.has(item.pid))this.browserKnown.set(item.pid,item);
    return {processes,browser_processes:processes.filter(item=>browserIds.has(item.pid))};
  }
  async ownedProcesses() {
    const roots=this.children.filter(({child,identity})=>identity && child.exitCode===null && child.signalCode===null).map(({identity})=>identity);
    const current=await descendants(roots);
    for(const item of current)this.known.set(item.pid,item);
    return current;
  }
  async recordOwned(child, browser = false) {
    const identity=await processIdentity(child.pid);
    if(!identity)throw new Error('MP-11: graphical process ownership unavailable');
    this.children.push({child,identity,core:false,browser});
  }
  async browserProcesses() {
    const current=await descendants(this.children.filter(({child,identity,browser})=>browser && identity && child.exitCode===null && child.signalCode===null).map(({identity})=>identity));
    for(const item of current)this.browserKnown.set(item.pid,item);
    return current;
  }
  // MP-08/MP-10: a browser crash does not retire the user's other apps or X11
  // identity. Use only verified browser roots/descendants, including orphans
  // already observed before their supervisor exited.
  stopBrowser() { return this.serial(() => this.stopBrowserNow()); }
  async stopBrowserNow() {
    const browser=this.children.filter(item=>item.browser);
    const known=await descendants([...browser.map(item=>item.identity).filter(Boolean),...this.browserKnown.values()]);
    for(const item of known)this.browserKnown.set(item.pid,item);
    await settleOwned(browser,[...this.browserKnown.values()]);
    this.children=this.children.filter(item=>!browser.includes(item));
    for(const item of this.browserKnown.values())if(this.known.get(item.pid)?.started===item.started)this.known.delete(item.pid);
    this.browserKnown.clear();
  }
  // MP-08/MP-11 (row 548): start, stop and stopBrowser share this desktop's children, known set and runtime directory across awaits.
  // They run one at a time, so a late stop can never remove the runtime or forget the children of a desktop started after it began.
  serial(operation) {
    const run = this.lifecycle.then(operation);
    this.lifecycle = run.catch(() => {});
    return run;
  }
  start() { return this.serial(() => this.startNow()); }
  async startNow() {
    if (this.current) {
      if (this.children.some(({ child, core }) => core && (child.exitCode !== null || child.signalCode !== null))) throw new Error('MP-08: owned desktop unavailable; explicitly stop/start');
      return this.current;
    }
    return this.create();
  }
  async create(refused) {
    if(this.uid===0 && !this.browserUser){
      this.browserUser=await rootBrowserUser(this.root);
      this.root=this.browserUser.root; this.uid=this.browserUser.uid;
    }
    desktopEnvironment(this.source, this.root, this.uid, { allowHostAudio: false });
    // MP-08/MP-10/MP-11: the Python supervisor otherwise hides a missing
    // executable behind a child-readiness exit. Name only fixed prerequisites,
    // never the operator's command overrides or private PATH entries.
    for (const name of ['bwrap', 'Xvfb', 'dbus-daemon', 'openbox', 'setxkbmap']) {
      const binary = this.commands[name] ?? name;
      const candidates = binary.includes('/') ? [binary] : (this.source.PATH ?? '/bin:/usr/bin').split(path.delimiter).map(root => path.join(root || '.', binary));
      let available = false;
      for (const candidate of candidates) {
        try { await access(candidate, 1); available = true; break; } catch {}
      }
      if (!available) throw new Error(`MP-08: owned desktop prerequisite unavailable (${name})`);
    }
    await mkdir(this.root, { recursive: true, mode: 0o700 });
    this.runtime = await mkdtemp(path.join(this.root, 'desktop-'));
    let screen;
    try {
      if(this.browserUser){
        const directory=await open(this.runtime,'r');
        try{await directory.chown(this.browserUser.uid,this.browserUser.gid);}finally{await directory.close();}
      }
      const env = desktopEnvironment(
        this.browserUser ? { ...this.source, ...this.browserUser.environment(this.source) } : this.source,
        this.runtime,
        this.uid,
        { allowHostAudio: !this.browserUser },
      );
      if(this.browserUser)env.CHARIOX_OWNED_DESKTOP_UID=String(this.browserUser.uid);
      screen = await this.startScreen(env, refused);
      await this.startSession(env);
      this.screen.log(screenLogLine(screen));
      this.current = Object.freeze({ surface_id: `desktop-${randomUUID()}`, generation: randomUUID(), screen: screen.kind, ownedProcesses: () => this.ownedProcesses(), browserProcesses: () => this.browserProcesses(), renderProcesses: () => this.renderProcesses(), browser: () => this.browser?.() ?? null, ...this.size, environment: Object.freeze(env) });
      readyDesktops.add(this);
      return this.current;
    } catch (error) {
      await this.stopNow();
      // A desktop that does not get ready on the chip's screen is not lost: this start goes to the software screen and says why.
      if (screen?.kind === 'chip') return this.create('start_failed');
      throw error;
    }
  }
  // Takes the screen the machine offers, says which one and why, and returns its kind. The chip's screen counts only when its
  // running X server offers DRI3; one without it, or that ended in use, is not tried again by this kernel, so the pages stay on a screen that holds.
  async startScreen(env, refused) {
    refused ??= this.refused;
    let offer = refused ? { kind: 'software', reason: refused }
      : this.screen.offer(this.source, { otherUser: Boolean(this.browserUser), readsScreen: this.readsScreen, commands: this.commands });
    if (offer.kind === 'chip') {
      let reason = null;
      try {
        env.DISPLAY = `:${await this.startServer('chip', env, offer.node)}`;
        if (!await this.screen.offersDri3(env)) this.refused = reason = 'no_dri3';
      } catch { reason = 'start_failed'; }
      if (reason) { await this.stopServer('chip', env); delete env.DISPLAY; offer = { kind: 'software', reason }; }
    }
    if (offer.kind === 'software') env.DISPLAY = `:${await this.startServer('software', env)}`;
    return offer;
  }
  // MP-11: the compositor's folder is private to this desktop and only the X server is told of it. No program of the desktop is.
  async startCompositor(env, node) {
    const folder = path.join(this.runtime, 'compositor');
    await mkdir(folder, { mode: 0o700 });
    await writeFile(path.join(folder, 'phoc.ini'), compositorSettings(this.size), { mode: 0o600, flag: 'wx' });
    const child = await this.launch('bwrap', ['--dev-bind', '/', '/', '--bind', this.runtime, '/tmp', '--die-with-parent', '--',
      this.commands.phoc ?? 'phoc', '-C', '/tmp/compositor/phoc.ini'],
    { ...compositorEnvironment(env, node, '/tmp/compositor'), TMPDIR: '/tmp' }, undefined, { role: 'phoc' });
    for (const end = Date.now() + 5000; ;) {
      if (child.exitCode !== null || child.signalCode !== null) throw new Error('MP-08: desktop child exited before readiness');
      try { if (lstatSync(path.join(folder, 'wayland-0')).isSocket()) return; } catch (error) { if (error.code !== 'ENOENT') throw error; }
      if (Date.now() >= end) throw new Error('MP-08: desktop readiness timeout');
      await delay(20);
    }
  }
  // Ends the X server (and the compositor below it) and removes what it left, so that another one can start in the same desktop.
  async stopServer(kind, env) {
    const server = this.children.filter(({ name }) => name === 'bwrap' || name === 'phoc');
    this.children = this.children.filter(item => !server.includes(item));
    await settleOwned(server.filter(({ child }) => child.pid));
    await rm(env.XAUTHORITY, { force: true });
    await rm(path.join(this.runtime, 'compositor'), { recursive: true, force: true });
  }
  // Starts the X server of this desktop; the display number it took.
  async startServer(kind, env, node) {
      if (kind === 'chip') await this.startCompositor(env, node);
      const cookie = randomBytes(16);
      let display;
      const authority=await open(env.XAUTHORITY,'wx',0o600);
      try {
      await authority.writeFile(authorityCookie(cookie));
      if(this.browserUser)await authority.chown(this.browserUser.uid,this.browserUser.gid);
      // MP-08 / MP-11: Xvfb hardcodes /tmp for sockets and compiled keymaps,
      // ignoring TMPDIR. Bind only its owned runtime there; no global temp
      // permissions are required. Keep the network/IPC namespaces shared so
      // ordinary clients use the cookie-authenticated abstract X11 socket.
      // Its exclusive bind also keeps displayfd allocation safe across kernels.
      const x = await this.launch('bwrap', [
        '--dev-bind', '/', '/', '--bind', this.runtime, '/tmp', '--die-with-parent', '--',
        ...(kind === 'chip' ? [this.commands.Xwayland ?? 'Xwayland', '-displayfd', '3', '-geometry', `${this.size.width}x${this.size.height}`]
          : [this.commands.Xvfb ?? 'Xvfb', '-displayfd', '3', '-screen', '0', `${this.size.width}x${this.size.height}x24`]),
        '-auth', '/tmp/Xauthority', '-nolisten', 'tcp', '-noreset',
      ], { ...env, TMPDIR: '/tmp', XAUTHORITY: '/tmp/Xauthority', ...(kind === 'chip' ? { XDG_RUNTIME_DIR: '/tmp/compositor', WAYLAND_DISPLAY: 'wayland-0' } : {}) }, ['ignore', 'ignore', 'ignore', 'pipe']);
      display = await firstLine(x.stdio[3], x);
      x.stdio[3].destroy();
      if (!/^\d{1,5}$/.test(display)) throw new Error('MP-11: invalid owned display');
      await authority.truncate(0);
      const readyCookie=authorityCookie(cookie,display);
      await authority.write(readyCookie,0,readyCookie.length,0);
      } finally {await authority.close();}
      cookie.fill(0);
      return display;
  }
  // The buses, the keyboard layout and the window manager on that X server.
  async startSession(env) {
      // Filesystem socket paths fail for long kernel state roots; AT-SPI's
      // fallback listener also hardcodes /tmp. Own both EXTERNAL-authenticated
      // buses explicitly, with short unique abstract addresses.
      const startBus = async (options, addressKey) => {
        const address = desktopBusAddress();
        // Activated registry children inherit the bus daemon's launch env.
        // They must discover this owned bus rather than starting a default one.
        env[addressKey] = address;
        const bus = await this.launch('dbus-daemon', [...options, '--nofork', `--address=${address}`, '--print-address=3'], env, ['ignore', 'ignore', 'ignore', 'pipe']);
        const ready = await firstLine(bus.stdio[3], bus);
        bus.stdio[3].destroy();
        if (!ready.startsWith(`${address},guid=`)) throw new Error('MP-11: invalid owned desktop bus');
        return ready;
      };
      env.DBUS_SESSION_BUS_ADDRESS = await startBus(['--session'], 'DBUS_SESSION_BUS_ADDRESS');
      const a11yConfigs = ['/etc/at-spi2/accessibility.conf', '/usr/share/defaults/at-spi2/accessibility.conf'];
      const config = await (async () => { for (const file of a11yConfigs) { try { await access(file); return file; } catch (error) { if (error.code !== 'ENOENT') throw error; } } })();
      if (!config) throw new Error('MP-08: AT-SPI bus configuration unavailable');
      env.AT_SPI_BUS_ADDRESS = await startBus([`--config-file=${config}`], 'AT_SPI_BUS_ADDRESS');
      const keymap=await this.launch('setxkbmap',['-layout','us'],env);
      const keymapExit = keymap.exitCode !== null ? keymap.exitCode
        : keymap.signalCode !== null ? null
        : await new Promise(resolve => {
            let settled = false;
            const finish = code => {
              if (settled) return;
              settled = true;
              clearTimeout(timer);
              keymap.off('exit', onExit);
              keymap.off('error', onErr);
              resolve(code);
            };
            const onExit = code => finish(code);
            const onErr = () => finish(null);
            const timer = setTimeout(() => finish(null), 5000);
            keymap.once('exit', onExit);
            keymap.once('error', onErr);
          });
      if(keymapExit!==0)throw new Error('MP-08: owned display keymap unavailable');
      await this.launch('openbox', ['--sm-disable'], env);
      await delay(100);
      const failed=this.children.find(({child,core}) => core && (child.exitCode !== null || child.signalCode !== null));
      if(failed)throw new Error(`MP-08: desktop failed to become ready (${failed.name}, exit ${failed.child.exitCode ?? 'signal'})`);
  }
  stop() { return this.serial(() => this.stopNow()); }
  async stopNow() {
    readyDesktops.delete(this);
    const chip = this.current?.screen === 'chip' ? this.current.environment : null;
    this.current = null;
    // This stop owns what exists now: the fields are emptied before the first await.
    const children = this.children, known = [...this.known.values()], runtime = this.runtime;
    this.children = []; this.known = new Map(); this.browserKnown = new Map(); this.runtime = null;
    try {
      // The Browser's end can be seen before the end of the screen under it, so the screen itself is asked as well.
      if (chip && (children.some(({ name, child }) => (name === 'bwrap' || name === 'phoc') && (child.exitCode !== null || child.signalCode !== null))
        || !await this.screen.offersDri3(chip))) this.refused = 'chip_screen_ended';
      await settleOwned(children.filter(({child}) => child.pid), known);
    } finally {
      if (runtime) await rm(runtime, { recursive: true, force: true });
    }
  }
  close() { return this.stop(); }
}
