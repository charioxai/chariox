// Row 1764: what the sound of an App reports, without a browser. The real one is in the .browser-test file.
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { AppSoundPlayer, SOUND_ORIGIN, soundRange } from "./kernel-browser-app-sound.mjs";

const station = url => ({ kind: "stream", url });

function browser(answers = {}) {
  const calls = [], answered = [], shown = [], listeners = new Set();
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
      return { result: { value: await (answers[call[1]]?.(input) ?? { state: "playing", position_ms: 0, duration_ms: null }) } };
    },
  };
  const tell = message => { for (const listener of [...listeners]) listener(message); };
  return { calls, answered, shown, connection, tell, event: (sound, told, sessionId = "on-keep") => tell({ method: "Runtime.bindingCalled", sessionId, params: { name: "charioxSoundEvent", payload: JSON.stringify({ id: sound, position_ms: 0, duration_ms: null, ...told }) } }) };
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
  await sound.resume();
  assert.deepEqual(chrome.calls, ["start", "pause", "resume", "pause", "start"], "its element went with the browser");
  await sound.stop();
  assert.deepEqual(await ask(`${SOUND_ORIGIN}/${sound_id}`), [404, null, null]);
  await assert.rejects(sound.play({ source: { kind: "file", path: path.join(root, "gone.wav"), type: "audio/wav" } }), { code: "sound_file_missing" });
});
