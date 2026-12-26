// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/** Round a browser layout measurement to the nearest tenth of a pixel. */
export function roundTenthPx(value) {
  if (!Number.isFinite(value)) throw new TypeError(`expected finite px measurement, got ${value}`)
  return Math.round(value * 10) / 10 + 0
}

/** True when `value` is at least `minimum` within a tenth-of-a-pixel tolerance on their difference. */
export function atLeastPx(value, minimum) {
  return roundTenthPx(value - minimum) >= 0
}

/** True when `value` is at most `maximum` within a tenth-of-a-pixel tolerance on their difference. */
export function atMostPx(value, maximum) {
  return roundTenthPx(value - maximum) <= 0
}

/** Wait until all finite running animations on the element's document have ended. */
export async function waitForSettledAnimations(locator) {
  await locator.evaluate(async node => {
    const frame = () => new Promise(resolve => requestAnimationFrame(resolve))
    await frame()
    const doc = node.ownerDocument
    const running = () => doc
      .getAnimations()
      .filter(animation => animation.playState === "running" && animation.effect?.getTiming?.().iterations !== Infinity)
    for (let pass = 0; pass < 4; pass++) {
      const active = running()
      if (active.length === 0) break
      await Promise.all(active.map(animation => animation.finished.catch(() => {})))
      await frame()
    }
  })
}
