// Row 1764: real Chrome plays our own tones in a small popup window like the keepalive one: a song served from its
// file with seeking and its end, a live station, no person's cookie for the station, and no further page.
import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createServer } from "node:https";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { AppSoundPlayer } from "./kernel-browser-app-sound.mjs";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";
import { launchArguments } from "./kernel-browser-process.mjs";

const CHROME = process.env.CHARIOX_TEST_CHROMIUM || "/usr/bin/google-chrome";
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));

/** Our own 440 Hz tone, 16 bit stereo at 48 kHz. `endless`: a header that promises more than ever comes. */
function tone(seconds, endless = false) {
  const samples = 48_000 * seconds, data = Buffer.alloc(samples * 4), head = Buffer.alloc(44);
  for (let i = 0; i < samples; i++) { const v = Math.round(3_000 * Math.sin(i * 2 * Math.PI * 440 / 48_000)); data.writeInt16LE(v, i * 4); data.writeInt16LE(v, i * 4 + 2); }
  const size = endless ? 0x7fffff00 : data.length;
  head.write("RIFF", 0); head.writeUInt32LE(size + 36, 4); head.write("WAVEfmt ", 8); head.writeUInt32LE(16, 16); head.writeUInt16LE(1, 20); head.writeUInt16LE(2, 22);
  head.writeUInt32LE(48_000, 24); head.writeUInt32LE(192_000, 28); head.writeUInt16LE(4, 32); head.writeUInt16LE(16, 34); head.write("data", 36); head.writeUInt32LE(size, 40);
  return Buffer.concat([head, data]);
}

async function connect(url) {
  const socket = new WebSocket(url), pending = new Map(), listeners = new Set();
  let last = 0;
  await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject; });
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data), call = pending.get(message.id);
    if (!call) { for (const listener of [...listeners]) listener(message); return; }
    pending.delete(message.id);
    if (message.error) call.reject(new Error(message.error.message)); else call.resolve(message.result);
  };
  return {
    subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    send: (method, params = {}, sessionId) => new Promise((resolve, reject) => { const id = ++last; pending.set(id, { resolve, reject }); socket.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) })); }),
    close: () => socket.close(),
  };
}

test("real Chrome plays a song from its file and a live station in the small window", { timeout: 60_000 }, async t => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-app-sound-e2e-"));
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));
  const song = path.join(root, "song.wav"), short = path.join(root, "short.wav"), broken = path.join(root, "broken.mp3");
  await Promise.all([writeFile(song, tone(30)), writeFile(short, tone(1)), writeFile(broken, "no sound at all")]);
  execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=localhost", "-keyout", path.join(root, "key"), "-out", path.join(root, "cert")], { stdio: "ignore" });
  const heard = [];
  const station = createServer({ key: await readFile(path.join(root, "key")), cert: await readFile(path.join(root, "cert")) }, (request, response) => {
    if (request.url === "/set") { response.setHeader("Set-Cookie", "person=known; Secure; SameSite=None"); response.end("set"); return; }
    if (request.url !== "/live") { if (request.url !== "/silent") response.end(); return; }
    heard.push(request.headers);
    response.writeHead(200, { "Content-Type": "audio/wav" });
    response.write(tone(2, true));
    const more = setInterval(() => response.write(tone(1).subarray(44)), 900);
    response.on("close", () => { clearInterval(more); heard.at(-1).closed = true; });
  });
  await new Promise(resolve => station.listen(0, "127.0.0.1", resolve));
  t.after(() => { station.closeAllConnections(); station.close(); });
  const radio = `https://localhost:${station.address().port}`;

  const args = launchArguments(path.join(root, "profile"), true).filter(arg => arg !== "--remote-debugging-pipe");
  const chrome = spawn(CHROME, [...args, "--remote-debugging-port=0", "--no-sandbox", "--disable-gpu", "--mute-audio", "--ignore-certificate-errors"], { stdio: ["ignore", "ignore", "pipe"] });
  t.after(async () => { const gone = new Promise(resolve => chrome.once("exit", resolve)); chrome.kill(); await gone; });
  const url = await new Promise((resolve, reject) => {
    let text = "";
    chrome.stderr.on("data", part => { text += part; const found = /DevTools listening on (ws:\S+)/.exec(text); if (found) resolve(found[1]); });
    chrome.once("exit", () => reject(new Error(text)));
  });
  const connection = await connect(url);
  t.after(() => connection.close());
  const pages = async () => (await connection.send("Target.getTargets")).targetInfos.filter(({ type }) => type === "page");
  // As the host opens its keepalive window: a small about:blank popup.
  const [opener] = await pages();
  const { sessionId } = await connection.send("Target.attachToTarget", { targetId: opener.targetId, flatten: true });
  await connection.send("Runtime.evaluate", { expression: "!!window.open('about:blank', 'keep', 'popup,width=64,height=64')", userGesture: true }, sessionId);
  await connection.send("Page.navigate", { url: `${radio}/set` }, sessionId);
  await wait(500);
  const { cookies } = await connection.send("Storage.getCookies");
  assert.ok(cookies.some(({ name }) => name === "person"), "the person's browser has a cookie of the station");
  const small = (await pages()).find(({ targetId }) => targetId !== opener.targetId), before = (await pages()).length;
  const sound = new AppSoundPlayer({ target: () => ({ connection, targetId: small.targetId }), startMs: 3_000 });
  const until = async state => { for (let i = 0; i < 80 && sound.status().state !== state; i++) await sound.signal.wait(sound.signal.count, 100); assert.equal(sound.status().state, state); };
  // The first sound of a browser opens its sound output, which takes a second or two.
  const runsPast = async position => {
    let at = 0;
    for (let i = 0; i < 40 && at <= position; i++) { await wait(100); at = (await sound.volume({ volume: 0.15 })).position_ms; }
    assert.ok(at > position, `it runs on: ${at}`);
  };

  await t.test("a song of several chunks: it runs, seeks, pauses and goes on", async () => {
    const played = await sound.play({ source: { kind: "file", path: song, type: "audio/wav" }, volume: 0.15 });
    assert.equal(played.state, "playing", JSON.stringify(played));
    assert.equal(played.duration_ms, 30_000);
    const sought = await sound.seek({ position_ms: 25_000 });
    assert.ok(sought.position_ms >= 25_000, JSON.stringify(sought));
    await runsPast(25_200);
    const paused = await sound.pause();
    assert.equal(paused.state, "paused");
    assert.ok(paused.position_ms > 25_200 && paused.position_ms < 29_000, `the last chunk plays: ${paused.position_ms}`);
    assert.equal((await sound.resume()).state, "playing");
    await runsPast(paused.position_ms + 200);
  });
  await t.test("a song that ends says so", async () => {
    assert.equal((await sound.play({ source: { kind: "file", path: short, type: "audio/wav" } })).state, "playing");
    await until("ended");
  });
  await t.test("a file that is no sound says so", async () => {
    const { state, reason } = await sound.play({ source: { kind: "file", path: broken, type: "audio/mpeg" } });
    assert.deepEqual([state, reason], ["failed", "cannot_play"]);
  });
  await t.test("a station plays live, learns nothing of the person, and Pause ends its stream", async () => {
    assert.equal((await sound.play({ source: { kind: "stream", url: `${radio}/live` }, volume: 0.15 })).state, "playing");
    assert.ok(heard.length > 0);
    assert.deepEqual(heard.map(({ cookie, referer }) => [cookie, referer]), heard.map(() => [undefined, undefined]), "no cookie, no page");
    const asked = heard.length;
    await sound.pause();
    for (let i = 0; i < 30 && !heard.every(({ closed }) => closed); i++) await wait(100);
    assert.ok(heard.every(({ closed }) => closed));
    assert.equal((await sound.resume()).state, "playing");
    assert.ok(heard.length > asked);
  });
  await t.test("a silent station is given up", async () => {
    const { state, reason } = await sound.play({ source: { kind: "stream", url: `${radio}/silent` } });
    assert.deepEqual([state, reason], ["failed", "no_answer"]);
  });
  assert.equal((await pages()).length, before, "no page was added");
  assert.equal((await pages()).find(({ targetId }) => targetId === small.targetId).url, "about:blank", "the small window stays the blank one");
});

test("the machine's own browser host plays it with no Tab open and none shown", { timeout: 60_000 }, async t => {
  // On Linux the browser's private mount namespace bind-mounts its own directory over /tmp, hiding /tmp paths from Extensions.loadUnpacked.
  const underTmp = dir => dir === "/tmp" || dir.startsWith("/tmp/");
  const tmp = path.resolve(os.tmpdir()), home = path.resolve(os.homedir());
  const base = underTmp(tmp) ? (underTmp(home) ? "/var/tmp" : path.join(home, ".cache")) : tmp;
  await mkdir(base, { recursive: true });
  const root = await mkdtemp(path.join(base, "chariox-app-sound-host-")), song = path.join(root, "song.wav");
  await writeFile(song, tone(30));
  const headless = process.env.CHARIOX_KERNEL_BROWSER_HEADLESS;
  process.env.CHARIOX_KERNEL_BROWSER_HEADLESS = "1";
  const appStorageRoot = path.join(root, "app-storage");
  await mkdir(appStorageRoot, { recursive: true, mode: 0o700 });
  const host = new KernelBrowserHost(path.join(root, "browser"), { appStorageRoot });
  t.after(async () => {
    await host.stop().catch(() => {});
    if (headless === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_HEADLESS; else process.env.CHARIOX_KERNEL_BROWSER_HEADLESS = headless;
    await rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  });
  let id = 0;
  const ask = async (method, params) => { const reply = await host.handle({ id: ++id, method, params }); assert.equal(reply.ok, true, JSON.stringify(reply)); return reply.result; };
  const runsPast = async position => {
    let at = 0;
    for (let i = 0; i < 40 && at <= position; i++) { await wait(100); at = (await ask("host.sound", { action: "volume", volume: 0.15 })).position_ms; }
    assert.ok(at > position, `it runs on: ${at}`);
    return at;
  };
  const played = await ask("host.sound", { action: "play", source: { kind: "file", path: song, type: "audio/wav" }, volume: 0.15 });
  assert.equal(played.state, "playing", JSON.stringify(played));
  await runsPast(300);
  assert.deepEqual((await ask("host.browser", { op: "state" })).tabs, []);
  const { tab_id, generation } = await ask("host.browser", { op: "open", url: "about:blank" });
  await ask("host.browser", { op: "close", tab_id, generation });
  await runsPast((await ask("host.sound", { action: "volume", volume: 0.15 })).position_ms + 300);
  const { position_ms: jumped } = await ask("host.sound", { action: "seek", position_ms: 12_000 });
  assert.equal(jumped, 12_000);
  await wait(2_500); // it plays on and nobody asks
  const told = ask("host.sound", { action: "wait", after: (await ask("host.sound", { action: "wait" })).signal, wait_ms: 10_000 });
  host.chromium.child.kill("SIGKILL");
  const { state, reason, position_ms } = await told;
  assert.deepEqual([state, reason], ["failed", "browser_stopped"]);
  const again = await ask("host.sound", { action: "resume" });
  assert.equal(again.state, "playing", JSON.stringify(again));
  assert.ok(position_ms > 12_800 && position_ms < 16_000, `where it was when the browser went: ${position_ms}`);
  assert.ok(again.position_ms >= position_ms - 300 && again.position_ms < position_ms + 1_500, `it goes on there: ${again.position_ms}`);
  // For a screen elsewhere: its frames come from the first moment, and none for this machine alone.
  assert.deepEqual(await ask("host.sound", { action: "frames" }), { frames: [], listening: false });
  const listen = async ms => {
    let count = 0, listening = true;
    for (const end = Date.now() + ms; Date.now() < end && listening;) {
      const told = await ask("host.sound", { action: "frames", wait_ms: 200 });
      ({ listening } = told);
      count += told.frames.length;
    }
    return { count, listening };
  };
  const away = await ask("host.sound", { action: "play", source: { kind: "file", path: song, type: "audio/wav" }, volume: 0.15, listener: true });
  assert.equal(away.state, "playing", JSON.stringify(away));
  const heard = await listen(2_000);
  assert.ok(heard.listening && heard.count > 70, `2 s of 50 frames each: ${JSON.stringify(heard)}`);
  await ask("host.sound", { action: "pause" });
  await listen(400);
  assert.deepEqual(await listen(600), { count: 0, listening: true }, "a pause is silent and stays ready");
  assert.equal((await ask("host.sound", { action: "play", source: { kind: "file", path: song, type: "audio/wav" }, volume: 0.15 })).state, "playing");
  assert.deepEqual(await ask("host.sound", { action: "frames" }), { frames: [], listening: false });
  // Paused before it ran: Play still brings it, at its place.
  const starting = ask("host.sound", { action: "play", source: { kind: "file", path: song, type: "audio/wav" }, position_ms: 5_000, volume: 0.15 });
  for (const { state, reason } of [await ask("host.sound", { action: "pause" }), await starting]) assert.deepEqual([state, reason], ["paused", null]);
  const late = await ask("host.sound", { action: "resume" });
  assert.equal(late.state, "playing", JSON.stringify(late));
  await runsPast(5_100);
});
