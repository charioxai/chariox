// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1764: what an App on another machine plays (Music) sounds here, with no Browser window and no window of the App
// open. The machine sends it only to the screen the person used last; its own screen hears its speaker.
import { useEffect } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import type { RemoteBrowserAudioFrame, RemoteBrowserAudioPlayer } from "../../kernel-browser/remote-browser-audio.js"

export const APP_SOUND_RESOURCE = "app_sound"

export interface AppSoundTools {
  createPlayer(): RemoteBrowserAudioPlayer
  /** One frame of the feed, or null for anything else. */
  frame(data: unknown): RemoteBrowserAudioFrame | null
}

/** Loaded with the first sound: most sessions never play one. */
const loadTools = async (): Promise<AppSoundTools> => {
  const { createWebCodecsOpusAudioPlayer, decodeAudioBase64, parseBrowserAudioFeedEvent } = await import("../../kernel-browser/remote-browser-audio.js")
  return {
    createPlayer: createWebCodecsOpusAudioPlayer,
    frame(data) {
      const event = parseBrowserAudioFeedEvent(data)
      if (event?.kind !== "frame") return null
      return { data: decodeAudioBase64(event.data_base64), timestampUs: event.timestamp_us, durationUs: event.duration_us, codec: event.codec, sampleRateHz: event.sample_rate_hz, channels: event.channels }
    },
  }
}

/** Plays what one machine sends here, until the returned function is called. */
export function playAppSound(navigator: Pick<Navigator, "watchKernelFeed">, kernelId: KernelId, load: () => Promise<AppSoundTools> = loadTools): () => void {
  let tools: AppSoundTools | null = null
  let loading: Promise<void> | null = null
  let early: unknown[] = []
  let player: RemoteBrowserAudioPlayer | null = null
  const silent = () => {
    early = []
    player?.stop()
    player = null
  }
  const play = (data: unknown) => {
    const frame = tools!.frame(data)
    if (frame) (player ??= tools!.createPlayer()).playFrame(frame)
  }
  const stop = navigator.watchKernelFeed(kernelId, APP_SOUND_RESOURCE, {}, {
    snapshot(data) {
      if ((data as { readonly kind?: unknown } | null)?.kind !== "frame") { silent(); return }
      if (tools) { play(data); return }
      early.push(data)
      loading ??= load().then(loaded => {
        tools = loaded
        for (const waiting of early.splice(0)) play(waiting)
      }).catch(() => { loading = null; early = [] })
    },
    refused: silent,
  })
  return () => { stop(); silent() }
}

/** `kernelIds`: the person's machines, one per line. A browser that cannot decode says nothing: the sound stays where it is heard. */
export function useAppSound(navigator: Navigator, kernelIds: string): void {
  useEffect(() => {
    if (!("AudioDecoder" in globalThis)) return
    const stops = kernelIds.split("\n").filter(Boolean).map(id => playAppSound(navigator, id as KernelId))
    return () => { for (const stop of stops) stop() }
  }, [navigator, kernelIds])
}
