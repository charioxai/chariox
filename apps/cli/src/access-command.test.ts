// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-10 / MP-11: one process-bound grant for the whole local kernel.
import assert from "node:assert/strict"
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"
import { LocalIpcClient } from "@chariox/kernel-client/ipc"
import { parseAccessRequest, runAccessCommand } from "./access-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"

test("access request has no session scope and leaves the holder to the kernel unless --holder-pid names a host pid", () => {
  const result = parseAccessRequest(["--holder-pid", "42", "--minutes", "480", "--socket", "/tmp/k.sock"])
  assert.deepEqual(result, { request: { RequestKernelAccess: { holder_pid: 42, term: { minutes: 480 } } }, socket: "/tmp/k.sock", noWait: false })
  assert.deepEqual(parseAccessRequest([]).request, { RequestKernelAccess: {} })
  assert.deepEqual(parseAccessRequest(["--reason", "Check the test kernel"]).request, {
    RequestKernelAccess: { reason: "Check the test kernel" },
  })
  for (const argv of [["--session", "s"], ["--holder-pid", "0"], ["--holder-pid", "1"], ["--minutes", "1.5"], ["--holder-pid", "5", "--holder-pid", "6"], ["--passkey", "never"], ["--until-exit", "--minutes", "30"], ["--until-exit", "--until-exit"]]) {
    assert.throws(() => parseAccessRequest(argv))
  }
})

test("access request can ask to last until the agent exits, and --no-wait asks the kernel to wait instead", () => {
  assert.deepEqual(parseAccessRequest(["--until-exit"]).request, { RequestKernelAccess: { term: "until_holder_exits" } })
  assert.deepEqual(parseAccessRequest(["--socket", "/tmp/k.sock", "--until-exit", "--holder-pid", "7"]), { request: { RequestKernelAccess: { holder_pid: 7, term: "until_holder_exits" } }, socket: "/tmp/k.sock", noWait: false })
  assert.deepEqual(parseAccessRequest(["--until-exit", "--no-wait"]), { request: { RequestKernelAccess: { term: "until_holder_exits", no_wait: true } }, socket: undefined, noWait: true })
  assert.throws(() => parseAccessRequest(["--no-wait", "--no-wait"]))
})

async function run(argv: string[], answer: Parameters<typeof replyWith>[2]) {
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, answer))
  const previous = { out: console.log, err: console.error, exit: process.exitCode }
  let out = ""
  console.log = (line: string) => { out += line }
  console.error = () => {}
  try {
    await runAccessCommand([...argv, "--socket", kernel.path])
    return { out, exit: process.exitCode as number | undefined, requests: kernel.frames.map(frame => frame.request) }
  } finally {
    console.log = previous.out
    console.error = previous.err
    process.exitCode = previous.exit
    await kernel.close()
  }
}

const status = (state: string, extra: Record<string, unknown> = {}) => ({ response: { KernelAccessStatus: { status: { state, holder_pid: 4242, holder_executable: "/usr/bin/codex", ...extra } } } })

test("--no-wait leaves the pending request with the kernel: exit 6 and no process left behind", async () => {
  const pending = await run(["access", "request", "--until-exit", "--no-wait"], status("pending"))
  assert.deepEqual(pending.requests, [{ RequestKernelAccess: { term: "until_holder_exits", no_wait: true } }])
  assert.deepEqual(JSON.parse(pending.out), {
    status: "pending",
    message: "Waiting for the owner.",
    note: "Access is bound to your running agent session (if your agent exits, the request is withdrawn). Run chariox access status to check the decision.",
  })
  assert.equal(pending.exit, 6)
  const grant = { grant_id: "access-1", owner_user_id: "local", holder_pid: 4242, holder_executable: "/usr/bin/codex", term: "until_holder_exits" }
  const expectedGrant = { grant_id: "access-1", owner_user_id: "local", holder_executable: "/usr/bin/codex", term: "until_holder_exits" }
  const standing = await run(["access", "request", "--until-exit", "--no-wait"], status("granted", { grant }))
  assert.deepEqual(JSON.parse(standing.out), expectedGrant)
  assert.equal(standing.exit, undefined)
  const following = await run(["access", "request", "--until-exit", "--no-wait"], status("granted", { grant, follows: 2 }))
  assert.deepEqual(JSON.parse(following.out), { ...expectedGrant, follows: 2 })
  const empty = JSON.parse((await run(["access", "request", "--until-exit", "--no-wait"], status("granted", { grant, follows: 0 }))).out)
  assert.equal(empty.follows, 0)
  assert.match(empty.note, /follows nothing.*events subscribe --like/)
  const kernels = [
    { kernel_id: "k-local", name: "mac", reason: "local kernel covered by active access grant", status: "online" },
    { kernel_id: "k-rent", name: "gpu-box", reason: "owner's kernel covered by active access grant (no new approval needed)", via: "hosted", status: "online" },
  ]
  const covered = JSON.parse((await run(["access", "request", "--until-exit", "--no-wait"], status("granted", { grant, kernels }))).out)
  assert.deepEqual(covered, { ...expectedGrant, kernels })
})

test("access status asks the kernel about one holder identity and prints its state and reason", async () => {
  const granted = await run(["access", "status"], status("granted"))
  assert.deepEqual(granted.requests, [{ GetKernelAccessStatus: {} }])
  assert.equal(granted.out, '{"status":"granted"}')
  const kernels = [
    { kernel_id: "k-local", name: "mac", reason: "local kernel covered by active access grant", status: "online" },
    { kernel_id: "k-rent", name: "gpu-box", reason: "owner's kernel covered by active access grant (no new approval needed)", via: "hosted", status: "online" },
  ]
  const grantedWithKernels = JSON.parse((await run(["access", "status"], status("granted", { kernels }))).out)
  assert.deepEqual(grantedWithKernels, { status: "granted", kernels })
  const followsNothing = JSON.parse((await run(["access", "status"], status("granted", { follows: 0 }))).out)
  assert.deepEqual({ ...followsNothing, note: undefined }, { status: "granted", follows: 0, note: undefined })
  assert.match(followsNothing.note, /follows nothing.*events subscribe --like <grant id>/)
  assert.equal(JSON.parse((await run(["access", "status"], status("granted", { follows: 3 }))).out).note, undefined)
  const named = await run(["access", "status", "--holder-pid", "4243"], status("not_requested"))
  assert.deepEqual(named.requests, [{ GetKernelAccessStatus: { holder_pid: 4243 } }])
  assert.equal(named.out, '{"status":"not_requested"}')
  assert.equal(JSON.parse(named.out).kernels, undefined)
  const emptyKernels = await run(["access", "status"], status("not_requested", { kernels: [] }))
  assert.equal(emptyKernels.out, '{"status":"not_requested"}')
  const refused = await run(["access", "status"], status("ended", { reason: { code: "access_refused", message: "the user refused access" } }))
  assert.deepEqual(JSON.parse(refused.out), { status: "ended", reason: "access_refused", message: "the user refused access" })
  // A pid outside the caller's chain is the kernel's refusal, never the caller's own grant.
  const outside = await run(["access", "status", "--holder-pid", "99999999"], { error: { code: "kernel_access_not_covered", message: "not covered", retryable: false } })
  assert.equal(outside.out, "")
  assert.notEqual(outside.exit, 0)
})

test("access cover names one pid to the kernel and prints the grant id and the process it now covers", async () => {
  const process_ = { pid: 4242, start: 77, executable: "/usr/bin/shipper" }
  const kernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, { response: { KernelAccessCovered: { grant_id: "access-1", process: process_ } } }))
  const previous = { out: console.log, err: console.error, exit: process.exitCode }
  let out = ""
  console.log = (line: string) => { out += line }
  try {
    assert.equal(await runAccessCommand(["access", "cover", "--pid", "4242", "--socket", kernel.path]), true)
    assert.deepEqual(kernel.frames.map(frame => frame.request), [{ CoverKernelAccessProcess: { pid: 4242 } }])
    assert.deepEqual(JSON.parse(out), { grant_id: "access-1", process: process_ })
    for (const pid of ["0", "1", "-3", "x"]) {
      process.exitCode = undefined
      console.error = () => {}
      await runAccessCommand(["access", "cover", "--pid", pid, "--socket", kernel.path])
      assert.equal(process.exitCode, 2, `pid ${pid}`)
    }
    assert.equal(kernel.frames.length, 1)
  } finally {
    console.log = previous.out
    console.error = previous.err
    process.exitCode = previous.exit
    await kernel.close()
  }
})

test("access --help prints the usage and exits 0", async () => {
  const printed: string[] = []
  const log = console.log
  const previous = process.exitCode
  console.log = (line: string) => { printed.push(line) }
  try {
    process.exitCode = undefined
    assert.equal(await runAccessCommand(["access", "--help"]), true)
    assert.match(printed.join("\n"), /chariox access request/)
    assert.ok(!process.exitCode)
  } finally { console.log = log; process.exitCode = previous }
})

test("row 1461: access subcommands print subcommand help and exit 0 for --help", async () => {
  const previous = { log: console.log, err: process.stderr.write, exit: process.exitCode }
  const cases: Array<{ argv: string[]; match: RegExp }> = [
    { argv: ["access", "cover", "--help"], match: /Usage: chariox access cover .*--pid PID/ },
    { argv: ["access", "status", "--help"], match: /Usage: chariox access status .*--holder-pid/ },
    { argv: ["access", "request", "--help"], match: /Usage: chariox access request .*--reason/ },
    { argv: ["access", "reattach", "--help"], match: /Usage: chariox access reattach / },
    { argv: ["access", "list", "--help"], match: /Usage: chariox access list/ },
    { argv: ["access", "revoke", "--help"], match: /Usage: chariox access revoke <id\|--all>/ },
  ]
  try {
    for (const entry of cases) {
      const printed: string[] = []
      let stderr = ""
      process.exitCode = undefined
      console.log = (line: string) => { printed.push(line) }
      process.stderr.write = ((chunk: string) => { stderr += chunk; return true }) as typeof process.stderr.write
      assert.equal(await runAccessCommand(entry.argv), true, entry.argv.join(" "))
      assert.equal(process.exitCode, undefined, `${entry.argv.join(" ")} must not set failure exitCode (stderr: ${stderr})`)
      assert.equal(stderr, "", `${entry.argv.join(" ")} must not write usage error to stderr`)
      assert.match(printed.join("\n"), entry.match, entry.argv.join(" "))
    }
  } finally {
    console.log = previous.log
    process.stderr.write = previous.err
    process.exitCode = previous.exit
  }
})

test("an unknown access verb is a usage answer, not a crash", async () => {

  const previous = { err: process.stderr.write, exit: process.exitCode }
  let err = ""
  process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
  try {
    for (const verb of ["bogus", "constructor", "toString", "__proto__", "hasOwnProperty"]) {
      process.exitCode = undefined
      err = ""

      assert.equal(await runAccessCommand(["access", verb]), true)
      assert.equal(JSON.parse(err.trim().split("\n").pop()!).error.code, "usage", verb)
      assert.equal(process.exitCode, 2, verb)
    }
  } finally {
    process.stderr.write = previous.err
    process.exitCode = previous.exit
  }
})

test("access status and cover explain why PID 1 is refused and what PID to pass instead", async () => {
  const previous = { err: process.stderr.write, exit: process.exitCode }
  let err = ""
  process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
  try {
    const capture = async (argv: string[]) => {
      process.exitCode = undefined
      err = ""
      assert.equal(await runAccessCommand(argv), true)
      const parsed = JSON.parse(err.trim().split("\n").pop()!) as { error: { code: string; message: string } }
      return { exit: process.exitCode, error: parsed.error }
    }

    const pid1 = await capture(["access", "status", "--holder-pid", "1"])
    assert.equal(pid1.exit, 2)
    assert.equal(pid1.error.code, "usage")
    assert.equal(pid1.error.message, "PID 1 cannot hold kernel access. Pass the caller process PID (greater than 1).")
    assert.doesNotMatch(pid1.error.message, /positive integer/i)

    for (const bad of ["0", "-3", "abc", "1.5"]) {
      const invalid = await capture(["access", "status", "--holder-pid", bad])
      assert.equal(invalid.exit, 2, bad)
      assert.equal(invalid.error.code, "usage", bad)
      assert.equal(invalid.error.message, "Holder PID must be a whole number greater than 1. Pass the caller process PID.", bad)
    }

    const coverPid1 = await capture(["access", "cover", "--pid", "1"])
    assert.equal(coverPid1.exit, 2)
    assert.equal(coverPid1.error.code, "usage")
    assert.equal(coverPid1.error.message, "PID 1 cannot be covered by a kernel access grant. Pass the process PID to cover (greater than 1).")
    assert.doesNotMatch(coverPid1.error.message, /positive integer/i)

    const coverZero = await capture(["access", "cover", "--pid", "0"])
    assert.equal(coverZero.exit, 2)
    assert.equal(coverZero.error.code, "usage")
    assert.equal(coverZero.error.message, "Cover --pid must be a whole number greater than 1. Pass the process PID to cover.")
  } finally {
    process.stderr.write = previous.err
    process.exitCode = previous.exit
  }
})

test("C1030-3: access request --durable and access reattach send durable/reattach_only fields and fail fast when unapproved", async () => {
  assert.deepEqual(parseAccessRequest(["--durable", "--no-wait", "--reason", "Coordinator"]).request, {
    RequestKernelAccess: { term: "until_holder_exits", no_wait: true, durable: true, reason: "Coordinator" },
  })
  assert.throws(() => parseAccessRequest(["--durable", "--minutes", "30"]))
  assert.throws(() => parseAccessRequest(["--durable", "--until-exit"]))

  const grant = {
    grant_id: "access-9",
    owner_user_id: "local",
    holder_pid: 4242,
    holder_executable: "/usr/local/bin/runner",
    term: "until_holder_exits",
    durable_identity_id: "durable-1",
  }
  const expectedReattachedGrant = {
    grant_id: "access-9",
    owner_user_id: "local",
    holder_executable: "/usr/local/bin/runner",
    term: "until_holder_exits",
    durable_identity_id: "durable-1",
  }
  const reattached = await run(["access", "reattach", "--holder-pid", "4242"], status("granted", { grant }))
  assert.deepEqual(reattached.requests, [{
    RequestKernelAccess: { holder_pid: 4242, term: "until_holder_exits", no_wait: true, durable: true, reattach_only: true },
  }])
  assert.deepEqual(JSON.parse(reattached.out), expectedReattachedGrant)
  assert.equal(reattached.exit, undefined)

  const previousErr = process.stderr.write
  let stderr = ""
  process.stderr.write = ((chunk: string) => { stderr += chunk; return true }) as typeof process.stderr.write
  try {
    const denied = await run(["access", "reattach"], { error: { code: "kernel_access_not_covered", message: "not covered", retryable: false } })
    assert.equal(denied.out, "")
    assert.equal(denied.exit, 3)
    assert.equal(JSON.parse(stderr.trim().split("\n").pop()!).error.code, "kernel_access_not_covered")
  } finally {
    process.stderr.write = previousErr
  }
})

test("access cover --job covers a scheduled job and CHARIOX_ACCESS_JOB_FILE sends it over ws+unix only", async () => {
  const job = { job_id: "job-01", name: "release-idle-boats", file: "/tmp/private/access-jobs/job-01.access" }
  const kernel = await startFakeKernel((socket, frame) => {
    if ("CoverKernelAccessJob" in frame.request) {
      replyWith(socket, frame, { response: { KernelAccessJobCovered: { grant_id: "access-1", job } } })
    } else {
      replyWith(socket, frame, status("granted"))
    }
  })
  const previous = { out: console.log, err: process.stderr.write, exit: process.exitCode, env: process.env.CHARIOX_ACCESS_JOB_FILE }
  let out = ""
  let err = ""
  console.log = (line: string) => { out += line }
  process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
  const dir = mkdtempSync(join(tmpdir(), "chx-job-file-"))
  try {
    assert.equal(await runAccessCommand(["access", "cover", "--job", "release-idle-boats", "--socket", kernel.path]), true)
    assert.deepEqual(kernel.frames.map(frame => frame.request), [{ CoverKernelAccessJob: { name: "release-idle-boats" } }])
    assert.deepEqual(JSON.parse(out), { grant_id: "access-1", job })

    // Mutual exclusion & required flag
    for (const bad of [["access", "cover"], ["access", "cover", "--pid", "4242", "--job", "boats"], ["access", "cover", "--job", "   "]]) {
      process.exitCode = undefined
      err = ""
      await runAccessCommand(bad)
      assert.equal(process.exitCode, 2, bad.join(" "))
      assert.equal(JSON.parse(err.trim().split("\n").pop()!).error.code, "usage", bad.join(" "))
    }

    // CHARIOX_ACCESS_JOB_FILE attaches x-chariox-access-job over Unix socket
    const goodFile = join(dir, "job-01.access")
    writeFileSync(goodFile, "deadbeef01234567\n", { mode: 0o600 })
    chmodSync(goodFile, 0o600)
    process.env.CHARIOX_ACCESS_JOB_FILE = goodFile
    process.exitCode = undefined
    out = ""
    await runAccessCommand(["access", "status", "--socket", kernel.path])
    assert.equal(process.exitCode, undefined)
    assert.equal(kernel.headers.at(-1)?.["x-chariox-access-job"], "deadbeef01234567")

    // Missing file (e.g. unlinked after grant revoke) fails with kernel_access_ended
    process.env.CHARIOX_ACCESS_JOB_FILE = join(dir, "unlinked.access")
    process.exitCode = undefined
    err = ""
    await runAccessCommand(["access", "status", "--socket", kernel.path])
    assert.notEqual(process.exitCode, 0)
    assert.equal(JSON.parse(err.trim().split("\n").pop()!).error.code, "kernel_access_ended")

    // Mode-0644 file is refused before connecting
    const looseFile = join(dir, "loose.access")
    writeFileSync(looseFile, "deadbeef01234567\n", { mode: 0o644 })
    chmodSync(looseFile, 0o644)
    process.env.CHARIOX_ACCESS_JOB_FILE = looseFile
    process.exitCode = undefined
    err = ""
    await runAccessCommand(["access", "status", "--socket", kernel.path])
    assert.notEqual(process.exitCode, 0)
    assert.equal(JSON.parse(err.trim().split("\n").pop()!).error.code, "kernel_access_not_covered")

    // accessJobToken is forbidden on non-unix endpoints
    assert.throws(() => new LocalIpcClient("ws://127.0.0.1:43118", { accessJobToken: "deadbeef" }), /local Unix kernel access/i)
  } finally {
    if (previous.env === undefined) delete process.env.CHARIOX_ACCESS_JOB_FILE
    else process.env.CHARIOX_ACCESS_JOB_FILE = previous.env
    console.log = previous.out
    process.stderr.write = previous.err
    process.exitCode = previous.exit
    rmSync(dir, { recursive: true, force: true })
    await kernel.close()
  }
})

test("row 771: access status with CHARIOX_AGENT_CLI_TOKEN stays on Unix grant socket and names grant path on unconfirmed refusal", async () => {
  const tcpServer = await import("node:net").then(({ createServer }) => new Promise<{ port: number; connections: number; close: () => Promise<void> }>((resolve) => {
    let connections = 0
    const server = createServer((socket) => { connections += 1; socket.destroy() })
    server.listen(0, "127.0.0.1", () => {
      const address = server.address() as { port: number }
      resolve({
        port: address.port,
        get connections() { return connections },
        close: () => new Promise<void>(done => server.close(() => done())),
      })
    })
  }))
  const unixKernel = await startFakeKernel((socket, frame) => replyWith(socket, frame, {
    error: { code: "kernel_access_unconfirmed", message: "The kernel could not confirm this process or its host ancestry.", retryable: false },
  }))
  const envNames = ["CHARIOX_KERNEL_URL", "CHARIOX_AGENT_CLI_TOKEN", "CHARIOX_KERNEL_STATE_CONFINED"] as const
  const prevEnv = envNames.map(name => process.env[name])
  const prevWrite = process.stderr.write
  const prevExit = process.exitCode
  let err = ""
  process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
  try {
    process.env.CHARIOX_KERNEL_URL = `ws://127.0.0.1:${tcpServer.port}/kernel`
    process.env.CHARIOX_AGENT_CLI_TOKEN = "agent-token-present"
    delete process.env.CHARIOX_KERNEL_STATE_CONFINED
    process.exitCode = undefined
    await runAccessCommand(["access", "status", "--socket", unixKernel.path])
    const parsed = JSON.parse(err.trim().split("\n").pop()!) as { error: { code: string; message: string } }
    assert.equal(parsed.error.code, "kernel_access_unconfirmed")
    assert.match(parsed.error.message, /Unix grant socket/)
    assert.doesNotMatch(parsed.error.message, /without that agent's credential/i)
    assert.equal(tcpServer.connections, 0, "grant-only access status must never use bearer TCP")
    assert.deepEqual(unixKernel.frames.map(frame => frame.request), [{ GetKernelAccessStatus: {} }])
    assert.equal(process.exitCode, 5)
  } finally {
    process.stderr.write = prevWrite
    process.exitCode = prevExit
    envNames.forEach((name, idx) => { if (prevEnv[idx] === undefined) delete process.env[name]; else process.env[name] = prevEnv[idx] })
    await unixKernel.close()
    await tcpServer.close()
  }
})

test("row 1352: access request --no-wait fails cleanly instead of exiting 6 when kernel returns ended or holder_unavailable", async () => {
  const previousErr = process.stderr.write
  let stderr = ""
  process.stderr.write = ((chunk: string) => { stderr += chunk; return true }) as typeof process.stderr.write
  try {
    const ended = await run(
      ["access", "request", "--durable", "--no-wait"],
      status("ended", { reason: { code: "kernel_access_ended", message: "Access ended when its program exited." } }),
    )
    assert.equal(ended.out, "")
    assert.equal(ended.exit, 3)
    const endedErr = JSON.parse(stderr.trim().split("\n").pop()!) as { error: { code: string; message: string } }
    assert.equal(endedErr.error.code, "kernel_access_ended")
    assert.match(endedErr.error.message, /program exited/)

    stderr = ""
    const unavailable = await run(
      ["access", "request", "--durable", "--no-wait"],
      { error: { code: "kernel_access_holder_unavailable", message: "pass --holder-pid", retryable: false } },
    )
    assert.equal(unavailable.out, "")
    assert.equal(unavailable.exit, 3)
    const unavailableErr = JSON.parse(stderr.trim().split("\n").pop()!) as { error: { code: string; message: string } }
    assert.equal(unavailableErr.error.code, "kernel_access_holder_unavailable")
    assert.match(unavailableErr.error.message, /--holder-pid/)
  } finally {
    process.stderr.write = previousErr
  }
})

test("access request --no-wait and access status warn that agent exit withdraws a pending request and refuse self-bound --no-wait", async () => {
  const pendingReq = await run(["access", "request", "--until-exit", "--no-wait"], status("pending"))
  assert.equal(pendingReq.exit, 6)
  const pendingReqJson = JSON.parse(pendingReq.out) as { status: string; note: string }
  assert.equal(pendingReqJson.status, "pending")
  assert.match(pendingReqJson.note, /running agent session.*withdrawn.*chariox access status/)

  const pendingStatus = await run(["access", "status"], status("pending", {
    reason: { code: "kernel_access_pending", message: "Waiting for the owner. This request expires at 2026-12-21T10:00Z." },
  }))
  assert.equal(pendingStatus.exit, undefined)
  const pendingStatusJson = JSON.parse(pendingStatus.out) as { status: string; note: string; reason: string }
  assert.equal(pendingStatusJson.status, "pending")
  assert.equal(pendingStatusJson.reason, "kernel_access_pending")
  assert.match(pendingStatusJson.note, /running agent session.*withdrawn/)

  const previousErr = process.stderr.write
  let stderr = ""
  process.stderr.write = ((chunk: string) => { stderr += chunk; return true }) as typeof process.stderr.write
  try {
    const selfBound = await run(
      ["access", "request", "--until-exit", "--no-wait"],
      status("pending", { holder_pid: process.pid, holder_executable: process.execPath }),
    )
    assert.equal(selfBound.out, "")
    assert.equal(selfBound.exit, 3)
    const selfErr = JSON.parse(stderr.trim().split("\n").pop()!) as { error: { code: string; message: string } }
    assert.equal(selfErr.error.code, "kernel_access_holder_unavailable")
    assert.match(selfErr.error.message, /withdrawn/i)

    // In a nested PID namespace, a different host harness may share this numeric PID.
    const samePidDifferentExecutable = await run(
      ["access", "request", "--until-exit", "--no-wait"],
      status("pending", { holder_pid: process.pid, holder_executable: "/usr/bin/codex" }),
    )
    assert.equal(samePidDifferentExecutable.exit, 6)
    const nsPending = JSON.parse(samePidDifferentExecutable.out) as { status: string; note: string }
    assert.equal(nsPending.status, "pending")
    assert.equal(Object.hasOwn(nsPending, "holder_pid"), false)
    assert.match(nsPending.note, /withdrawn/)

    stderr = ""
    const withdrawnNoReason = await run(
      ["access", "request", "--until-exit", "--no-wait"],
      status("ended"),
    )
    assert.equal(withdrawnNoReason.out, "")
    assert.equal(withdrawnNoReason.exit, 3)
    const withdrawnErr = JSON.parse(stderr.trim().split("\n").pop()!) as { error: { code: string; message: string } }
    assert.equal(withdrawnErr.error.code, "kernel_access_ended")
    assert.match(withdrawnErr.error.message, /withdrawn before the owner could approve/)
  } finally {
    process.stderr.write = previousErr
  }
})

test("Row 3000: access request, status and reattach never emit holder_pid in stdout or notes", async () => {
  const grant = {
    grant_id: "access-3000",
    owner_user_id: "local",
    holder_pid: 98765,
    holder_executable: "/usr/bin/codex",
    term: "until_holder_exits",
  }
  const cases = [
    await run(["access", "request", "--until-exit", "--no-wait"], status("pending", { holder_pid: 98765 })),
    await run(["access", "request", "--until-exit", "--no-wait"], status("granted", { holder_pid: 98765, grant })),
    await run(["access", "request", "--until-exit"], { response: { KernelAccessGranted: { grant } } }),
    await run(["access", "status"], status("pending", { holder_pid: 98765 })),
    await run(["access", "status"], status("granted", { holder_pid: 98765 })),
    await run(["access", "status"], status("ended", { holder_pid: 98765 })),
    await run(["access", "reattach"], status("granted", { holder_pid: 98765, grant })),
  ]
  for (const result of cases) {
    const parsed = JSON.parse(result.out) as Record<string, unknown>
    assert.equal(Object.hasOwn(parsed, "holder_pid"), false, `stdout must not include holder_pid: ${result.out}`)
    assert.doesNotMatch(result.out, /holder_pid|\b98765\b/, `stdout must not expose the agent's own PID: ${result.out}`)
  }
})
