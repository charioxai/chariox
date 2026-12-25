// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, renderHook } from "@testing-library/react"
import type { FeedWatcher, KernelId, Navigator } from "@chariox/terminal-domain"
import { playAppSound, useAppSound, type AppSoundTools } from "./use-app-sound.js"

function sound(load: (tools: AppSoundTools) => Promise<AppSoundTools> = async tools => tools) {
  const heard: string[] = []
  let watcher!: FeedWatcher
  let watched: unknown[] = []
  const tools: AppSoundTools = {
    createPlayer: () => { heard.push("begins"); return { configure() {}, playFrame: frame => heard.push(String(frame.timestampUs)), stop: () => heard.push("silent") } },
    frame: data => ({ data: new Uint8Array([1]), timestampUs: (data as { at: number }).at, durationUs: 20_000, codec: "opus", sampleRateHz: 48_000, channels: 2 }),
  }
  const stop = playAppSound({
    watchKernelFeed(kernelId, feed, params, given) { watched = [kernelId, feed, params]; watcher = given; return () => heard.push("unwatched") },
  }, "machine" as KernelId, () => load(tools))
  return { heard, stop, watched, frame: (at: number) => watcher.snapshot({ kind: "frame", at }, ""), tell: (data: unknown) => watcher.snapshot(data, ""), refuse: () => watcher.refused?.({ code: "device_locked", message: "" }) }
}
const settled = () => new Promise(resolve => setImmediate(resolve))

test("a sound of an App on another machine plays here, from its first frame, and is let go when it stops", async () => {
  const { heard, stop, watched, frame, tell } = sound()
  assert.deepEqual(watched, ["machine", "app_sound", {}])
  tell({ kind: "idle" })
  assert.deepEqual(heard, [], "nothing is loaded and no sound output is opened before there is sound")
  frame(1); frame(2)
  await settled()
  frame(3)
  assert.deepEqual(heard.splice(0), ["begins", "1", "2", "3"])
  tell({ kind: "idle" })
  assert.deepEqual(heard.splice(0), ["silent"])
  frame(4)
  stop()
  assert.deepEqual(heard, ["begins", "4", "unwatched", "silent"])
})

test("on the machine's own screen, after a refusal and after the end nothing plays", async () => {
  const own = sound()
  own.tell({ kind: "local_audio" })
  await settled()
  assert.deepEqual(own.heard, [])
  const { heard, stop, frame, refuse } = sound()
  frame(1)
  refuse()
  await settled()
  assert.deepEqual(heard, [], "what came before the player was loaded is not played late")
  frame(2)
  refuse()
  assert.deepEqual(heard.splice(0), ["begins", "2", "silent"])
  frame(3)
  heard.length = 0
  stop()
  assert.deepEqual(heard, ["unwatched", "silent"])
})

test("a player that did not load is asked for again with the next frame", async () => {
  let tries = 0
  const { heard, frame } = sound(async tools => { if (++tries === 1) throw new Error("offline"); return tools })
  frame(1)
  await settled()
  frame(2)
  await settled()
  assert.deepEqual([tries, heard], [2, ["begins", "2"]])
})

test("a browser that cannot decode the sound does not offer to play it", t => {
  t.after(cleanup)
  const watched: string[] = []
  const navigator = { watchKernelFeed: (kernelId: string) => { watched.push(kernelId); return () => {} } } as unknown as Navigator
  const before = Object.getOwnPropertyDescriptor(globalThis, "AudioDecoder")
  t.after(() => { if (before) Object.defineProperty(globalThis, "AudioDecoder", before); else Reflect.deleteProperty(globalThis, "AudioDecoder") })
  Reflect.deleteProperty(globalThis, "AudioDecoder")
  renderHook(() => useAppSound(navigator, "one\ntwo"))
  assert.deepEqual(watched, [])
  Object.defineProperty(globalThis, "AudioDecoder", { configurable: true, value: class {} })
  renderHook(() => useAppSound(navigator, "one\ntwo"))
  assert.deepEqual(watched, ["one", "two"])
})

test("playAppSound and useAppSound report active Web Audio playback so silent updates do not interrupt Music", async t => {
  t.after(cleanup)
  const states: boolean[] = []
  let watcher!: FeedWatcher
  const tools: AppSoundTools = {
    createPlayer: () => ({ configure() {}, playFrame() {}, stop() {} }),
    frame: data => ({ data: new Uint8Array([1]), timestampUs: (data as { at: number }).at, durationUs: 20_000, codec: "opus", sampleRateHz: 48_000, channels: 2 }),
  }
  const stop = playAppSound({
    watchKernelFeed(_kernelId, _feed, _params, given) { watcher = given; return () => {} },
  }, "machine" as KernelId, async () => tools, playing => states.push(playing))

  watcher.snapshot({ kind: "idle" }, "")
  assert.deepEqual(states, [])
  watcher.snapshot({ kind: "frame", at: 1 }, "")
  await settled()
  assert.deepEqual(states, [true])
  watcher.snapshot({ kind: "idle" }, "")
  assert.deepEqual(states, [true, false])
  watcher.snapshot({ kind: "frame", at: 2 }, "")
  stop()
  assert.deepEqual(states, [true, false, true, false])
})
