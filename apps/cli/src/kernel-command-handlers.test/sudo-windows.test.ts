import type { KernelSudoTurn } from "@chariox/kernel-client/kernel-types"
import { parseSlashCommand } from "../commands.js"
import { sudoWindowLine } from "../sudo-window-line.js"
import { assert, handleKernelSlashCommand, makeSession, test } from "../kernel-command-handlers.test-support.js"

const window = (id: string, agent = "agent-1"): KernelSudoTurn => ({
  entry_id: id, session_id: "session-1", agent_id: agent, owner_user_id: "local", terminal_id: "t",
  prompt_id: "p", provider_run_id: "r", task_id: id, duration_minutes: 60,
  expires_at_ms: Date.parse("2026-10-07T14:05:00Z"), revision: 3, warning_sent: false,
})

test("MP-08/MP-10/MP-11 A04 /sudo window controls parse; any other /sudo text stays a prompt", () => {
  assert.deepEqual(parseSlashCommand("/sudo extend"), { kind: "kernel", raw: "/sudo extend", args: ["sudo", "extend"] })
  assert.deepEqual(parseSlashCommand("/sudo revoke sudo:00ff"), { kind: "kernel", raw: "/sudo revoke sudo:00ff", args: ["sudo", "revoke", "sudo:00ff"] })
  assert.deepEqual(parseSlashCommand("/sudo status"), { kind: "kernel", raw: "/sudo status", args: ["sudo", "status"] })
  for (const prompt of ["/sudo extend the database schema", "/sudo deploy", "/sudo status of prod please"]) {
    assert.equal(parseSlashCommand(prompt), null, prompt)
  }
})

test("MP-08/MP-10/MP-11 A04 the status line reads the kernel deadline, not a client countdown", () => {
  const previous = process.env.TZ
  try {
    process.env.TZ = "Asia/Tokyo"
    const now = Date.parse("2026-10-07T12:30:00Z")
    assert.equal(sudoWindowLine(window("sudo:01"), now, "builder"), "sudo · builder · 1h 35m left (until 23:05) · sudo:01")
    assert.match(sudoWindowLine({ ...window("sudo:01"), warning_sent: true }, Date.parse("2026-10-07T13:58:00Z")), /7m left .* expiring soon/)
  } finally {
    if (previous === undefined) delete process.env.TZ
    else process.env.TZ = previous
  }
})

test("MP-08/MP-10/MP-11 A04 /sudo extend and revoke target the named or only live window", async () => {
  const calls: string[] = []
  const flashes: string[] = []
  const notices: string[] = []
  let windows = [window("sudo:01")]
  const deps = {
    isAttached: () => true,
    sessionState: () => makeSession(),
    appendNotice: (message: string) => { notices.push(message) },
    flashFooter: (message: string) => { flashes.push(message) },
    transitionToNoSession: () => {},
    sudoWindows: () => windows,
    revokeKernelAccessGrant: async (id: string | null) => { calls.push(`revoke ${id}`); return 1 },
    extendKernelSudo: async (id: string, revision: number) => { calls.push(`extend ${id}@${revision}`); return { ...window(id), revision: revision + 1 } },
  }
  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/sudo extend", args: ["sudo", "extend"] })
  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/sudo status", args: ["sudo", "status"] })
  windows = [window("sudo:01"), window("sudo:02", "agent-2")]
  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/sudo revoke", args: ["sudo", "revoke"] })
  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/sudo revoke sudo:02", args: ["sudo", "revoke", "sudo:02"] })
  assert.deepEqual(calls, ["extend sudo:01@3", "revoke sudo:02"])
  assert.match(flashes.join("\n"), /several sudo windows are live/)
  assert.match(notices.join("\n"), /sudo:01 extended/)
  assert.match(notices.join("\n"), /sudo · agent-1 · .* left/)
})

test("EA2-01 /kernel access list says when a grant ends: a time, or when its agent exits", async () => {
  const notices: string[] = []
  const grant = { grant_id: "access-1", owner_user_id: "local", holder_pid: 42, holder_executable: "/opt/codex" }
  const deps = {
    isAttached: () => true,
    sessionState: () => makeSession(),
    appendNotice: (message: string) => { notices.push(message) },
    flashFooter: () => {},
    transitionToNoSession: () => {},
    listKernelAccessGrants: async () => ({ grants: [
      { ...grant, term: { minutes: 480 } as const, expires_at_ms: Date.parse("2026-10-20T20:00:00Z") },
      { ...grant, grant_id: "access-2", term: "until_holder_exits" as const },
    ] }),
  }
  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/kernel access list", args: ["access", "list"] })
  assert.match(notices[0]!, /access-1: .*expires 2026-10-20T20:00:00.000Z/)
  assert.match(notices[0]!, /access-2: .*until the agent exits/)
})

test("EA2-77 /kernel access list shows the background processes a grant covers", async () => {
  const notices: string[] = []
  const grant = { grant_id: "access-1", owner_user_id: "local", holder_pid: 42, holder_executable: "/opt/codex", term: "until_holder_exits" as const }
  const deps = {
    isAttached: () => true,
    sessionState: () => makeSession(),
    appendNotice: (message: string) => { notices.push(message) },
    flashFooter: () => {},
    transitionToNoSession: () => {},
    listKernelAccessGrants: async () => ({ grants: [
      { ...grant, covered: [{ pid: 77, start: 9, executable: "/usr/bin/shipper" }] },
      { ...grant, grant_id: "access-2" },
    ] }),
  }
  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/kernel access list", args: ["access", "list"] })
  assert.match(notices[0]!, /access-1: .*until the agent exits, covering "\/usr\/bin\/shipper" \(pid 77\)/)
  assert.doesNotMatch(notices[0]!, /access-2: .*covering/)
})

test("550 /kernel access list names the owner's own terminal shell and says it lasts until that shell exits", async () => {
  const notices: string[] = []
  const deps = {
    isAttached: () => true,
    sessionState: () => makeSession(),
    appendNotice: (message: string) => { notices.push(message) },
    flashFooter: () => {},
    transitionToNoSession: () => {},
    listKernelAccessGrants: async () => ({ grants: [
      { grant_id: "shell-00ff", owner_user_id: "local", holder_pid: 51, holder_executable: "/usr/bin/bash", term: "until_holder_exits" as const },
      { grant_id: "access-2", owner_user_id: "local", holder_pid: 42, holder_executable: "/opt/codex", term: "until_holder_exits" as const },
    ] }),
  }
  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/kernel access list", args: ["access", "list"] })
  assert.match(notices[0]!, /shell-00ff: your own terminal shell "\/usr\/bin\/bash" \(pid 51\), local kernel, until that shell exits/)
  assert.match(notices[0]!, /access-2: "\/opt\/codex" \(pid 42\), local kernel, until the agent exits/)
})

test("2776 /kernel access list names an agent that was accepted on another machine and how to take it back", async () => {
  const notices: string[] = []
  const deps = {
    isAttached: () => true,
    sessionState: () => makeSession(),
    appendNotice: (message: string) => { notices.push(message) },
    flashFooter: () => {},
    transitionToNoSession: () => {},
    listKernelAccessGrants: async () => ({ grants: [
      { grant_id: "laptop:access-1", owner_user_id: "local", holder_pid: 0, holder_executable: "codex on laptop", term: "until_holder_exits" as const },
    ] }),
  }
  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/kernel access list", args: ["access", "list"] })
  assert.equal(notices[0], 'laptop:access-1: "codex on laptop", accepted on another machine. Revoke: /kernel access revoke laptop:access-1')
})

test("C1030-3 /kernel access list shows durable grants and durable re-attach identities even without live grants", async () => {
  const notices: string[] = []
  const footers: string[] = []
  const deps = {
    isAttached: () => true,
    sessionState: () => makeSession(),
    appendNotice: (message: string) => { notices.push(message) },
    flashFooter: (message: string) => { footers.push(message) },
    transitionToNoSession: () => {},
    listKernelAccessGrants: async () => ({
      grants: [
        { grant_id: "access-9", owner_user_id: "local", holder_pid: 99, holder_executable: "/usr/local/bin/runner", term: "until_holder_exits" as const, durable_identity_id: "durable-1" },
      ],
      durable_identities: [
        { identity_id: "durable-1", owner_user_id: "local", holder_executable: "/usr/local/bin/runner", approved_at_ms: Date.parse("2026-12-12T04:00:00Z") },
      ],
    }),
  }
  await handleKernelSlashCommand(deps, { kind: "kernel", raw: "/kernel access list", args: ["access", "list"] })
  assert.match(notices[0]!, /access-9: .*durable \(durable-1\), until revoked/)
  assert.match(notices[0]!, /durable-1: durable re-attach for "\/usr\/local\/bin\/runner".*Revoke: \/kernel access revoke durable-1/)
  assert.match(footers[0]!, /1 external grants, 1 durable identities, 0 sudo windows/)
})
