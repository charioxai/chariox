// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// AudioWorkletProcessor served as a static 'self' JS asset (emitted by buildShellAssets) so strict
// script-src 'self' CSP on Phone local UI, Desktop loopback, and Cloud Web allows audioWorklet.addModule().
declare class AudioWorkletProcessor {
  readonly port: MessagePort
  constructor()
}
declare function registerProcessor(
  name: string,
  processorCtor: new () => AudioWorkletProcessor & { process(inputs: Float32Array[][]): boolean },
): void

class CharioxLiveCapture extends AudioWorkletProcessor {
  private readonly buf = new Float32Array(512)
  private pos = 0

  process(inputs: Float32Array[][]): boolean {
    const ch = inputs[0]?.[0]
    if (!ch) return true
    let i = 0
    while (i < ch.length) {
      const take = Math.min(ch.length - i, 512 - this.pos)
      this.buf.set(ch.subarray(i, i + take), this.pos)
      this.pos += take
      i += take
      if (this.pos === 512) {
        const frame = this.buf.slice()
        this.port.postMessage(frame, [frame.buffer])
        this.pos = 0
      }
    }
    return true
  }
}

registerProcessor("chariox-live-capture", CharioxLiveCapture)
