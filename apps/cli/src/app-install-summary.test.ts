import assert from "node:assert/strict"
import test from "node:test"
import type { AppInstallPrompt } from "@chariox/kernel-client/kernel-types"
import { appInstallSummary } from "./app-install-summary.js"

function installPrompt(capabilities: Record<string, unknown>): AppInstallPrompt {
  return {
    request_id: "req-1",
    operation: "install",
    review: {
      appId: "com.example.voice-assistant",
      version: "0.1.0",
      publisherName: "Example",
      capabilities,
    },
  }
}

test("voice-only App renders declared voice capabilities instead of no-access fallback", () => {
  const summary = appInstallSummary(installPrompt({ voice: ["duplex"] }))
  assert.deepEqual(summary.access, ["Use live two-way voice (duplex)"])
  assert.ok(!summary.access.includes("No access beyond its own data"))
})

test("listen, speak, and duplex voice capabilities render in plain English", () => {
  const summary = appInstallSummary(installPrompt({ voice: ["listen", "speak", "duplex"] }))
  assert.deepEqual(summary.access, [
    "Listen to your voice (speech-to-text)",
    "Speak aloud (text-to-speech)",
    "Use live two-way voice (duplex)",
  ])
})

test("App without capabilities still reports no access beyond its own data", () => {
  const summary = appInstallSummary(installPrompt({}))
  assert.deepEqual(summary.access, ["No access beyond its own data"])
})

test("capabilities.tcp and capabilities.deviceCamera report actual access in plain words", () => {
  const mail = appInstallSummary(installPrompt({
    tcp: { allowedPorts: [143, 443, 465, 587, 993, 2525], allowDynamicHosts: true, requireTls: true, allowStartTls: true },
  }))
  assert.deepEqual(mail.access, ["Connects to any server (ports 143, 443, 465, 587, 993, 2525)"])

  const cal = appInstallSummary(installPrompt({
    tcp: { allowedPorts: [443], allowDynamicHosts: true, requireTls: true },
  }))
  assert.deepEqual(cal.access, ["Connects to any server (port 443)"])

  const disabled = appInstallSummary(installPrompt({
    tcp: { allowedPorts: [443], allowDynamicHosts: false },
  }))
  assert.deepEqual(disabled.access, ["No access beyond its own data"])

  const srvOnly = appInstallSummary(installPrompt({
    tcp: { allowedPorts: [443], allowDynamicHosts: false, dnsSrvPrefixes: ["_imaps._tcp"] },
  }))
  assert.deepEqual(srvOnly.access, ["Looks up DNS SRV records (_imaps._tcp)"])

  const camera = appInstallSummary(installPrompt({ deviceCamera: true }))
  assert.deepEqual(camera.access, ["Use this machine's camera"])
})

test("an App that acts by itself or as its owner never reads as having no access", () => {
  const lines = (capabilities: Record<string, unknown>) => appInstallSummary(installPrompt(capabilities)).access
  assert.deepEqual(lines({ schedules: { incoming: ["digest"], maxSchedules: 4 } }), ["Runs by itself on a schedule"])
  assert.deepEqual(lines({ eventRouting: { generator: "dev.chariox.github", incoming: ["pull"], maxRoutes: 10 } }), ["Receives events from GitHub"])
  assert.deepEqual(
    lines({ eventRouting: { generator: "com.example.github", incoming: ["pull"], maxRoutes: 10 } }),
    ["Receives events from com.example.github"],
    "another publisher's generator keeps its full id",
  )
  assert.deepEqual(lines({ workspace: { credential: "github" } }), ["Commits and pushes code with your GitHub account"])
  assert.deepEqual(lines({ harnesses: { scope: "app_data", providers: ["claude", "codex"] } }), ["Runs its own agents (claude, codex)"])
  assert.deepEqual(lines({ schedules: null, eventRouting: null }), ["No access beyond its own data"])
})
