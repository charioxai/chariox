// Row 1764: the sound of an App. The person's machine plays one song file or one live station in the browser's own
// keepalive window, which is always there and never shown: no Tab, no further page or process, and an App's window
// may close. The element holds the sound; this class holds what it plays and tells the kernel when that changes.
import { randomUUID } from "node:crypto";
import { constants } from "node:fs";
import { open } from "node:fs/promises";
import { BrowserActionError } from "./browser-controller-actions.mjs";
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
  let audio = null, id = null, settle = null;
  const ms = seconds => Number.isFinite(seconds) ? Math.round(seconds * 1000) : null;
  const now = () => ({ id, position_ms: audio ? ms(audio.currentTime) : 0, duration_ms: audio ? ms(audio.duration) : null });
  const drop = () => {
    settle?.({ state: "replaced" }); settle = null;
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
        const timer = setTimeout(() => end({ state: "failed", reason: "no_answer" }), wait_ms);
        settle = end;
        own.addEventListener("playing", () => { tell("playing"); end({ state: "playing" }); });
        own.addEventListener("pause", () => { if (!own.ended) tell("paused"); });
        own.addEventListener("waiting", () => { if (settle !== end) tell("waiting"); });
        own.addEventListener("ended", () => tell("ended"));
        own.addEventListener("error", () => {
          const reason = own.error?.code === 2 ? "connection_lost" : "cannot_play";
          if (settle === end) end({ state: "failed", reason }); else tell("failed", reason);
        });
        if (position_ms > 0) own.addEventListener("loadedmetadata", () => { own.currentTime = position_ms / 1000; }, { once: true });
        own.src = url;
        own.play().catch(() => {});
      });
    },
    pause() { audio?.pause(); return now(); },
    resume() { audio?.play().catch(() => {}); return now(); },
    seek(position_ms) { if (audio && Number.isFinite(audio.duration)) audio.currentTime = Math.min(position_ms / 1000, audio.duration); return now(); },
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

export class AppSoundPlayer {
  /** `target`: `{ connection, targetId }` of the keepalive window as it is now. */
  constructor({ target, startMs = SOUND_START_MS, openFile = path => open(path, constants.O_RDONLY | constants.O_NOFOLLOW) }) {
    this.target = target;
    this.startMs = startMs;
    this.openFile = openFile;
    this.signal = new StateSignal();
    this.page = null; // { connection, targetId, sessionId, unsubscribe }
    this.sound = null; // { id, source, file, volume, state, reason, position_ms, duration_ms }
  }

  /** A sound that runs or is about to keeps the browser alive. */
  get busy() { return ["starting", "playing", "waiting"].includes(this.sound?.state); }

  status() {
    const { id = null, source, state = "stopped", reason = null, position_ms = 0, duration_ms = null, volume = null } = this.sound ?? {};
    return { sound_id: id, kind: source?.kind ?? null, state, reason, position_ms, duration_ms, volume, signal: this.signal.count };
  }

  async play({ source, position_ms = 0, volume = 1 }) {
    checkSource(source); checkVolume(volume); checkPosition(position_ms);
    const file = source.kind === "file" ? await this.#open(source) : null;
    await this.#close(this.sound);
    const sound = this.sound = { id: randomUUID(), source, file, volume, position_ms, duration_ms: null, reason: null, state: "starting" };
    this.signal.notify();
    return this.#start(sound);
  }

  /** A live station has nothing to hold: its stream ends here and starts again, live, on resume. */
  async pause() {
    const sound = this.#current();
    if (!["starting", "playing", "waiting"].includes(sound.state)) return this.status();
    this.#update(sound, { state: "paused", ...position(await this.#call(sound.source.kind === "stream" ? "stop()" : "pause()")) });
    return this.status();
  }

  async resume() {
    const sound = this.#current();
    if (this.busy) return this.status();
    // A song goes on where its element still stands; after a browser restart it starts again at its position.
    if (sound.state === "paused" && sound.source.kind === "file" && sound.page && sound.page === this.page) {
      this.#update(sound, { state: "playing", ...position(await this.#call("resume()")) });
      return this.status();
    }
    const from = sound.state === "ended" ? 0 : sound.position_ms;
    this.#update(sound, { state: "starting", reason: null });
    return this.#start(sound, from);
  }

  async seek({ position_ms }) {
    checkPosition(position_ms);
    const sound = this.#current();
    if (sound.source.kind !== "file") throw refused("a live station has no position");
    this.#update(sound, position(await this.#call(`seek(${position_ms})`)));
    return this.status();
  }

  async volume({ volume }) {
    checkVolume(volume);
    const sound = this.#current();
    sound.volume = volume;
    this.#update(sound, position(await this.#call(`volume(${volume})`)));
    return this.status();
  }

  async stop() {
    const sound = this.sound;
    this.sound = null;
    if (sound) { await this.#close(sound); this.signal.notify(); }
    return this.status();
  }

  /** The browser is going away, or its keepalive window is another one now. */
  lost(reason = "browser_stopped") {
    const sound = this.sound;
    this.page?.unsubscribe();
    this.page = null;
    if (sound && this.busy) this.#update(sound, { state: "failed", reason });
  }

  #current() {
    if (!this.sound) throw refused("nothing was played yet");
    return this.sound;
  }

  #update(sound, changes) {
    if (this.sound !== sound) return;
    const before = `${sound.state} ${sound.reason}`;
    Object.assign(sound, changes);
    if (before !== `${sound.state} ${sound.reason}`) this.signal.notify();
  }

  async #open(source) {
    let file;
    try { file = await this.openFile(source.path); } catch { throw new BrowserActionError("sound_file_missing", "the song file cannot be opened"); }
    const info = await file.stat();
    if (info.isFile() && info.size > 0) return { handle: file, size: info.size };
    await file.close();
    throw new BrowserActionError("sound_file_missing", "the song is not a file with content");
  }

  async #close(sound) {
    if (sound && this.page) await this.#call("stop()").catch(() => {});
    await sound?.file?.handle.close().catch(() => {});
  }

  async #start(sound, position_ms = sound.position_ms) {
    const live = sound.source.kind === "stream";
    const request = {
      sound: sound.id, volume: sound.volume, wait_ms: this.startMs,
      url: live ? sound.source.url : `${SOUND_ORIGIN}/${sound.id}`, position_ms: live ? 0 : position_ms,
    };
    let result;
    let page;
    // Chrome loads no sound in a window that was never visible, and this one is minimized: it counts as visible until
    // the sound runs, and from then on it plays hidden.
    const visible = enabled => page?.connection.send("Emulation.setFocusEmulationEnabled", { enabled }, page.sessionId);
    try {
      page = sound.page = await this.#attach();
      await visible(true);
      result = await this.#call(`start(${JSON.stringify(request)})`, this.startMs + 5_000);
    } catch { result = { state: "failed", reason: "browser_stopped" }; }
    if (this.sound === sound) await visible(false)?.catch(() => {});
    // A pause while the station was still answering stays a pause; a newer sound owns the status.
    if (result.state === "failed") {
      this.#update(sound, { state: "failed", reason: result.reason });
      if (this.sound === sound) await this.#call("stop()").catch(() => {});
    } else if (result.state === "playing" && sound.state === "starting") {
      this.#update(sound, { state: "playing", ...position(result) });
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
    if (!sound || told?.id !== sound.id || !["playing", "paused", "waiting", "ended", "failed"].includes(told.state)) return;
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
  if (source?.kind === "file" && typeof source.path === "string" && source.path.startsWith("/") && FILE_TYPES.has(source.type)) return;
  if (source?.kind === "stream" && typeof source.url === "string" && URL.canParse(source.url)) {
    const url = new URL(source.url);
    if (url.protocol === "https:" && !url.username && !url.password) return;
  }
  throw refused("a sound is a song file or a secure station address");
}
