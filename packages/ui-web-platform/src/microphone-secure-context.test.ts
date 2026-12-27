// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { insecureMicrophoneMessage, knownHttpsAddress } from "./microphone-secure-context.js"

test("row 1825: secure and non-browser contexts return null", () => {
  assert.equal(insecureMicrophoneMessage({ isSecureContext: true, location: { protocol: "https:", hostname: "staging.chariox.com", pathname: "/terminal" } }), null)
  assert.equal(insecureMicrophoneMessage({ isSecureContext: true, location: { protocol: "http:", hostname: "127.0.0.1", port: "43118", pathname: "/terminal" } }), null)
  assert.equal(insecureMicrophoneMessage({ isSecureContext: undefined, location: undefined }), null)
})

test("row 1825: insecure named domain on default HTTP port offers the clean https address without query or fragment", () => {
  assert.equal(
    knownHttpsAddress({ protocol: "http:", hostname: "staging.chariox.com", port: "", pathname: "/terminal" }),
    "https://staging.chariox.com/terminal",
  )
  assert.equal(
    knownHttpsAddress({ protocol: "http:", hostname: "Chariox.com", port: "80", pathname: "/" }),
    "https://chariox.com",
  )
  assert.equal(
    insecureMicrophoneMessage({
      isSecureContext: false,
      location: { protocol: "http:", hostname: "staging.chariox.com", port: "", pathname: "/terminal" },
    }),
    "The microphone needs an https address. Open https://staging.chariox.com/terminal and try again.",
  )
})

test("row 1825: insecure LAN IP, .local host, bare hostname, or custom port never fabricates a broken https link", () => {
  const generic = "The microphone needs an https address. Open this page at its https address and try again."
  for (const location of [
    { protocol: "http:", hostname: "192.168.1.20", port: "43118", pathname: "/terminal" },
    { protocol: "http:", hostname: "10.0.0.5", port: "", pathname: "/terminal" },
    { protocol: "http:", hostname: "[fe80::1]", port: "", pathname: "/terminal" },
    { protocol: "http:", hostname: "laptop.local", port: "", pathname: "/terminal" },
    { protocol: "http:", hostname: "workstation", port: "", pathname: "/terminal" },
    { protocol: "http:", hostname: "staging.chariox.com", port: "8080", pathname: "/terminal" },
    null,
    undefined,
  ]) {
    assert.equal(knownHttpsAddress(location), null, JSON.stringify(location))
    assert.equal(insecureMicrophoneMessage({ isSecureContext: false, location }), generic, JSON.stringify(location))
  }
})

test("row 1825: default environment reads globalThis.isSecureContext and globalThis.location", t => {
  const prevSecure = Object.getOwnPropertyDescriptor(globalThis, "isSecureContext")
  const prevLocation = Object.getOwnPropertyDescriptor(globalThis, "location")
  t.after(() => {
    if (prevSecure) Object.defineProperty(globalThis, "isSecureContext", prevSecure)
    else delete (globalThis as { isSecureContext?: unknown }).isSecureContext
    if (prevLocation) Object.defineProperty(globalThis, "location", prevLocation)
    else delete (globalThis as { location?: unknown }).location
  })

  Object.defineProperty(globalThis, "isSecureContext", { value: false, configurable: true })
  Object.defineProperty(globalThis, "location", {
    value: { protocol: "http:", hostname: "192.168.1.20", port: "3000", pathname: "/terminal" },
    configurable: true,
  })
  assert.equal(
    insecureMicrophoneMessage(),
    "The microphone needs an https address. Open this page at its https address and try again.",
  )

  Object.defineProperty(globalThis, "location", {
    value: { protocol: "http:", hostname: "staging.chariox.com", port: "", pathname: "/terminal" },
    configurable: true,
  })
  assert.equal(
    insecureMicrophoneMessage(),
    "The microphone needs an https address. Open https://staging.chariox.com/terminal and try again.",
  )
})
