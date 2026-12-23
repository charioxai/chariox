import assert from "node:assert/strict"
import test from "node:test"
import { createShellViewer } from "./shell-viewer.js"
import { defaultKernelEndpoint, parseShellCliArgs } from "./shell.js"

const target = { sessionId: "room-1", agentId: "agent-2", sliceId: "slice-3" }

test("createShellViewer rejects inherited CloudRelayStatus, non-string api_url, and unsafe URLs", async () => {
  const inherited = Object.create({ CloudRelayStatus: { profile: { api_url: "https://cloud.test" } } })
  await assert.rejects(createShellViewer({ send: async () => inherited })(target), /CloudRelayStatus/)

  await assert.rejects(
    createShellViewer({ send: async () => ({ CloudRelayStatus: { profile: { api_url: "   " } } }) })(target),
    /api_url/,
  )
  await assert.rejects(
    createShellViewer({ send: async () => ({ CloudRelayStatus: { profile: { api_url: "ftp://cloud.test" } } }) })(target),
    /http or https/,
  )
  await assert.rejects(
    createShellViewer({ send: async () => ({ CloudRelayStatus: { profile: { api_url: "https://user:pass@cloud.test" } } }) })(target),
    /without credentials/,
  )
})

test("parseShellCliArgs rejects prototype-polluting variable names", () => {
  for (const name of ["__proto__", "constructor", "prototype"]) {
    assert.throws(() => parseShellCliArgs(["--var", `${name}=x`]), /NAME=VALUE/)
  }
})

test("defaultKernelEndpoint brackets IPv6 hosts and validates CHARIOX_KERNEL_PORT", () => {
  const saved = {
    url: process.env.CHARIOX_KERNEL_URL,
    host: process.env.CHARIOX_KERNEL_HOST,
    port: process.env.CHARIOX_KERNEL_PORT,
  }
  try {
    delete process.env.CHARIOX_KERNEL_URL
    process.env.CHARIOX_KERNEL_HOST = "::1"
    process.env.CHARIOX_KERNEL_PORT = "43118"
    assert.equal(defaultKernelEndpoint(), "ws://[::1]:43118/kernel")

    process.env.CHARIOX_KERNEL_PORT = "70000"
    assert.throws(() => defaultKernelEndpoint(), /CHARIOX_KERNEL_PORT/)

    process.env.CHARIOX_KERNEL_PORT = "abc"
    assert.throws(() => defaultKernelEndpoint(), /CHARIOX_KERNEL_PORT/)
  } finally {
    if (saved.url === undefined) delete process.env.CHARIOX_KERNEL_URL; else process.env.CHARIOX_KERNEL_URL = saved.url
    if (saved.host === undefined) delete process.env.CHARIOX_KERNEL_HOST; else process.env.CHARIOX_KERNEL_HOST = saved.host
    if (saved.port === undefined) delete process.env.CHARIOX_KERNEL_PORT; else process.env.CHARIOX_KERNEL_PORT = saved.port
  }
})
