// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1764: the sound of an App. The person's machine plays one song file or one live station in the browser's own
// keepalive window, which is always there and never shown: no Tab, no further page or process, and an App's window
// may close. The element holds the sound; this class holds what it plays and tells the kernel when that changes.
import { randomUUID } from "node:crypto";
import { constants } from "node:fs";
import { open } from "node:fs/promises";
import { assertNotCancelled, BrowserActionError, raceNotCancelled } from "./browser-controller-actions.mjs";
import { StateSignal } from "./kernel-browser-state-signal.mjs";

// Never resolved: every request for it is answered here, from the open file.
export const SOUND_ORIGIN = "https://sound.chariox.invalid";
export const SOUND_START_MS = 10_000;
const CHUNK_BYTES = 1024 * 1024;
const BINDING = "charioxSoundEvent";
const FILE_TYPES = new Set(["audio/mpeg", "audio/mp4", "audio/flac", "audio/ogg", "audio/wav"]);
const refused = reason => new BrowserActionError("invalid_request", reason);

// Runs in the keepalive page, which has no other script. `start` resolves once sound really runs, or says why not.
// The element lives in a frame of its own: Chrome lets the host answer requests only for a document that was loaded,
// which a popup's first blank one was not. "credentialless" keeps every cookie of the person's browser from a station.
const PAGE = `(async () => {
  if (globalThis.charioxSound) return;
  const frame = document.createElement("iframe");
  frame.credentialless = true;
  frame.srcdoc = '<meta name="referrer" content="no-referrer">';
  await new Promise(resolve => { frame.onload = resolve; document.body.append(frame); });
  // \`from\`: where the song is to start, until its element knows its length and stands there.
  let audio = null, id = null, settle = null, from = null;
  const ms = seconds => Number.isFinite(seconds) ? Math.round(seconds * 1000) : null;
  const now = () => ({ id, position_ms: from ?? (audio ? ms(audio.currentTime) : 0), duration_ms: audio ? ms(audio.duration) : null });
  const drop = () => {
    settle?.({ state: "replaced" }); settle = null; from = null;
    if (!audio) return;
    const old = audio; audio = null;
    old.pause(); old.removeAttribute("src"); old.load();
  };
  globalThis.charioxSound = {
    start({ sound, url, volume, position_ms, wait_ms }) {
      drop(); id = sound;
      const own = audio = new frame.contentWindow.Audio();
      own.volume = volume;
      const tell = (state, reason) => { if (audio === own) globalThis.${BINDING}(JSON.stringify({ state, ...(reason ? { reason } : {}), ...now() })); };
      return new Promise(resolve => {
        const end = result => { if (settle !== end) return; settle = null; clearTimeout(timer); resolve({ ...result, ...now() }); };
        const fail = reason => { if (settle === end) end({ state: "failed", reason }); else tell("failed", reason); if (audio === own) drop(); };
        const timer = setTimeout(() => fail("no_answer"), wait_ms);
        settle = end;
        own.addEventListener("playing", () => { tell("playing"); end({ state: "playing" }); });
        own.addEventListener("pause", () => { if (!own.ended) tell("paused"); });
        own.addEventListener("waiting", () => { if (settle !== end) tell("waiting"); });
        own.addEventListener("ended", () => tell("ended"));
        own.addEventListener("error", () => fail(own.error?.code === 2 ? "connection_lost" : "cannot_play"));
        from = position_ms || null;
        own.addEventListener("loadedmetadata", () => { if (audio === own && from !== null) { own.currentTime = from / 1000; from = null; } }, { once: true });
        own.src = url;
        own.play().catch(() => {});
      });
    },
    pause() { audio?.pause(); return now(); },
    resume() { audio?.play().catch(() => {}); return now(); },
    seek(position_ms) {
      if (audio && Number.isFinite(audio.duration)) audio.currentTime = Math.min(position_ms / 1000, audio.duration); else from = position_ms;
      return now();
    },
    volume(value) { if (audio) audio.volume = value; return now(); },
    stop() { drop(); id = null; return now(); },
    now,
  };
})()`;

/** Which bytes of a file of `size` one request gets: a single range, at most one chunk. Null: nothing there. */
export function soundRange(header, size, chunk = CHUNK_BYTES) {
  const match = /^bytes=(\d+)-(\d*)$/.exec(header ?? "bytes=0-");
  const start = match ? Number(match[1]) : NaN;
  const last = match?.[2] ? Number(match[2]) : size - 1;
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(last) || start >= size || last < start) return null;
  return { start, end: Math.min(last, size - 1, start + chunk - 1) };
}

/**
 * What is played, as Opus frames for one screen elsewhere. The recording begins before the sound does and keeps it off
 * this machine's speaker. It goes on through a pause until nobody has read for a while: Play is quick again.
 */
export class AppSoundListener {
  /** `audio`: the browser's audio hub. `target`: the keepalive window as it is now. `onLost`: it ended by itself. */
  constructor({ audio, target, onLost = () => {} }) {
    this.audio = audio;
    this.target = target;
    this.onLost = onLost;
    this.held = null; // { targetId, id }
  }

  get on() {
    return this.held !== null;
  }

  async set(on) {
    const targetId = this.target();
    if (on && this.held?.targetId === targetId) return;
    const old = this.held;
    this.held = null;
    if (old) await this.audio.unsubscribe(old.id);
    if (!on) return;
    const held = { targetId, id: null };
    ({ subscription_id: held.id } = await this.audio.subscribe({
      tab_id: "app-sound", target_id: targetId, generation: 1, speaker: false,
      onEnded: () => {
        void this.audio.unsubscribe(held.id); // nobody may read it any more: its place is free at once
        if (this.held === held) { this.held = null; void this.onLost(); }
      },
    }));
    this.held = held;
  }

  /** The next frames; `listening` false: nothing is recorded now. */
  async next(wait_ms, signal) {
    const held = this.held;
    if (!held) return { frames: [], listening: false };
    const { frames } = await this.audio.next({ subscription_id: held.id, wait_ms }, signal);
    return { frames, listening: this.held === held };
  }
}

export class AppSoundPlayer {
  /**
   * `target`: `{ connection, targetId }` of the keepalive window as it is now. `ready`: starts the browser.
   * `listen`: whether a screen elsewhere hears it instead of this machine's speaker; settled before it sounds.
   */
  constructor({ target, ready = async () => {}, listen = async () => {}, startMs = SOUND_START_MS, clock = () => performance.now(), openFile = path => open(path, constants.O_RDONLY | constants.O_NOFOLLOW) }) {
    this.target = target;
    this.ready = ready;
    this.listen = listen;
    this.startMs = startMs;
    this.clock = clock;
    this.openFile = openFile;
    this.signal = new StateSignal();
    this.page = null; // { connection, targetId, sessionId, unsubscribe }
    this.sound = null; // { id, source, file, page, volume, listener, state, reason, position_ms, duration_ms, since }
    this.attempt = null; // the newest start; `done` resolves when it plays, failed or was given up
    this.turns = Promise.resolve();
    this.run = 0; // the newest command so far, as the kernel counts them
  }

  /** A sound that runs or is about to keeps the browser alive. */
  get busy() { return ["starting", "playing", "waiting"].includes(this.sound?.state); }

  status() {
    const sound = this.sound;
    const { id = null, source, state = "stopped", reason = null, duration_ms = null, volume = null } = sound ?? {};
    return { sound_id: id, kind: source?.kind ?? null, state, reason, position_ms: sound ? this.#position(sound) : 0, duration_ms, volume, signal: this.signal.count };
  }

  // Commands come over a lane that does not order them. Each has its turn, so none overtakes another between two
  // steps; a start keeps its turn only until the page was told, so Pause and Stop need not wait for a silent station.
  // The kernel counts what the person asked (`run`): what arrives late, after something newer, changes nothing.
  #turn(work, { run = this.run, signal, late = () => this.status() } = {}) {
    if (!Number.isSafeInteger(run)) throw refused("a run is a whole number");
    const turn = this.turns.then(() => {
      assertNotCancelled(signal);
      if (run < this.run) return late();
      this.run = run;
      return work();
    });
    this.turns = turn.catch(() => {});
    return turn;
  }

  async play({ source, position_ms = 0, volume = 1, listener = false, run }, signal) {
    checkSource(source); checkVolume(volume); checkPosition(position_ms);
    const attempt = await this.#turn(async () => {
      await this.ready(signal);
      let file = null;
      try { if (source.kind === "file") file = await this.#open(source); }
      catch (error) { await this.#silence(); throw error; } // the song before it does not play on under the new one's name
      const old = this.sound;
      this.sound = { id: randomUUID(), source, file, page: null, volume, listener: listener === true, position_ms, duration_ms: null, reason: null, state: "starting", since: null };
      this.signal.notify();
      await this.#close(old); // only now: a start this ends is no failure of the new sound
      return this.#start(this.sound);
    }, { run, signal, late: () => null });
    return this.#started(attempt, signal);
  }

  /** A live station has nothing to hold: its stream ends here and starts again, live, on resume. */
  async pause({ run } = {}) { return this.#turn(() => this.#pause(), { run }); }
  async #pause() {
    const sound = this.#current();
    if (!this.busy) return this.status();
    // A song that never ran is dropped, too: Chrome would not load it in this window later.
    const hold = sound.source.kind === "file" && sound.state !== "starting";
    // Paused, and cut off from its element, before the page ends it: what that still tells may come first and counts no more.
    if (!hold) { this.#update(sound, { state: "paused", reason: null }); sound.page = null; }
    const told = await this.#call(hold ? "pause()" : "stop()");
    if (hold) this.#update(sound, { state: "paused", reason: null, ...position(told) });
    return this.status();
  }

  async resume({ run } = {}, signal) {
    const attempt = await this.#turn(async () => {
      const sound = this.#current();
      if (this.busy) return null;
      await this.ready(signal);
      // A song goes on where its element still stands; after a browser restart it starts again at its position.
      if (sound.state === "paused" && this.#stands(sound)) {
        this.#update(sound, { state: "playing", ...position(await this.#call("resume()")) });
        return null;
      }
      this.#update(sound, { state: "starting", reason: null, ...(sound.state === "ended" ? { position_ms: 0 } : {}) });
      return this.#start(sound);
    }, { run, signal, late: () => null });
    return this.#started(attempt, signal);
  }

  async seek({ position_ms, run }) {
    checkPosition(position_ms);
    return this.#turn(async () => {
      const sound = this.#current();
      if (sound.source.kind !== "file") throw refused("a live station has no position");
      const told = await this.#tell(sound, `seek(${position_ms})`);
      // With no element the place is kept for the next start.
      if (!told) sound.page = null;
      this.#update(sound, told ? position(told) : { position_ms: Math.min(position_ms, sound.duration_ms ?? position_ms), ...(sound.state === "ended" ? { state: "paused" } : {}) });
      return this.status();
    }, { run });
  }

  async volume({ volume, run }) {
    checkVolume(volume);
    return this.#turn(async () => {
      const sound = this.#current();
      sound.volume = volume;
      const told = await this.#tell(sound, `volume(${volume})`);
      if (told) this.#update(sound, position(told));
      return this.status();
    }, { run });
  }

  async stop({ run } = {}) {
    return this.#turn(async () => {
      await this.#silence();
      await this.listen(false);
      return this.status();
    }, { run });
  }
  async #silence() {
    const sound = this.sound;
    this.sound = null;
    if (sound) { await this.#close(sound); this.signal.notify(); }
  }

  /** The browser is going away, or its keepalive window is another one now. */
  lost(reason = "browser_stopped") {
    const sound = this.sound;
    this.page?.unsubscribe();
    this.page = null;
    if (sound && this.busy) this.#update(sound, { state: "failed", reason });
  }

  /** The recording for a screen elsewhere broke off: silent, before this machine's speaker takes the sound over. */
  unheard() {
    return this.#turn(async () => {
      const sound = this.sound;
      if (!sound?.listener || !this.busy) return;
      sound.page = null;
      await this.#call("stop()").catch(() => {});
      this.#update(sound, { state: "failed", reason: "browser_stopped" });
    });
  }

  #current() {
    if (!this.sound) throw refused("nothing was played yet");
    return this.sound;
  }

  /** Its element is still in the window there is now, and can go on or jump. */
  #stands(sound) { return Boolean(sound.page) && sound.page === this.page && !["ended", "failed"].includes(sound.state); }

  /** What the element says, or null when there is none, also when the browser went away just now. */
  async #tell(sound, expression) {
    if (!this.#stands(sound)) return null;
    try { return await this.#call(expression); } catch (error) { if (this.#stands(sound)) throw error; return null; }
  }

  /** The page tells only changes; between them a playing sound moves with the clock. */
  #position(sound) {
    const at = sound.position_ms + (sound.since === null ? 0 : Math.round(this.clock() - sound.since));
    return sound.duration_ms === null ? at : Math.min(at, sound.duration_ms);
  }

  #update(sound, changes) {
    if (this.sound !== sound) return;
    const before = `${sound.state} ${sound.reason}`;
    Object.assign(sound, { position_ms: this.#position(sound) }, changes);
    sound.since = sound.state === "playing" ? this.clock() : null;
    if (before !== `${sound.state} ${sound.reason}`) this.signal.notify();
  }

  async #open(source) {
    let file;
    try { file = await this.openFile(source.path); } catch { throw new BrowserActionError("sound_file_missing", "the song file cannot be opened"); }
    const info = await file.stat({ bigint: true });
    // The kernel names the very file it checked: another one put in its place is not played.
    const same = ["device", "inode"].every((name, i) => source[name] === undefined || source[name] === String([info.dev, info.ino][i]));
    if (info.isFile() && info.size > 0 && same) return { handle: file, size: Number(info.size) };
    await file.close();
    throw new BrowserActionError("sound_file_missing", "the song is not a file with content");
  }

  async #close(sound) {
    if (sound && this.page) await this.#call("stop()").catch(() => {});
    await sound?.file?.handle.close().catch(() => {});
  }

  /** Tells the page to start; resolves once that is sent, with the attempt that goes on. */
  async #start(sound) {
    const live = sound.source.kind === "stream";
    const request = {
      sound: sound.id, volume: sound.volume, wait_ms: this.startMs,
      url: live ? sound.source.url : `${SOUND_ORIGIN}/${sound.id}`, position_ms: live ? 0 : sound.position_ms,
    };
    const attempt = this.attempt = { sound, done: null };
    let page = null, answer;
    // Chrome loads no sound in a window that was never visible, and this one is minimized: it counts as visible until
    // the sound runs, and from then on it plays hidden.
    const visible = enabled => page?.connection.send("Emulation.setFocusEmulationEnabled", { enabled }, page.sessionId);
    try {
      page = sound.page = await this.#attach();
      await this.listen(sound.listener);
      await visible(true);
      answer = this.#call(`start(${JSON.stringify(request)})`, this.startMs + 5_000);
    } catch (error) { answer = Promise.reject(error); }
    attempt.done = answer.catch(() => ({ state: "failed", reason: "browser_stopped" })).then(async result => {
      // A newer start needs the window visible; it hides it itself. A paused or replaced sound keeps what it is.
      if (this.attempt !== attempt) return;
      if (this.sound === sound && sound.state === "starting") {
        if (result.state === "playing") this.#update(sound, { state: "playing", ...position(result) });
        else this.#update(sound, { state: "failed", reason: result.reason ?? "browser_stopped" });
      }
      await visible(false)?.catch(() => {});
      if (this.attempt === attempt) this.attempt = null;
    });
    return attempt;
  }

  async #started(attempt, signal) {
    if (attempt) {
      try { await raceNotCancelled(attempt.done, signal); } catch (error) {
        // Nobody waits for it any more: it must not begin to sound later.
        await this.#turn(() => this.attempt === attempt ? this.#pause() : null);
        throw error;
      }
    }
    return this.status();
  }

  async #call(expression, timeoutMs) {
    const page = await this.#attach();
    const { result, exceptionDetails } = await page.connection.send("Runtime.evaluate", {
      expression: `charioxSound.${expression}`, awaitPromise: true, returnByValue: true, userGesture: true,
    }, page.sessionId, timeoutMs ? { timeoutMs } : {});
    if (exceptionDetails) throw new BrowserActionError("browser_action_failed", "the sound page did not answer");
    return result?.value ?? {};
  }

  async #attach() {
    const { connection, targetId } = this.target();
    if (this.page?.connection === connection && this.page.targetId === targetId) return this.page.ready;
    this.page?.unsubscribe();
    this.page = null;
    if (!targetId) throw new BrowserActionError("browser_unavailable", "the browser has no sound page");
    const page = this.page = { connection, targetId, sessionId: null, unsubscribe: () => {} };
    page.ready = (async () => {
      ({ sessionId: page.sessionId } = await connection.send("Target.attachToTarget", { targetId, flatten: true }));
      page.unsubscribe = connection.subscribe(message => this.#event(page, message));
      await connection.send("Runtime.addBinding", { name: BINDING }, page.sessionId);
      await connection.send("Fetch.enable", { patterns: [{ urlPattern: `${SOUND_ORIGIN}/*` }] }, page.sessionId);
      await connection.send("Runtime.evaluate", { expression: PAGE, awaitPromise: true }, page.sessionId);
      return page;
    })();
    page.ready.catch(() => { if (this.page === page) this.page = null; page.unsubscribe(); });
    return page.ready;
  }

  #event(page, { method, params, sessionId }) {
    if (method === "Chariox.browserDisconnected" || method === "Target.detachedFromTarget" && params?.sessionId === page.sessionId) { if (this.page === page) this.lost(); return; }
    if (sessionId !== page.sessionId) return;
    if (method === "Fetch.requestPaused") { void this.#serve(page, params).catch(() => {}); return; }
    if (method !== "Runtime.bindingCalled" || params?.name !== BINDING) return;
    let told;
    try { told = JSON.parse(params.payload); } catch { return; }
    const sound = this.sound;
    if (!sound || sound.page !== page || told?.id !== sound.id || !["playing", "paused", "waiting", "ended", "failed"].includes(told.state)) return;
    this.#update(sound, { state: told.state, reason: told.reason ?? null, ...position(told) });
  }

  async #serve(page, { requestId, request }) {
    const answer = (responseCode, headers, body) => page.connection.send("Fetch.fulfillRequest", {
      requestId, responseCode, responseHeaders: Object.entries(headers).map(([name, value]) => ({ name, value: String(value) })), ...(body ? { body } : {}),
    }, page.sessionId);
    const sound = this.sound, file = sound?.file;
    if (!file || request.url !== `${SOUND_ORIGIN}/${sound.id}`) return answer(404, {});
    const range = soundRange(Object.entries(request.headers ?? {}).find(([name]) => name.toLowerCase() === "range")?.[1], file.size);
    if (!range) return answer(416, { "Content-Range": `bytes */${file.size}` });
    const buffer = Buffer.allocUnsafe(range.end - range.start + 1);
    let bytesRead = 0;
    try { ({ bytesRead } = await file.handle.read(buffer, 0, buffer.length, range.start)); } catch {}
    if (!bytesRead) return answer(404, {});
    return answer(206, {
      "Content-Type": sound.source.type, "Accept-Ranges": "bytes", "Cache-Control": "no-store",
      "Content-Length": bytesRead, "Content-Range": `bytes ${range.start}-${range.start + bytesRead - 1}/${file.size}`,
    }, buffer.toString("base64", 0, bytesRead));
  }
}

const position = ({ position_ms, duration_ms }) => ({
  ...(Number.isFinite(position_ms) ? { position_ms } : {}), ...(duration_ms === undefined ? {} : { duration_ms }),
});
function checkVolume(value) { if (!(Number.isFinite(value) && value >= 0 && value <= 1)) throw refused("volume goes from 0 to 1"); }
function checkPosition(value) { if (!Number.isSafeInteger(value) || value < 0) throw refused("a position is a whole number of milliseconds"); }
function checkSource(source) {
  if (source?.kind === "file" && [source.device, source.inode].every(id => id === undefined || /^\d{1,20}$/.test(id)) && typeof source.path === "string" && source.path.startsWith("/") && FILE_TYPES.has(source.type)) return;
  if (source?.kind === "stream" && typeof source.url === "string" && URL.canParse(source.url)) {
    const url = new URL(source.url);
    if (url.protocol === "https:" && !url.username && !url.password) return;
  }
  throw refused("a sound is a song file or a secure station address");
}
