// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { canvasIsBlank } from "./display.js"

function makeFakeCanvas(width: number, height: number, fill: (x: number, y: number) => readonly [number, number, number, number]) {
  const probePixels = new Uint8ClampedArray(64 * 40 * 4)
  const fakeContext = {
    setTransform() {},
    clearRect() { probePixels.fill(0) },
    scale() {},
    paint() {
      for (let y = 0; y < 40; y++) {
        for (let x = 0; x < 64; x++) {
          const [r, g, b, a] = fill(x, y)
          const i = (y * 64 + x) * 4
          probePixels[i] = r; probePixels[i + 1] = g; probePixels[i + 2] = b; probePixels[i + 3] = a
        }
      }
    },
    getImageData(sx: number, sy: number, sw: number, sh: number) {
      const data = new Uint8ClampedArray(sw * sh * 4)
      for (let row = 0; row < sh; row++) {
        for (let col = 0; col < sw; col++) {
          const src = ((sy + row) * 64 + (sx + col)) * 4
          const dst = (row * sw + col) * 4
          data[dst] = probePixels[src]!
          data[dst + 1] = probePixels[src + 1]!
          data[dst + 2] = probePixels[src + 2]!
          data[dst + 3] = probePixels[src + 3]!
        }
      }
      return { data }
    },
  }
  const fakeDoc = {
    createElement(tag: string) {
      assert.equal(tag, "canvas")
      return { width: 0, height: 0, getContext: () => fakeContext }
    },
  }
  const canvas = { width, height, ownerDocument: fakeDoc } as unknown as HTMLCanvasElement
  return { canvas, draw: () => fakeContext.paint() }
}

test("Row 3123: canvasIsBlank holds only transparent or near-white centre frames, never flat dark frames or dark navbars", () => {
  const transparent = makeFakeCanvas(1280, 800, () => [0, 0, 0, 0])
  assert.equal(canvasIsBlank(transparent.canvas, transparent.draw), true, "transparent frame is blank")

  const white = makeFakeCanvas(1280, 800, () => [255, 255, 255, 255])
  assert.equal(canvasIsBlank(white.canvas, white.draw), true, "flat white pre-paint frame is blank")

  // White page whose only painted chrome is a sparse top/bottom bar in y=10..25% stays blank in the centre 50%.
  const sparseWhiteTopBar = makeFakeCanvas(1280, 800, (_x, y) => (y >= 4 && y <= 8 ? [30, 30, 30, 255] : [255, 255, 255, 255]))
  assert.equal(canvasIsBlank(sparseWhiteTopBar.canvas, sparseWhiteTopBar.draw), true, "white page with only an upper y=10..25% bar stays held as blank")

  // Flat dark frames (black video intro, dark canvas/WebGL, or dark page with a 56-64 px top bar) must never be held for 10 s.
  const blackIntro = makeFakeCanvas(1280, 800, () => [0, 0, 0, 255])
  assert.equal(canvasIsBlank(blackIntro.canvas, blackIntro.draw), false, "black video intro must not be held as blank")

  const darkShell = makeFakeCanvas(1280, 800, () => [14, 14, 16, 255])
  assert.equal(canvasIsBlank(darkShell.canvas, darkShell.draw), false, "dark page (#0e0e10) must not be held as blank")

  const darkNavbar = makeFakeCanvas(1280, 800, (_x, y) => (y < 3 ? [40, 40, 44, 255] : [18, 18, 18, 255]))
  assert.equal(canvasIsBlank(darkNavbar.canvas, darkNavbar.draw), false, "dark page with 56-64 px navbar must not be held as blank")
})
