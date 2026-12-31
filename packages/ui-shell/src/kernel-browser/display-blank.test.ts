// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { canvasIsBlank } from "./display.js"

function makeFakeCanvas(fill: (rgba: Uint8ClampedArray, w: number, h: number) => void): HTMLCanvasElement {
  const probePixels = new Uint8ClampedArray(64 * 40 * 4)
  const probeCtx = {
    setTransform() {},
    clearRect() { probePixels.fill(0) },
    scale() {},
    getImageData(sx: number, sy: number, sw: number, sh: number) {
      const data = new Uint8ClampedArray(sw * sh * 4)
      for (let y = 0; y < sh; y++) {
        for (let x = 0; x < sw; x++) {
          const src = ((sy + y) * 64 + (sx + x)) * 4
          const dst = (y * sw + x) * 4
          data[dst] = probePixels[src]!
          data[dst + 1] = probePixels[src + 1]!
          data[dst + 2] = probePixels[src + 2]!
          data[dst + 3] = probePixels[src + 3]!
        }
      }
      return { data }
    },
  }
  const ownerDocument = {
    createElement() {
      return {
        width: 0,
        height: 0,
        getContext() { return probeCtx },
      }
    },
  }
  const canvas = { width: 1280, height: 800, ownerDocument } as unknown as HTMLCanvasElement
  return Object.assign(canvas, {
    __draw: () => fill(probePixels, 64, 40),
  })
}

function fillSolid(rgba: Uint8ClampedArray, r: number, g: number, b: number, a = 255) {
  for (let i = 0; i < rgba.length; i += 4) {
    rgba[i] = r; rgba[i + 1] = g; rgba[i + 2] = b; rgba[i + 3] = a
  }
}

test("Row 3123: canvasIsBlank detects transparent, flat white, and flat dark pre-paint screens without hiding content or colored frames", () => {
  // 1. Transparent (undrawn) -> blank
  const empty = makeFakeCanvas(() => {}) as HTMLCanvasElement & { __draw: () => void }
  assert.equal(canvasIsBlank(empty, () => empty.__draw()), true)

  // 2. Flat white (#ffffff) -> blank
  const white = makeFakeCanvas(px => fillSolid(px, 255, 255, 255)) as HTMLCanvasElement & { __draw: () => void }
  assert.equal(canvasIsBlank(white, () => white.__draw()), true)

  // 3. Flat dark pre-paint frames (Twitch #0e0e10, Spotify/IMDb #121212, Chrome dark #202124) -> blank
  for (const [label, r, g, b] of [
    ["black", 0, 0, 0],
    ["twitch #0e0e10", 14, 14, 16],
    ["spotify #121212", 18, 18, 18],
    ["chrome dark #202124", 32, 33, 36],
  ] as const) {
    const dark = makeFakeCanvas(px => fillSolid(px, r, g, b)) as HTMLCanvasElement & { __draw: () => void }
    assert.equal(canvasIsBlank(dark, () => dark.__draw()), true, `${label} flat pre-paint frame must be detected as blank`)
  }

  // 4. Dark background with a visible top navbar inside y=10%..90% (row 5 in 64x40) -> NOT blank
  const darkWithHeader = makeFakeCanvas((px, w) => {
    fillSolid(px, 18, 18, 18)
    for (let x = 10; x < 50; x++) {
      const idx = (5 * w + x) * 4
      px[idx] = 240; px[idx + 1] = 240; px[idx + 2] = 240; px[idx + 3] = 255
    }
  }) as HTMLCanvasElement & { __draw: () => void }
  assert.equal(canvasIsBlank(darkWithHeader, () => darkWithHeader.__draw()), false, "dark page with top header bar is painted")

  // 5. Colored frames (blue/green/grey) -> NOT blank
  for (const [label, r, g, b] of [
    ["blue", 37, 99, 235],
    ["green", 22, 163, 74],
    ["mid-grey", 128, 128, 128],
  ] as const) {
    const colored = makeFakeCanvas(px => fillSolid(px, r, g, b)) as HTMLCanvasElement & { __draw: () => void }
    assert.equal(canvasIsBlank(colored, () => colored.__draw()), false, `${label} solid frame is not blank`)
  }
})
