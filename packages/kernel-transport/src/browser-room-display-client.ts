// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { connectRoomSharedDisplay } from "./browser-room-shared-display.js"
import type { RoomSharedDisplayBinding } from "./room-display-types.js"
import type {UserAppKernelClient} from "./app-client.js"
import {
  type RelayKeypair,
} from "./relay-crypto.js"
import {
  loadBrowserRelayIdentity,
  replaceRevokedBrowserRelayIdentity,
  type BrowserRelayIdentity,
} from "./browser-relay-identity.js"
import {
  BrowserRoomDisplayChannel,
} from "./browser-room-display-channel.js"
import { waitForDisplayDecoderSlot, type RoomDisplayVideoDecoder } from "./browser-room-display-decoder-queue.js"

export type BrowserRoomDisplayBinding = {
  readonly viewerPublicKey: string
  readonly publicKeyThumbprint: string
  readonly publicKeyPersistence?: "ephemeral"
}

export type BrowserRoomDisplayEndpoint = {
  readonly url: string
  readonly streamProtocol: "chariox-display-v1" | "CXD1"
  readonly sharedDisplay?: RoomSharedDisplayBinding
  readonly streamId: string
  readonly peerPublicKey: string
}

export type BrowserRoomDisplaySessionState = {
  readonly status: "connecting" | "connected" | "degraded" | "disconnected" | "error" | "closed"
  readonly message: string
  readonly retry: "none" | "fresh_endpoint"
}

export type BrowserRoomDisplaySessionOptions = {
  readonly endpoint: BrowserRoomDisplayEndpoint
  readonly sharedClient?: () => Promise<UserAppKernelClient>
  readonly canvas: HTMLCanvasElement
  readonly onState: (state: BrowserRoomDisplaySessionState) => void
  readonly onFrame?: (size: { readonly width: number; readonly height: number }) => void
}

export type BrowserRoomDisplaySession = {
  readonly close: () => Promise<void>
}

export type BrowserRoomDisplayWebSocket = {
  binaryType: string
  readonly url: string
  addEventListener(type: string, listener: (event: Event) => void): void
  removeEventListener(type: string, listener: (event: Event) => void): void
  send(data: Uint8Array<ArrayBuffer>): void
  close(code?: number, reason?: string): void
}

export type BrowserRoomDisplayClientDeps = {
  readonly createWebSocket: (url: string) => BrowserRoomDisplayWebSocket
  readonly createVideoDecoder: (init: VideoDecoderInit) => RoomDisplayVideoDecoder
  readonly createEncodedVideoChunk: (init: EncodedVideoChunkInit) => EncodedVideoChunk
  readonly supportsVideoDecoder: () => boolean
  readonly setTimeout: (callback: () => void, delayMs: number) => BrowserRoomDisplayTimer
  readonly clearTimeout: (timerId: BrowserRoomDisplayTimer) => void
  readonly relayIdentity: () => Promise<BrowserRelayIdentity>
  readonly targetRelayIdentity: (targetRef: string) => Promise<BrowserRelayIdentity | undefined>
  readonly replaceRevokedRelayIdentity: (revoked: BrowserRelayIdentity, targetRef: string) => Promise<BrowserRelayIdentity>
}

type BrowserRoomDisplayTimer = number | ReturnType<typeof globalThis.setTimeout>

type BoundRelayIdentity = { readonly identity: BrowserRelayIdentity; readonly binding: BrowserRoomDisplayBinding }

const utf8Encoder = new TextEncoder()
const utf8FatalDecoder = new TextDecoder("utf-8", { fatal: true })
const hexDigits = "0123456789abcdef"

export class BrowserRoomDisplayClient {
  private readonly identity: Promise<BoundRelayIdentity>
  // Kernels whose owner revoked the page key use their own replacement key.
  private readonly targetIdentities = new Map<string, Promise<BoundRelayIdentity>>()
  private readonly deps: BrowserRoomDisplayClientDeps

  constructor(deps: Partial<BrowserRoomDisplayClientDeps> = {}) {
    this.deps = {
      createWebSocket: deps.createWebSocket ?? ((url) => new WebSocket(url)),
      createVideoDecoder: deps.createVideoDecoder ?? ((init) => new VideoDecoder(init)),
      createEncodedVideoChunk: deps.createEncodedVideoChunk ?? ((init) => new EncodedVideoChunk(init)),
      supportsVideoDecoder: deps.supportsVideoDecoder ?? (() => (
        typeof VideoDecoder !== "undefined" && typeof EncodedVideoChunk !== "undefined"
      )),
      setTimeout: deps.setTimeout ?? ((callback, delayMs) => globalThis.setTimeout(callback, delayMs)),
      clearTimeout: deps.clearTimeout ?? ((timerId) => globalThis.clearTimeout(
        timerId as ReturnType<typeof globalThis.setTimeout>,
      )),
      relayIdentity: deps.relayIdentity ?? (() => loadBrowserRelayIdentity(null)),
      targetRelayIdentity: deps.targetRelayIdentity ?? (async () => undefined),
      replaceRevokedRelayIdentity: deps.replaceRevokedRelayIdentity
        ?? ((revoked, targetRef) => replaceRevokedBrowserRelayIdentity(null, revoked, targetRef)),
    }
    this.identity = this.deps.relayIdentity().then(bindRelayIdentity)
  }

  // kernel requests and subscriptions prove the same key
  // that bootstrap and display admission bind for that kernel. Fresh nonces remain per packet.
  runtimeRelayKeypair(targetRef?: string | null): Promise<RelayKeypair> {
    return this.identityFor(targetRef).then((value) => value.identity.keypair)
  }

  binding(targetRef?: string | null): Promise<BrowserRoomDisplayBinding> {
    return this.identityFor(targetRef).then((value) => value.binding)
  }

  // the owner of kernel `targetRef` revoked this key. That kernel's later
  // bootstraps, requests and displays use one replacement key; other kernels keep theirs.
  // Concurrent callers reporting the same key replace it once.
  replaceRevokedIdentity(publicKeyThumbprint: string, targetRef: string): Promise<BrowserRoomDisplayBinding> {
    const previous = this.identityFor(targetRef)
    const next = previous.then(async (current) => (
      current.binding.publicKeyThumbprint === publicKeyThumbprint
        ? bindRelayIdentity(await this.deps.replaceRevokedRelayIdentity(current.identity, targetRef))
        : current
    )).catch(() => previous)
    this.targetIdentities.set(targetRef, next)
    return next.then((value) => value.binding)
  }

  private identityFor(targetRef: string | null | undefined): Promise<BoundRelayIdentity> {
    if (!targetRef) return this.identity
    let identity = this.targetIdentities.get(targetRef)
    if (!identity) {
      identity = this.deps.targetRelayIdentity(targetRef).then(
        (own) => own ? bindRelayIdentity(own) : this.identity,
        () => this.identity,
      )
      this.targetIdentities.set(targetRef, identity)
    }
    return identity
  }

  connect(options: BrowserRoomDisplaySessionOptions, targetRef?: string | null): BrowserRoomDisplaySession {
    if (options.endpoint.streamProtocol === "CXD1") return connectRoomSharedDisplay(options)
    let socket: BrowserRoomDisplayWebSocket | null = null
    let opened = false
    let closed = false
    let failed = false
    let channel: BrowserRoomDisplayChannel | null = null
    let incoming = Promise.resolve()
    let outgoing = Promise.resolve()
    let decoder: ReturnType<BrowserRoomDisplayClientDeps["createVideoDecoder"]> | null = null
    let decoderLifetime: AbortController | null = null
    let decoderCodec: string | null = null
    let decoderWidth = 0
    let decoderHeight = 0
    let hasKeyframe = false
    let displayConnected = false
    let frameTimestampUs = 0
    let startupTimer: BrowserRoomDisplayTimer | null = null
    options.onState({ status: "connecting", message: "connecting to Room display", retry: "none" })

    const sendControlNow = async (control: string): Promise<void> => {
      if (!socket || !channel || !opened || closed || failed) return
      for (const packet of await channel.encodeText(control)) {
        if (!closed && !failed) socket.send(utf8Encoder.encode(packet))
      }
    }

    const queueControl = (control: string): Promise<void> => {
      const result = outgoing.then(() => sendControlNow(control))
      outgoing = result.catch(() => undefined)
      return result
    }

    const closeDecoder = (): void => {
      decoderLifetime?.abort()
      decoderLifetime = null
      if (decoder && decoder.state !== "closed") {
        try {
          decoder.close()
        } catch {
          // The decoder may already be closing after a platform error.
        }
      }
      decoder = null
      decoderCodec = null
      decoderWidth = 0
      decoderHeight = 0
      hasKeyframe = false
      displayConnected = false
    }

    const clearStartupTimer = (): void => {
      if (startupTimer === null) return
      this.deps.clearTimeout(startupTimer)
      startupTimer = null
    }

    const disconnect = (message: string, closeSocket: boolean): void => {
      if (failed || closed) return
      failed = true
      clearStartupTimer()
      closeDecoder()
      options.onState({ status: "disconnected", message, retry: "fresh_endpoint" })
      if (closeSocket) socket?.close(1000, "fresh display endpoint required")
    }

    const requestKeyframe = (message: string): void => {
      displayConnected = false
      options.onState({ status: "degraded", message, retry: "none" })
      void queueControl("REQUEST_KEYFRAME").catch(fail)
    }

    const configureDecoder = (codec: string, width: number, height: number): void => {
      closeDecoder()
      const context = options.canvas.getContext("2d", { alpha: false })
      if (!context) throw new Error("slice screen canvas is unavailable")
      decoder = this.deps.createVideoDecoder({
        output: (frame) => {
          try {
            if (closed || failed) return
            if (options.canvas.width !== frame.displayWidth) options.canvas.width = frame.displayWidth
            if (options.canvas.height !== frame.displayHeight) options.canvas.height = frame.displayHeight
            context.drawImage(frame, 0, 0)
            options.onFrame?.({ width: frame.displayWidth, height: frame.displayHeight })
            clearStartupTimer()
            if (!displayConnected) {
              displayConnected = true
              options.onState({ status: "connected", message: "Room display connected", retry: "none" })
            }
          } finally {
            frame.close()
          }
        },
        error: () => {
          closeDecoder()
          if (!closed && !failed) requestKeyframe("video decoder reset; requesting a keyframe")
        },
      })
      decoderLifetime = new AbortController()
      decoder.configure({
        codec,
        codedWidth: width,
        codedHeight: height,
        optimizeForLatency: true,
      })
      decoderCodec = codec
      decoderWidth = width
      decoderHeight = height
      hasKeyframe = true
    }

    const handleVideoFrame = async (data: Uint8Array): Promise<void> => {
      if (data.byteLength <= 10 || data[0] !== 0x04) {
        throw new Error("Selkies H264 frame is malformed")
      }
      if (data[1] !== 0x00 && data[1] !== 0x01) {
        throw new Error("Selkies H264 frame key flag is invalid")
      }
      const keyframe = data[1] === 0x01
      const frameId = uint16(data, 2)
      const stripeY = uint16(data, 4)
      const width = uint16(data, 6)
      const height = uint16(data, 8)
      if (stripeY !== 0 || width === 0 || height === 0 || width > 8_192 || height > 8_192) {
        throw new Error("Selkies full-frame geometry is unsupported")
      }
      // acknowledge receipt even when decoder recovery
      // discards this delta. Withholding acknowledgements can fill the sender's
      // window with queued deltas and prevent the requested keyframe arriving.
      void queueControl(`CLIENT_FRAME_ACK ${frameId}`).catch(fail)
      const h264 = data.subarray(10)
      const codec = keyframe ? parseAvcCodecFromAnnexB(h264) : decoderCodec
      if (!codec) {
        requestKeyframe("waiting for an H264 keyframe")
        return
      }
      if (
        !decoder
        || decoder.state === "closed"
        || decoderCodec !== codec
        || decoderWidth !== width
        || decoderHeight !== height
      ) {
        if (!keyframe) {
          requestKeyframe("video geometry changed; requesting a keyframe")
          return
        }
        configureDecoder(codec, width, height)
      }
      if (!decoder) throw new Error("video decoder is unavailable")
      if (!keyframe && !hasKeyframe) return
      const current = decoder
      const lifetime = decoderLifetime
      if (!lifetime) return
      try {
        if (!await waitForDisplayDecoderSlot(current, lifetime.signal, this.deps)) return
      } catch {
        disconnect("Room display decoder stalled; reconnecting", true)
        return
      }
      if (decoder !== current || closed || failed) return
      frameTimestampUs += 33_333
      decoder.decode(this.deps.createEncodedVideoChunk({
        type: keyframe ? "key" : "delta",
        timestamp: frameTimestampUs,
        data: h264,
      }))
      if (keyframe) hasKeyframe = true
    }

    const fail = (error: unknown): void => {
      if (failed || closed) return
      failed = true
      clearStartupTimer()
      closeDecoder()
      options.onState({
        status: "error",
        message: error instanceof Error ? error.message : "display channel failed",
        retry: "none",
      })
      socket?.close(1000, "invalid display channel")
    }

    const handleMessage = async (event: Event): Promise<void> => {
      if (closed || failed) return
      if (
        !(event instanceof MessageEvent)
        || !(event.data instanceof ArrayBuffer)
        || event.data.byteLength > 128 * 1024
        || !channel
      ) {
        throw new Error("display relay packet is malformed")
      }
      const message = await channel.decode(utf8FatalDecoder.decode(event.data))
      if (!message) return
      if (message.kind === "text") {
        const text = utf8FatalDecoder.decode(message.data)
        if (text === "VIDEO_STARTED") {
          // The control acknowledgement only confirms that the stream started;
          // the decoder output callback owns first-paint readiness and the
          // startup deadline stays armed until it paints a frame.
        } else if (text === "PIPELINE_RESETTING primary") {
          closeDecoder()
          requestKeyframe("video pipeline is restarting")
        } else if (text === "VIDEO_STOPPED") {
          closeDecoder()
          options.onState({ status: "degraded", message: "Room display video stopped", retry: "none" })
        }
        return
      }
      await handleVideoFrame(message.data)
    }

    const onMessage = (event: Event): void => {
      incoming = incoming.then(() => handleMessage(event)).catch(fail)
    }

    const onClose = (): void => {
      disconnect("Room display disconnected", false)
    }

    const onError = (): void => {
      disconnect("Room display connection failed", true)
    }

    const start = this.runtimeRelayKeypair(targetRef).then((keypair) => {
      if (closed) return
      if (!this.deps.supportsVideoDecoder()) {
        throw new Error("This browser does not support WebCodecs H264 display")
      }
      channel = new BrowserRoomDisplayChannel(
        keypair,
        options.endpoint.peerPublicKey,
        options.endpoint.streamId,
      )
      socket = this.deps.createWebSocket(options.endpoint.url)
      socket.binaryType = "arraybuffer"
      socket.addEventListener("message", onMessage)
      socket.addEventListener("close", onClose)
      socket.addEventListener("error", onError)
      startupTimer = this.deps.setTimeout(() => {
        startupTimer = null
        disconnect("Room display startup timed out", true)
      }, 15_000)
      socket.addEventListener("open", () => {
        opened = true
        void queueControl("START_VIDEO").catch(fail)
      })
    }).catch(fail)

    return {
      close: async () => {
        await start
        if (closed) return
        if (opened) {
          await queueControl("STOP_VIDEO").catch(() => undefined)
        }
        closed = true
        clearStartupTimer()
        closeDecoder()
        if (socket) {
          socket.removeEventListener("message", onMessage)
          socket.removeEventListener("close", onClose)
          socket.removeEventListener("error", onError)
        }
        socket?.close(1000, "display closed")
        options.onState({ status: "closed", message: "Room display closed", retry: "none" })
      },
    }
  }
}

async function bindRelayIdentity(identity: BrowserRelayIdentity): Promise<BoundRelayIdentity> {
  const { keypair, persistence } = identity
  return {
    identity,
    binding: {
      ...(persistence === "ephemeral" ? { publicKeyPersistence: "ephemeral" as const } : {}),
      viewerPublicKey: keypair.publicKeyBase64,
      publicKeyThumbprint: bytesToHex(new Uint8Array(await crypto.subtle.digest(
        "SHA-256",
        utf8Encoder.encode(keypair.publicKeyBase64),
      ))),
    },
  }
}

function bytesToHex(bytes: Uint8Array): string {
  let out = ""
  for (let i = 0; i < bytes.length; i += 1) {
    const byte = bytes[i]!
    out += hexDigits[byte >> 4]! + hexDigits[byte & 0xf]!
  }
  return out
}

function uint16(bytes: Uint8Array, offset: number): number {
  return ((bytes[offset] ?? 0) << 8) | (bytes[offset + 1] ?? 0)
}

// Selkies sends Annex-B AVC. A keyframe carries an SPS whose first three RBSP
// bytes define the WebCodecs codec string, matching the pinned Selkies viewer.
function parseAvcCodecFromAnnexB(bytes: Uint8Array): string | null {
  const hex = (value: number): string => value.toString(16).toUpperCase().padStart(2, "0")
  for (let index = 0; index + 3 < bytes.length;) {
    const startLength = bytes[index] === 0 && bytes[index + 1] === 0 && bytes[index + 2] === 1
      ? 3
      : index + 4 < bytes.length
        && bytes[index] === 0
        && bytes[index + 1] === 0
        && bytes[index + 2] === 0
        && bytes[index + 3] === 1
        ? 4
        : 0
    if (!startLength) {
      index += 1
      continue
    }
    const nalStart = index + startLength
    const nalHeader = bytes[nalStart]
    if (nalHeader === undefined) return null
    if ((nalHeader & 0x80) === 0 && (nalHeader & 0x1f) === 7) {
      const profile = bytes[nalStart + 1]
      const constraints = bytes[nalStart + 2]
      const level = bytes[nalStart + 3]
      return profile === undefined || constraints === undefined || level === undefined
        ? null
        : `avc1.${hex(profile)}${hex(constraints)}${hex(level)}`
    }
    index = nalStart
  }
  return null
}
