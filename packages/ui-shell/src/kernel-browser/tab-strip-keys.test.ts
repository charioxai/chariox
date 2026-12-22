import assert from "node:assert/strict"
import test from "node:test"
import { browserTabShortcut } from "./tab-strip-keys.js"

function withPlatform<T>(platform: string, fn: () => T): T {
  const prev = (globalThis as { window?: unknown }).window
  Object.defineProperty(globalThis, "window", {
    value: { navigator: { platform } },
    configurable: true,
    writable: true,
  })
  try {
    return fn()
  } finally {
    if (prev === undefined) {
      delete (globalThis as { window?: unknown }).window
    } else {
      Object.defineProperty(globalThis, "window", { value: prev, configurable: true, writable: true })
    }
  }
}

const key = (
  k: string,
  mods: { ctrlKey?: boolean; metaKey?: boolean; altKey?: boolean; shiftKey?: boolean } = {},
) => ({
  key: k,
  ctrlKey: Boolean(mods.ctrlKey),
  metaKey: Boolean(mods.metaKey),
  altKey: Boolean(mods.altKey),
  shiftKey: Boolean(mods.shiftKey),
})

test("browserTabShortcut uses Meta on macOS and leaves Ctrl+W/Ctrl+T for page editors", () => {
  withPlatform("MacIntel", () => {
    assert.equal(browserTabShortcut(key("t", { metaKey: true })), "new")
    assert.equal(browserTabShortcut(key("w", { metaKey: true })), "close")
    assert.equal(browserTabShortcut(key("W", { metaKey: true })), "close")
    assert.equal(browserTabShortcut(key("w", { ctrlKey: true })), null)
    assert.equal(browserTabShortcut(key("t", { ctrlKey: true })), null)
    assert.equal(browserTabShortcut(key("w", { ctrlKey: true, metaKey: true })), null)
    assert.equal(browserTabShortcut(key("t", { ctrlKey: true, metaKey: true })), null)
    assert.equal(browserTabShortcut(key("ArrowRight", { metaKey: true, altKey: true })), "next")
    assert.equal(browserTabShortcut(key("ArrowLeft", { metaKey: true, altKey: true })), "prev")
    assert.equal(browserTabShortcut(key("]", { metaKey: true, shiftKey: true })), "next")
    assert.equal(browserTabShortcut(key("[", { metaKey: true, shiftKey: true })), "prev")
    assert.equal(browserTabShortcut(key("Tab", { ctrlKey: true })), "next")
    assert.equal(browserTabShortcut(key("Tab", { ctrlKey: true, shiftKey: true })), "prev")
  })
})

test("browserTabShortcut uses Ctrl on Linux/Windows and ignores Meta+W/Meta+T", () => {
  withPlatform("Linux x86_64", () => {
    assert.equal(browserTabShortcut(key("t", { ctrlKey: true })), "new")
    assert.equal(browserTabShortcut(key("w", { ctrlKey: true })), "close")
    assert.equal(browserTabShortcut(key("w", { metaKey: true })), null)
    assert.equal(browserTabShortcut(key("t", { metaKey: true })), null)
    assert.equal(browserTabShortcut(key("w", { ctrlKey: true, metaKey: true })), null)
    assert.equal(browserTabShortcut(key("t", { ctrlKey: true, metaKey: true })), null)
    assert.equal(browserTabShortcut(key("PageDown", { ctrlKey: true })), "next")
    assert.equal(browserTabShortcut(key("PageUp", { ctrlKey: true })), "prev")
  })
})
