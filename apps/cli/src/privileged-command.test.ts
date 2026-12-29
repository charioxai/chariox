// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { test } from "node:test"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"
import { parsePrivilegedRun, runPrivilegedCommand } from "./privileged-command.js"

test("privileged CLI preserves argv after -- without interpreting command flags", () => {
  assert.deepEqual(parsePrivilegedRun(["--entry", "machine password", "--timeout", "5", "--machine", "this", "--", "echo", "--entry", "literal", "a b", "$(true)"]), {
    request: { OwnerVault: { action: "run_privileged", id: "machine password", timeout_seconds: 5, machine: "this", argv: ["echo", "--entry", "literal", "a b", "$(true)"] } },
    options: { socket: undefined },
  })
})

test("privileged CLI refuses incomplete requests and secret-bearing options", () => {
  for (const args of [[], ["--entry", "x"], ["--entry", "x", "--"], ["--", "whoami"], ["--entry", " ", "--", "whoami"], ["--entry", "x", "--password", "never", "--", "whoami"], ...["0", "241", "NaN", "1.5"].map(value => ["--entry", "x", "--timeout", value, "--", "whoami"])]) {
    assert.throws(() => parsePrivilegedRun(args))
  }
})

test("privileged help needs no connection and unrelated commands are ignored", async t => {
  const output: unknown[][] = []
  t.mock.method(console, "log", (...args: unknown[]) => { output.push(args) })
  assert.equal(await runPrivilegedCommand(["privileged", "run", "--help"]), true)
  assert.match(String(output), /--entry/)
  assert.equal(await runPrivilegedCommand(["other"]), false)
})

test("privileged CLI forwards --machine and reports the kernel's cross-machine Vault and Room guidance", async t => {
  const message =
    "local transport `kernel access` failed: machine_unknown: this kernel (kernel-local-1) can run a privileged command only on its own machine using its own Vault; machine-remote-nelpx is not this machine. Privileged commands for machine-remote-nelpx use machine-remote-nelpx's Vault; run from a Room homed on machine-remote-nelpx."
  const kernel = await startFakeKernel((socket, frame) => {
    replyWith(socket, frame, { error: { code: "local_transport_error", message, retryable: false } })
  })
  const stderr: string[] = []
  const previousExitCode = process.exitCode
  t.mock.method(process.stderr, "write", (chunk: string | Uint8Array) => {
    stderr.push(String(chunk))
    return true
  })
  try {
    process.exitCode = undefined
    assert.equal(
      await runPrivilegedCommand([
        "privileged", "run", "--entry", "sweepd-no-such-entry", "--machine", "machine-remote-nelpx",
        "--socket", kernel.path, "--", "true",
      ]),
      true,
    )
    assert.deepEqual(kernel.frames.map(frame => frame.request), [{
      OwnerVault: {
        action: "run_privileged",
        id: "sweepd-no-such-entry",
        argv: ["true"],
        machine: "machine-remote-nelpx",
      },
    }])
    const parsed = JSON.parse(stderr.join("")) as { error: { code: string; message: string } }
    assert.equal(parsed.error.code, "local_transport_error")
    assert.match(parsed.error.message, /machine_unknown/)
    assert.match(parsed.error.message, /machine-remote-nelpx's Vault/)
    assert.match(parsed.error.message, /Room homed on machine-remote-nelpx/)
    assert.notEqual(process.exitCode, 0)
  } finally {
    process.exitCode = previousExitCode
    await kernel.close()
  }
})

test("row 2391: privileged run uses CHARIOX_DAEMON_SOCKET when CHARIOX_KERNEL_URL is unset", async t => {
  const kernel = await startFakeKernel((socket, frame) => {
    replyWith(socket, frame, {
      response: { OwnerVault: { result: { action: "privileged_run", outcome: { exit_code: 0, stdout: "ok\n", stderr: "" } } } },
    })
  })
  const output: unknown[] = []
  const stderr: string[] = []
  const saved = {
    url: process.env.CHARIOX_KERNEL_URL,
    token: process.env.CHARIOX_AGENT_CLI_TOKEN,
    port: process.env.CHARIOX_KERNEL_PORT,
    socket: process.env.CHARIOX_DAEMON_SOCKET,
    exit: process.exitCode,
  }
  t.mock.method(console, "log", (value: unknown) => { output.push(JSON.parse(String(value))) })
  t.mock.method(process.stderr, "write", (chunk: string | Uint8Array) => { stderr.push(String(chunk)); return true })
  try {
    delete process.env.CHARIOX_KERNEL_URL
    delete process.env.CHARIOX_AGENT_CLI_TOKEN
    process.env.CHARIOX_KERNEL_PORT = "1"
    process.env.CHARIOX_DAEMON_SOCKET = kernel.path
    process.exitCode = undefined
    assert.equal(await runPrivilegedCommand(["privileged", "run", "--entry", "pw", "--", "true"]), true)
    assert.deepEqual(stderr, [])
    assert.equal(process.exitCode, 0)
    assert.deepEqual(output, [{ exit_code: 0, stdout: "ok\n", stderr: "" }])
  } finally {
    if (saved.url === undefined) delete process.env.CHARIOX_KERNEL_URL; else process.env.CHARIOX_KERNEL_URL = saved.url
    if (saved.token === undefined) delete process.env.CHARIOX_AGENT_CLI_TOKEN; else process.env.CHARIOX_AGENT_CLI_TOKEN = saved.token
    if (saved.port === undefined) delete process.env.CHARIOX_KERNEL_PORT; else process.env.CHARIOX_KERNEL_PORT = saved.port
    if (saved.socket === undefined) delete process.env.CHARIOX_DAEMON_SOCKET; else process.env.CHARIOX_DAEMON_SOCKET = saved.socket
    process.exitCode = saved.exit
    await kernel.close()
  }
})
