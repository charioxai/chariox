// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  appInstallVoiceAccess,
  appInstallVoiceCapabilities,
  filterVoiceProvidersForApp,
  parseVoiceCapabilitiesFromWire,
} from "./app-install-voice.js"
import type { AppInstallPrompt } from "./app-install.js"

test("app-install-voice avoids chained filter/map/every allocations across parsing and access merging", () => {
  const install = {
    review: { capabilities: { voice: ["listen", "speak", "listen", "invalid"] } },
  } as unknown as AppInstallPrompt
  const wire = {
    Voice: {
      result: {
        event: "capabilities",
        providers: [
          { id: "p1", display_name: "OpenAI", capabilities: ["listen", "speak", "other"], configured: true },
          { id: "p2", display_name: "Local", capabilities: ["listen"], configured: false },
        ],
      },
    },
  }

  const origFilter = Array.prototype.filter
  const origMap = Array.prototype.map
  const origEvery = Array.prototype.every
  let filterCalls = 0
  let mapCalls = 0
  let everyCalls = 0
  Array.prototype.filter = function (this: unknown, ...args: Parameters<typeof origFilter>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("app-install-voice.js:")) filterCalls++
    return origFilter.apply(this, args)
  } as typeof origFilter
  Array.prototype.map = function (this: unknown, ...args: Parameters<typeof origMap>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("app-install-voice.js:")) mapCalls++
    return origMap.apply(this, args)
  } as typeof origMap
  Array.prototype.every = function (this: unknown, ...args: Parameters<typeof origEvery>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("app-install-voice.js:")) everyCalls++
    return origEvery.apply(this, args)
  } as typeof origEvery
  try {
    assert.deepEqual(appInstallVoiceCapabilities(install), ["listen", "speak"])
    assert.deepEqual(appInstallVoiceAccess(install, ["No access beyond its own data"]), [
      "Listen to speech",
      "Speak answers aloud",
    ])
    const providers = parseVoiceCapabilitiesFromWire(wire)
    assert.equal(providers.length, 2)
    assert.deepEqual(providers[0]!.capabilities, ["listen", "speak"])
    const matched = filterVoiceProvidersForApp(install, providers)
    assert.equal(matched.length, 1)
    assert.equal(matched[0]!.id, "p1")
    assert.equal(filterCalls, 0, "app-install-voice should not chain Array.prototype.filter")
    assert.equal(mapCalls, 0, "appInstallVoiceAccess should avoid Array.prototype.map")
    assert.equal(everyCalls, 0, "filterVoiceProvidersForApp should check capabilities with an indexed loop")
  } finally {
    Array.prototype.filter = origFilter
    Array.prototype.map = origMap
    Array.prototype.every = origEvery
  }
})
