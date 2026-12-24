// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1764: what the sound of an App reports, without a browser. The real one is in the .browser-test file.
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm, stat, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { AppSoundListener, AppSoundPlayer, SOUND_ORIGIN, soundRange } from "./kernel-browser-app-sound.mjs";
import { BrowserAudioHub } from "./kernel-browser-audio.mjs";

const station = url => ({ kind: "stream", url });

function browser(answers = {}) {
  const calls = [], starts = [], answered = [], shown = [], listeners = new Set();
  const connection = {
    subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    async send(method, params, sessionId) {
      if (method === "Target.attachToTarget") return { sessionId: `on-${params.targetId}` };
      if (method === "Emulation.setFocusEmulationEnabled") { shown.push(params.enabled); return {}; }
      if (method === "Fetch.fulfillRequest") { answered.push({ ...params, sessionId }); return {}; }
      const call = /^charioxSound\.(\w+)\((.*)\)$/s.exec(params?.expression ?? "");
      if (!call) return {};
      calls.push(call[1]);
      if (call[1] === "start") assert.equal(shown.at(-1), true, "a hidden window loads no sound");
      const input = call[1] === "start" ? JSON.parse(call[2]) : call[2];
      if (call[1] === "start") starts.push(input);
      return { result: { value: await (answers[call[1]]?.(input) ?? { state: "playing", position_ms: 0, duration_ms: null }) } };
    },
  };
  const tell = message => { for (const listener of [...listeners]) listener(message); };
  return { calls, starts, answered, shown, connection, tell, event: (sound, told, sessionId = "on-keep") => tell({ method: "Runtime.bindingCalled", sessionId, params: { name: "charioxSoundEvent", payload: JSON.stringify({ id: sound, position_ms: 0, duration_ms: null, ...told }) } }) };
}
const player = (chrome, options = {}) => new AppSoundPlayer({ target: () => ({ connection: chrome.connection, targetId: "keep" }), ...options });

test("one request gets one range of the file, one chunk at most", () => {
  assert.deepEqual(soundRange("bytes=0-", 10, 4), { start: 0, end: 3 });
  assert.deepEqual(soundRange("bytes=8-", 10, 4), { start: 8, end: 9 });
  assert.deepEqual(soundRange("bytes=2-3", 10, 4), { start: 2, end: 3 });
  assert.deepEqual(soundRange(undefined, 10, 4), { start: 0, end: 3 });
  for (const wrong of ["bytes=10-", "bytes=3-2", "bytes=-5", "bytes=0-1,4-5", "items=0-1"]) assert.equal(soundRange(wrong, 10, 4), null, wrong);
});

test("only a song file or a secure station address is played", async () => {
  const chrome = browser(), sound = player(chrome);
  for (const source of [station("http://radio.example.test/"), station("https://a:b@radio.example.test/"), station("file:///etc/passwd"), { kind: "file", path: "song.mp3", type: "audio/mpeg" }, { kind: "file", path: "/song.html", type: "text/html" }, null]) {
    await assert.rejects(sound.play({ source }), { code: "invalid_request" });
  }
  await assert.rejects(sound.play({ source: station("https://radio.example.test/"), volume: 2 }), { code: "invalid_request" });
  assert.deepEqual(chrome.calls, []);
});

test("a station: Pause ends the stream, resume starts it live again", async () => {
  const chrome = browser(), sound = player(chrome), source = station("https://radio.example.test/live");
  assert.equal((await sound.play({ source, volume: 0.15 })).state, "playing");
  assert.equal(sound.busy, true);
  assert.equal((await sound.pause()).state, "paused");
  assert.equal(sound.busy, false);
  assert.equal((await sound.resume()).state, "playing");
  assert.deepEqual(chrome.calls, ["start", "stop", "start"]);
  assert.deepEqual(chrome.shown, [true, false, true, false], "hidden again once it runs");
  await assert.rejects(sound.seek({ position_ms: 5 }), { code: "invalid_request" });
});

test("a station that does not answer is told as failed, and a Pause while it answers stays a pause", async () => {
  const silent = player(browser({ start: () => ({ state: "failed", reason: "no_answer" }) }));
  const { state, reason } = await silent.play({ source: station("https://radio.example.test/") });
  assert.deepEqual([state, reason], ["failed", "no_answer"]);
  let answer;
  const slow = player(browser({ start: () => new Promise(resolve => { answer = resolve; }), stop: () => ({}) }));
  const playing = slow.play({ source: station("https://radio.example.test/") });
  while (!answer) await new Promise(setImmediate);
  await slow.pause();
  answer({ state: "playing", position_ms: 0, duration_ms: null });
  assert.equal((await playing).state, "paused");
});

test("a change wakes the waiting reader; an older sound and another session change nothing", async () => {
  const chrome = browser(), sound = player(chrome);
  const first = await sound.play({ source: station("https://radio.example.test/one") });
  const second = await sound.play({ source: station("https://radio.example.test/two") });
  const woken = sound.signal.wait(second.signal, 5_000);
  chrome.event(first.sound_id, { state: "ended" });
  chrome.event(second.sound_id, { state: "failed", reason: "connection_lost" }, "another-session");
  assert.equal(sound.status().state, "playing");
  chrome.event(second.sound_id, { state: "failed", reason: "connection_lost" });
  assert.notEqual(await woken, second.signal);
  assert.deepEqual([sound.status().state, sound.status().reason], ["failed", "connection_lost"]);
});

test("the browser going away is told, and the next sound attaches to the new window", async () => {
  const chrome = browser();
  let targetId = "keep";
  const sound = new AppSoundPlayer({ target: () => ({ connection: chrome.connection, targetId }) });
  await sound.play({ source: station("https://radio.example.test/") });
  chrome.tell({ method: "Target.detachedFromTarget", params: { sessionId: "on-keep" } });
  assert.deepEqual([sound.status().state, sound.status().reason], ["failed", "browser_stopped"]);
  targetId = "keep-2";
  assert.equal((await sound.resume()).state, "playing");
  const { sound_id } = sound.status();
  chrome.event(sound_id, { state: "ended" }, "on-keep-2");
  assert.equal(sound.status().state, "ended");
});

test("the page gets the bytes of the song that plays and of nothing else", async t => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-app-sound-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  await writeFile(path.join(root, "song.wav"), "0123456789");
  const chrome = browser(), sound = player(chrome);
  const { sound_id } = await sound.play({ source: { kind: "file", path: path.join(root, "song.wav"), type: "audio/wav" } });
  const ask = async (url, headers = {}) => {
    const before = chrome.answered.length;
    chrome.tell({ method: "Fetch.requestPaused", sessionId: "on-keep", params: { requestId: "r", request: { url, headers } } });
    while (chrome.answered.length === before) await new Promise(setImmediate);
    const { responseCode, body, responseHeaders } = chrome.answered.at(-1);
    return [responseCode, body ? Buffer.from(body, "base64").toString() : null, responseHeaders.find(({ name }) => name === "Content-Range")?.value ?? null];
  };
  assert.deepEqual(await ask(`${SOUND_ORIGIN}/${sound_id}`, { Range: "bytes=4-6" }), [206, "456", "bytes 4-6/10"]);
  assert.deepEqual(await ask(`${SOUND_ORIGIN}/${sound_id}`, { range: "bytes=10-" }), [416, null, "bytes */10"]);
  assert.deepEqual(await ask(`${SOUND_ORIGIN}/another`), [404, null, null]);
  await sound.pause();
  await sound.resume();
  await sound.pause();
  sound.lost();
  assert.equal(sound.status().state, "paused", "a paused song stays paused when the browser goes");
  // Louder and further on while there is no element: kept for the next start, not asked of a new page.
  assert.equal((await sound.volume({ volume: 0.3 })).position_ms, 0);
  assert.equal((await sound.seek({ position_ms: 4_000 })).position_ms, 4_000);
  assert.equal((await sound.volume({ volume: 0.2 })).position_ms, 4_000);
  await sound.resume();
  assert.deepEqual(chrome.calls, ["start", "pause", "resume", "pause", "start"], "its element went with the browser");
  assert.deepEqual([chrome.starts.at(-1).position_ms, chrome.starts.at(-1).volume], [4_000, 0.2]);
  await sound.stop();
  assert.deepEqual(await ask(`${SOUND_ORIGIN}/${sound_id}`), [404, null, null]);
  const { dev, ino } = await stat(path.join(root, "song.wav"), { bigint: true });
  const same = { kind: "file", path: path.join(root, "song.wav"), type: "audio/wav", device: String(dev), inode: String(ino) };
  assert.equal((await sound.play({ source: same })).state, "playing");
  await assert.rejects(sound.play({ source: { ...same, inode: String(ino + 1n) } }), { code: "sound_file_missing" }, "another file in its place");
  await assert.rejects(sound.play({ source: { kind: "file", path: path.join(root, "gone.wav"), type: "audio/wav" } }), { code: "sound_file_missing" });
});

/** A page whose starts are answered by the test, and by a stop, as the real one does: the start's answer comes first. */
function slowBrowser() {
  const open = [];
  const settle = result => { for (const resolve of open.splice(0)) resolve(result); };
  const chrome = browser({ start: () => new Promise(resolve => open.push(resolve)), stop: async () => { settle({ state: "replaced", position_ms: 0, duration_ms: null }); await new Promise(setImmediate); return { position_ms: 0, duration_ms: null }; } });
  return { ...chrome, open, settle, started: async count => { while (chrome.starts.length < count) await new Promise(setImmediate); } };
}
/** Every state a waiting reader could have been told. */
function told(sound) {
  const states = [], notify = sound.signal.notify.bind(sound.signal);
  sound.signal.notify = () => { const { state, reason } = sound.status(); states.push(reason ? `${state} ${reason}` : state); notify(); };
  return states;
}
const song = { kind: "file", path: "/songs/one.mp3", type: "audio/mpeg" };
function files() {
  const open = new Set();
  return { open, openFile: async path => { const file = { stat: async () => ({ isFile: () => true, size: 10 }), close: async () => { open.delete(file); }, path }; open.add(file); return file; } };
}

test("a song paused while it starts is paused at once, and starts again at its place", async () => {
  const chrome = slowBrowser(), sound = player(chrome, files()), states = told(sound);
  const playing = sound.play({ source: song, position_ms: 7_000 });
  await chrome.started(1);
  const paused = await sound.pause();
  assert.deepEqual([paused.state, paused.reason], ["paused", null]);
  assert.deepEqual(states, ["starting", "paused"], "nobody is told of a failure");
  const { state, reason, position_ms } = await playing;
  assert.deepEqual([state, reason, position_ms], ["paused", null, 7_000]);
  assert.deepEqual(chrome.shown, [true, false], "the window counts as hidden again");
  const resumed = sound.resume();
  await chrome.started(2);
  chrome.settle({ state: "playing", position_ms: 7_000, duration_ms: 60_000 });
  assert.equal((await resumed).state, "playing");
  assert.equal(chrome.starts[1].position_ms, 7_000);
});

test("what the page still tells of a sound that a Pause ends does not start it again", async () => {
  for (const late of [{ state: "playing" }, { state: "waiting" }, { state: "failed", reason: "connection_lost" }]) {
    let id;
    const chrome = browser({ stop: () => { chrome.event(id, late); return { position_ms: 0, duration_ms: null }; } }), sound = player(chrome), states = told(sound);
    ({ sound_id: id } = await sound.play({ source: station("https://radio.example.test/live") }));
    const { state, reason } = await sound.pause();
    assert.deepEqual([state, reason, sound.busy, states], ["paused", null, false, ["starting", "playing", "paused"]]);
    assert.equal((await sound.resume()).state, "playing", "Play works again");
    chrome.event(id, { state: "waiting" });
    assert.equal(sound.status().state, "waiting", "the new stream is heard");
  }
});

test("commands that come together each have their turn: the last one counts, nothing stays open", async () => {
  const chrome = slowBrowser(), { open, openFile } = files();
  const sound = player(chrome, { openFile, ready: () => new Promise(resolve => setTimeout(resolve, 5)) });
  const plays = [sound.play({ source: song }), sound.play({ source: { ...song, path: "/songs/two.mp3" } })];
  const stopped = sound.stop();
  await chrome.started(2);
  assert.equal((await stopped).state, "stopped", "a Stop does not wait for the start");
  await Promise.all(plays);
  assert.equal(sound.status().state, "stopped");
  assert.equal(open.size, 0, "every song file is closed");
  assert.equal(chrome.calls.at(-1), "stop", "the page got the Stop last");
  assert.equal(chrome.shown.at(-1), false);
  const states = told(sound);
  const first = sound.play({ source: song }), second = sound.play({ source: { ...song, path: "/songs/two.mp3" } });
  await chrome.started(4);
  chrome.settle({ state: "playing", position_ms: 0, duration_ms: null });
  await Promise.all([first, second]);
  assert.equal(sound.status().state, "playing");
  assert.deepEqual(states, ["starting", "starting", "playing"], "the song that made room did not fail");
  assert.deepEqual([...open].map(({ path }) => path), ["/songs/two.mp3"]);
  assert.equal(chrome.shown.at(-1), false);
});

test("a Play that is given up does not begin to sound later", async () => {
  const chrome = slowBrowser(), sound = player(chrome, files()), cancel = new AbortController();
  const playing = sound.play({ source: song }, cancel.signal);
  await chrome.started(1);
  cancel.abort();
  await assert.rejects(playing, { code: "browser_action_cancelled" });
  assert.equal(sound.status().state, "paused");
  assert.deepEqual(chrome.calls, ["start", "stop"]);
  await assert.rejects(sound.play({ source: song }, cancel.signal), { code: "browser_action_cancelled" });
  assert.equal(chrome.starts.length, 1);
});

test("a Play given up just as it begins to sound is paused, too", async () => {
  const chrome = slowBrowser(), cancel = new AbortController();
  const { send } = chrome.connection;
  chrome.connection.send = async (method, params, ...rest) => {
    // Given up while the window is being hidden again, the last step of a start.
    if (method === "Emulation.setFocusEmulationEnabled" && !params.enabled) { cancel.abort(); await new Promise(setImmediate); }
    return send(method, params, ...rest);
  };
  const sound = player(chrome, files());
  const playing = sound.play({ source: song }, cancel.signal);
  await chrome.started(1);
  chrome.settle({ state: "playing", position_ms: 0, duration_ms: null });
  await assert.rejects(playing, { code: "browser_action_cancelled" });
  assert.equal(sound.status().state, "paused");
  assert.equal(chrome.calls.at(-1), "pause");
});

test("the position goes on between two reports, not in a pause and not past the end, and survives the browser", async () => {
  let now = 1_000;
  const chrome = browser({ start: () => ({ state: "playing", position_ms: 0, duration_ms: 60_000 }), pause: () => ({ position_ms: 30_000, duration_ms: 60_000 }), resume: () => ({ position_ms: 30_000, duration_ms: 60_000 }) });
  const sound = player(chrome, { ...files(), clock: () => now });
  await sound.play({ source: song });
  now += 30_000;
  assert.equal(sound.status().position_ms, 30_000);
  await sound.pause();
  now += 5_000;
  assert.equal(sound.status().position_ms, 30_000);
  await sound.resume();
  now += 12_000;
  sound.lost();
  now += 9_000;
  assert.deepEqual([sound.status().state, sound.status().position_ms], ["failed", 42_000]);
  await sound.resume();
  assert.equal(chrome.starts[1].position_ms, 42_000);
  now += 90_000;
  assert.equal(sound.status().position_ms, 60_000);
  chrome.event(sound.status().sound_id, { state: "ended", position_ms: 60_000, duration_ms: 60_000 });
  const back = await sound.seek({ position_ms: 20_000 });
  assert.deepEqual([back.state, back.position_ms], ["paused", 20_000], "back from the end: Play goes on there");
  await sound.resume();
  assert.equal(chrome.starts[2].position_ms, 20_000);
});

test("what arrives late, after something newer, changes nothing", async () => {
  const chrome = browser(), { open, openFile } = files(), sound = player(chrome, { openFile });
  await sound.play({ source: { ...song, path: "/songs/second.mp3" }, run: 12 });
  // The first choice took longer on its way.
  assert.equal((await sound.play({ source: song, run: 11 })).state, "playing");
  assert.deepEqual([...open].map(({ path }) => path), ["/songs/second.mp3"]);
  assert.equal((await sound.pause({ run: 13 })).state, "paused");
  assert.equal((await sound.play({ source: song, run: 12 })).state, "paused", "a Pause that came first holds");
  await sound.volume({ volume: 0.9, run: 11 });
  assert.equal(sound.status().volume, 1);
  assert.equal((await sound.volume({ volume: 0.15, run: 13 })).volume, 0.15);
  assert.deepEqual(chrome.calls, ["start", "pause", "volume"]);
  assert.equal((await sound.stop({ run: 14 })).state, "stopped");
  await assert.rejects(sound.pause({ run: "15" }), { code: "invalid_request" });
});

test("a song whose file is gone ends the one before it and lets go of its file", async () => {
  const chrome = browser(), { open, openFile } = files();
  const sound = player(chrome, { openFile: async at => { if (at === "/songs/gone.mp3") throw new Error("no such file"); return openFile(at); } });
  await sound.play({ source: song, run: 1 });
  const { signal } = sound.status();
  await assert.rejects(sound.play({ source: { ...song, path: "/songs/gone.mp3" }, run: 2 }), { code: "sound_file_missing" });
  assert.equal(sound.status().state, "stopped");
  assert.ok(sound.status().signal > signal, "who watches the old song hears it at once");
  assert.equal(chrome.calls.at(-1), "stop");
  assert.equal(open.size, 0);
  assert.equal((await sound.play({ source: song, run: 3 })).state, "playing");
});

test("a screen elsewhere hears it: the recording runs before the sound does, and ends with Stop or a Play on this machine", async () => {
  const order = [];
  const chrome = browser({ start: ({ sound }) => { order.push("start"); return { id: sound, state: "playing", position_ms: 0, duration_ms: null }; }, stop: () => { order.push("silent"); return {}; } });
  const sound = player(chrome, { listen: async on => { order.push(`listen ${on}`); } }), source = station("https://radio.example.test/");
  await sound.play({ source, listener: true });
  assert.deepEqual(order.splice(0), ["listen true", "start"]);
  await sound.play({ source });
  assert.deepEqual(order.splice(0), ["silent", "listen false", "start"]);
  await sound.stop();
  assert.deepEqual(order, ["silent", "listen false"]);
});

test("a recording that cannot run or breaks off never lets this machine's speaker take over", async () => {
  const chrome = browser(), source = station("https://radio.example.test/");
  const refused = player(chrome, { listen: async () => { throw new Error("no recording"); } });
  const { state, reason } = await refused.play({ source, listener: true });
  assert.deepEqual([state, reason, chrome.calls], ["failed", "browser_stopped", []]);
  const sound = player(chrome);
  await sound.play({ source });
  await sound.unheard();
  assert.equal(sound.status().state, "playing", "on this machine nothing is recorded");
  await sound.play({ source, listener: true });
  chrome.calls.length = 0;
  await sound.unheard();
  assert.deepEqual([sound.status().state, sound.status().reason, chrome.calls], ["failed", "browser_stopped", ["stop"]]);
});

test("the recording: one for the window there is, its frames for whoever reads, and a word when it ends by itself", async () => {
  const captures = [], hub = new BrowserAudioHub({ startCapture: async (target, how) => { captures.push([target, how]); return {}; }, stopCapture: async target => { captures.push([target, "stop"]); } });
  let target = "keep", lost = 0;
  const listener = new AppSoundListener({ audio: hub, target: () => target, onLost: () => { lost += 1; } });
  assert.deepEqual(await listener.next(0), { frames: [], listening: false });
  await listener.set(true);
  await listener.set(true);
  assert.deepEqual(captures.splice(0), [["keep", { speaker: false }]]);
  hub.onCaptureEvent({ op: "frame", target: "keep", seq: 1, data_base64: "T3B1cw==" });
  const { frames, listening } = await listener.next(0);
  assert.deepEqual([frames.map(frame => frame.data_base64), listening], [["T3B1cw=="], true]);
  target = "next-window";
  await listener.set(true);
  assert.deepEqual(captures.splice(0), [["keep", "stop"], ["next-window", { speaker: false }]]);
  assert.equal(lost, 0, "a change of window is no loss");
  hub.onCaptureEvent({ op: "ended", target, reason: "track_ended" });
  assert.equal(lost, 1);
  assert.deepEqual(await listener.next(0), { frames: [], listening: false });
  await listener.set(true);
  await listener.set(false);
  assert.deepEqual([hub.size, lost], [0, 1]);
});
