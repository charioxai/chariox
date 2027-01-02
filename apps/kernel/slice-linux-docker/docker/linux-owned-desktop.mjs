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
import { processIdentity, settleOwned, descendants, observedDescendants } from './linux-owned-process.mjs';
import {
  screenOffer,
  screenLogLine,
  compositorSettings,
  compositorEnvironment,
  waitForWaylandSocket,
  offersDri3,
} from './linux-owned-screen.mjs';
const readyDesktops = new WeakSet();
export const ownsDesktopDisplay = desktop => desktop?.isLive?.() === true &&
  Number.isSafeInteger(desktop.child?.pid) && desktop.child.pid > 1;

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
  if (pulseServer) {
    env.PULSE_SERVER = pulseServer;
    // Give the kernel Browser its own PipeWire/PulseAudio identity and disable
    // WirePlumber stream-property persistence (`state.restore-props=false`) so
    // temporary mutes while listening never stick across restarts or cross-apply
    // to the phone's kiosk Chromium UI (Assistant/live voice).
    env.PULSE_PROP_OVERRIDE = 'application.name=chariox-browser application.id=chariox-kernel-browser state.restore-props=false';
    env.PIPEWIRE_PROPS = '{ application.name = chariox-browser application.id = chariox-kernel-browser state.restore-props = false }';
  }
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
  constructor(root, { environment = process.env, commands = {}, size = {width:1280,height:800}, screen = {} } = {}) {
    if(!size||![size.width,size.height].every(n=>Number.isSafeInteger(n)&&n>0&&n<=4096))throw new Error('MP-08: invalid owned desktop dimensions');
    this.size=Object.freeze({width:size.width,height:size.height});
    this.root = root; this.source = environment; this.uid = process.getuid?.(); this.commands = commands;
    this.screen = {
      offer: screen.offer ?? screenOffer,
      offersDri3: screen.offersDri3 ?? offersDri3,
      log: screen.log ?? (line => process.stderr.write(`${line}\n`)),
      onRefuse: screen.onRefuse ?? null,
    };
    this.refused = screen.refused ?? null;
    this.compositorRuntime = null;
    this.children = []; this.known = new Map(); this.browserKnown = new Map(); this.current = null; this.starting = null;
    this.lifecycle = Promise.resolve();
  }
  refuseChipScreen(reason = 'browser_start_failed') {
    this.refused = reason;
    this.screen.onRefuse?.(reason);
  }
  binding() { return this.current; }
  isLive() { return readyDesktops.has(this) && Boolean(this.current) && !this.children.some(({child,core})=>core&&(child.exitCode!==null||child.signalCode!==null)); }
  get child() { return this.children.find(item => item.name === 'bwrap')?.child ?? null; }
  get environment() { return this.current?.environment; }
  async launch(name, args, env, stdio = ['ignore', 'ignore', 'ignore'], { supervisor = false } = {}) {
    const core = ['Xvfb', 'bwrap', 'phoc', 'openbox', 'dbus-daemon'].includes(name);
    const target = this.browserUser && !supervisor ? this.browserUser.command(this.commands[name] ?? name, args) : {binary:this.commands[name] ?? name,args};
    const command = core ? desktopCommand(target.binary, target.args) : target;
    const child = spawn(command.binary, command.args, { env, stdio });
    // Attach before the first asynchronous boundary to prevent unhandled spawn errors.
    child.on('error', () => {});
    const record = { child, identity: null, core, name }; this.children.push(record);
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
  async create() {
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
    let offer = null;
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
      const cookie = randomBytes(16);
      let display;
      offer = this.refused
        ? { kind: 'software', reason: this.refused }
        : this.screen.offer(this.source, { otherUser: Boolean(this.browserUser), commands: this.commands });
      const authority=await open(env.XAUTHORITY,'wx',0o600);
      const writeWildcardCookie = async () => {
        await authority.truncate(0);
        const wild = authorityCookie(cookie);
        await authority.write(wild, 0, wild.length, 0);
      };
      const writeReadyCookie = async disp => {
        await authority.truncate(0);
        const ready = authorityCookie(cookie, disp);
        await authority.write(ready, 0, ready.length, 0);
      };
      try {
      await writeWildcardCookie();
      if(this.browserUser)await authority.chown(this.browserUser.uid,this.browserUser.gid);
      if (offer.kind === 'chip') {
        const beforeCount = this.children.length;
        // Keep phoc's Wayland socket and config outside this.runtime so Chromium's /tmp bind never sees them.
        const wlDir = await mkdtemp(path.join(this.root, 'compositor-'));
        this.compositorRuntime = wlDir;
        const phocConfig = path.join(wlDir, 'phoc.ini');
        let reason = null;
        try {
          await writeFile(phocConfig, compositorSettings(this.size), { mode: 0o600 });
          const compositor = await this.launch('phoc', ['-C', phocConfig], compositorEnvironment(env, offer.node, wlDir));
          const waylandSocket = await waitForWaylandSocket(wlDir, compositor);
          const x = await this.launch('bwrap', [
            '--dev-bind', '/', '/', '--bind', this.runtime, '/tmp', '--bind', wlDir, '/var/tmp', '--die-with-parent', '--',
            this.commands.Xwayland ?? 'Xwayland', '-displayfd', '3', '-geometry', `${this.size.width}x${this.size.height}`,
            '-auth', '/tmp/Xauthority', '-nolisten', 'tcp', '-noreset',
          ], {
            ...env,
            TMPDIR: '/tmp',
            XAUTHORITY: '/tmp/Xauthority',
            XDG_RUNTIME_DIR: '/var/tmp',
            WAYLAND_DISPLAY: waylandSocket,
          }, ['ignore', 'ignore', 'ignore', 'pipe']);
          const chipDisplay = await firstLine(x.stdio[3], x, 2500);
          x.stdio[3].destroy();
          if (!/^\d{1,5}$/.test(chipDisplay)) throw new Error('MP-11: invalid owned display');
          await writeReadyCookie(chipDisplay);
          // Start check: confirm Xwayland actually offers DRI3 on the GPU before binding Chromium.
          if (!await this.screen.offersDri3({ DISPLAY: `:${chipDisplay}`, XAUTHORITY: env.XAUTHORITY })) {
            const crashed = this.children.slice(beforeCount).some(({ name, child }) =>
              (name === 'bwrap' || name === 'phoc') && (child.exitCode !== null || child.signalCode !== null));
            reason = crashed ? 'start_failed' : 'no_dri3';
          } else {
            display = chipDisplay;
          }
        } catch {
          reason = 'start_failed';
        }
        if (reason) {
          this.refuseChipScreen(reason);
          const added = this.children.splice(beforeCount);
          for (const { child } of added) for (const stream of child.stdio ?? []) stream?.destroy?.();
          await settleOwned(added.filter(({ child }) => child.pid)).catch(() => {});
          this.compositorRuntime = null;
          await rm(wlDir, { recursive: true, force: true }).catch(() => {});
          await writeWildcardCookie();
          offer = { kind: 'software', reason };
        }
      }
      if (display === undefined) {
        // MP-08 / MP-11: Xvfb hardcodes /tmp for sockets and compiled keymaps,
        // ignoring TMPDIR. Bind only its owned runtime there; no global temp
        // permissions are required. Keep the network/IPC namespaces shared so
        // ordinary clients use the cookie-authenticated abstract X11 socket.
        // Its exclusive bind also keeps displayfd allocation safe across kernels.
        const x = await this.launch('bwrap', [
          '--dev-bind', '/', '/', '--bind', this.runtime, '/tmp', '--die-with-parent', '--',
          this.commands.Xvfb ?? 'Xvfb', '-displayfd', '3', '-screen', '0', `${this.size.width}x${this.size.height}x24`,
          '-auth', '/tmp/Xauthority', '-nolisten', 'tcp', '-noreset',
        ], { ...env, TMPDIR: '/tmp', XAUTHORITY: '/tmp/Xauthority' }, ['ignore', 'ignore', 'ignore', 'pipe']);
        display = await firstLine(x.stdio[3], x);
        x.stdio[3].destroy();
        if (!/^\d{1,5}$/.test(display)) throw new Error('MP-11: invalid owned display');
        await writeReadyCookie(display);
      }
      } finally {await authority.close();}
      cookie.fill(0);
      env.DISPLAY = `:${display}`;
      this.screen.log(screenLogLine(offer));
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
      this.current = Object.freeze({ surface_id: `desktop-${randomUUID()}`, generation: randomUUID(), screen: offer.kind, ownedProcesses: () => this.ownedProcesses(), browserProcesses: () => this.browserProcesses(), renderProcesses: () => this.renderProcesses(), browser: () => this.browser?.() ?? null, ...this.size, environment: Object.freeze(env) });
      readyDesktops.add(this);
      return this.current;
    } catch (error) {
      const chipFailed = offer?.kind === 'chip';
      if (chipFailed) this.refuseChipScreen('start_failed');
      await this.stopNow();
      if (chipFailed) return this.create();
      throw error;
    }
  }
  stop() { return this.serial(() => this.stopNow()); }
  async stopNow() {
    if (this.current?.screen === 'chip' && this.children.some(({ name, child }) => (name === 'phoc' || name === 'bwrap') && (child.exitCode !== null || child.signalCode !== null))) {
      this.refuseChipScreen('chip_screen_ended');
    }
    readyDesktops.delete(this);
    this.current = null;
    // This stop owns what exists now: the fields are emptied before the first await.
    const children = this.children, known = [...this.known.values()], runtime = this.runtime, compositorRuntime = this.compositorRuntime;
    this.children = []; this.known = new Map(); this.browserKnown = new Map(); this.runtime = null; this.compositorRuntime = null;
    try {
      await settleOwned(children.filter(({child}) => child.pid), known);
    } finally {
      if (runtime) await rm(runtime, { recursive: true, force: true });
      if (compositorRuntime) await rm(compositorRuntime, { recursive: true, force: true });
    }
  }
  close() { return this.stop(); }
}
