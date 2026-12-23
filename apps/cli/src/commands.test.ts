import test from "node:test"
import assert from "node:assert/strict"

import {
  executeSlashCommand,
  parseSlashCommand,
  sharedShellCommandForSlashCommand,
  shouldClearCommandCenterForSlashCommand,
  TRIGGER_USAGE,
} from "./commands.js"

test("parseSlashCommand parses session commands with action and value", () => {
  assert.deepEqual(parseSlashCommand("/session attach abc123"), {
    kind: "session",
    raw: "/session attach abc123",
    action: "attach",
    args: ["abc123"],
    value: "abc123",
  })
})

test("parseSlashCommand parses Room environment commands", () => {
  assert.deepEqual(parseSlashCommand("/room status"), {
    kind: "room",
    raw: "/room status",
    args: ["status"],
  })
})

test("parseSlashCommand preserves raw attachment command input", () => {
  assert.deepEqual(parseSlashCommand('/attach "foo bar.txt"'), {
    kind: "attachment",
    raw: '/attach "foo bar.txt"',
  })
})

test("parseSlashCommand parses workflow commands and args", () => {
  assert.deepEqual(parseSlashCommand("/workflow new review-flow"), {
    kind: "workflow",
    raw: "/workflow new review-flow",
    args: ["new", "review-flow"],
  })
  assert.deepEqual(parseSlashCommand("/loop Build a Kanban app"), {
    kind: "loop",
    raw: "/loop Build a Kanban app",
    prompt: "Build a Kanban app",
  })
  assert.deepEqual(parseSlashCommand("/goal Build a Kanban app"), {
    kind: "goal",
    raw: "/goal Build a Kanban app",
    prompt: "Build a Kanban app",
  })
  assert.deepEqual(parseSlashCommand("/loop"), {
    kind: "loop",
    raw: "/loop",
    prompt: "",
  })
  assert.deepEqual(parseSlashCommand("/goal"), {
    kind: "goal",
    raw: "/goal",
    prompt: "",
  })
})

test("parseSlashCommand parses the kernel notification center namespace", () => {
  assert.deepEqual(parseSlashCommand("/notifications connection remove connection-1 --confirm"), {
    kind: "notifications",
    raw: "/notifications connection remove connection-1 --confirm",
    args: ["connection", "remove", "connection-1", "--confirm"],
  })
  assert.equal(shouldClearCommandCenterForSlashCommand(
    parseSlashCommand("/notifications")!,
  ), true)
})

test("App slash commands retain raw input and decode shell arguments in the TUI", () => {
  const input = "/app list --after install-1 --limit 10"
  const parsed = parseSlashCommand(input)!
  assert.deepEqual(parsed, { kind: "app", raw: input, args: ["list", "--after", "install-1", "--limit", "10"] })
  assert.equal(shouldClearCommandCenterForSlashCommand(parsed), true)
  assert.deepEqual(parseSlashCommand("/app\tstatus install-1")?.kind, "app")
  assert.equal(parseSlashCommand("/application list"), null)
  assert.equal(sharedShellCommandForSlashCommand("/application list"), null)
  const inboxTest = '/app inbox test todo mail occ-1 {"step":"request","n":1}'
  assert.deepEqual(parseSlashCommand(inboxTest), {
    kind: "app",
    raw: inboxTest,
    args: ["inbox", "test", "todo", "mail", "occ-1", "{step:request,n:1}"],
  })
  for (const command of [
    input,
    "/app",
    inboxTest,
    "/app inbox test todo mail occ-1 '{\"step\":\"spend\"}'",
    '/app install "local App.cxapp"',
    '/app update install-1 "local App.cxapp"',
    "/app operation",
    "/app cancel",
    '/app dev "./my app"',
    "/app dev stop",
    '/app publisher enroll "publisher.json"',
    "/app publisher status",
    "/app publisher cancel review-1",
    '/app file grant file-pick-1 "notes.md"',
    '/app file save file-export-1 "plan.md"',
    "/app file revoke install-1",
  ]) {
    assert.equal(sharedShellCommandForSlashCommand(command), null, command)
  }
})

test("parseSlashCommand parses prompt settings reset namespace", () => {
  assert.deepEqual(parseSlashCommand("/settings prompts reset workflow/turn --confirm"), {
    kind: "settings",
    raw: "/settings prompts reset workflow/turn --confirm",
    args: ["prompts", "reset", "workflow/turn", "--confirm"],
  })
})

test("prompt settings slash commands use the shared kernel shell path", () => {
  assert.equal(
    sharedShellCommandForSlashCommand("/settings prompts reset workflow/turn --confirm"),
    "settings prompts reset workflow/turn --confirm",
  )
})

test("/trigger resend requires exactly one prompt id", () => {
  assert.deepEqual(parseSlashCommand("/trigger resend prompt-1"), {
    kind: "trigger", raw: "/trigger resend prompt-1",
    action: { type: "resend", promptId: "prompt-1" }, error: null,
  })
  for (const raw of ["/trigger resend", "/trigger resend prompt-1 extra"]) {
    const command = parseSlashCommand(raw)
    assert.equal(command?.kind, "trigger")
    assert.ok(command?.kind === "trigger" && command.error)
  }
})

test("parseSlashCommand parses /trigger and its /wait aliases", () => {
  const create = (repeat: "once" | "every", minutes: number, busyPolicy: "queue" | "steer", prompt: string) =>
    ({ type: "create", repeat, minutes, busyPolicy, prompt })
  assert.deepEqual(parseSlashCommand("/wait-in 0.05 Check once"), {
    kind: "trigger",
    raw: "/wait-in 0.05 Check once",
    action: create("once", 0.05, "queue", "Check once"),
    error: null,
  })
  assert.deepEqual(parseSlashCommand("/wait-every 5 --steer Check")?.kind === "trigger"
    && (parseSlashCommand("/wait-every 5 --steer Check") as { action: unknown }).action,
  create("every", 5, "queue", "--steer Check"), "the /wait aliases always queue")
  assert.deepEqual(parseSlashCommand("/trigger every 10 --steer Check the build"), {
    kind: "trigger",
    raw: "/trigger every 10 --steer Check the build",
    action: create("every", 10, "steer", "Check the build"),
    error: null,
  })
  assert.deepEqual((parseSlashCommand("/trigger in 2 --queue Ping") as { action: unknown }).action, create("once", 2, "queue", "Ping"))
  assert.deepEqual((parseSlashCommand("/trigger") as { action: unknown }).action, { type: "list" })
  assert.deepEqual((parseSlashCommand("/trigger list") as { action: unknown }).action, { type: "list" })
  assert.deepEqual((parseSlashCommand("/trigger steer trigger-1") as { action: unknown }).action, { type: "update", triggerId: "trigger-1", change: "steer" })
  assert.deepEqual((parseSlashCommand("/trigger off trigger-1") as { action: unknown }).action, { type: "update", triggerId: "trigger-1", change: "off" })
  assert.deepEqual((parseSlashCommand("/trigger remove trigger-1") as { action: unknown }).action, { type: "remove", triggerId: "trigger-1" })
  assert.deepEqual(parseSlashCommand("/wait-every 5"), {
    kind: "trigger",
    raw: "/wait-every 5",
    action: null,
    error: "usage: /wait-every <minutes> <prompt>",
  })
  assert.deepEqual(parseSlashCommand("/trigger every later"), {
    kind: "trigger",
    raw: "/trigger every later",
    action: null,
    error: "usage: /trigger every <minutes> [--steer|--queue] <prompt>",
  })
  assert.equal((parseSlashCommand("/trigger remove") as { error: string }).error, TRIGGER_USAGE)
})

test("parseSlashCommand parses workspace link commands and args", () => {
  assert.deepEqual(parseSlashCommand("/workspace link attach shared"), {
    kind: "workspace",
    raw: "/workspace link attach shared",
    args: ["link", "attach", "shared"],
  })
})

test("parseSlashCommand parses worktree commands and args", () => {
  assert.deepEqual(parseSlashCommand("/worktree create feature/web-cli"), {
    kind: "worktree",
    raw: "/worktree create feature/web-cli",
    args: ["create", "feature/web-cli"],
  })
})

test("parseSlashCommand parses cloud commands and args", () => {
  assert.deepEqual(parseSlashCommand("/cloud invite accept token-1"), {
    kind: "cloud",
    raw: "/cloud invite accept token-1",
    args: ["invite", "accept", "token-1"],
  })
})

test("parseSlashCommand parses focused-agent mode and permission selections", () => {
  assert.deepEqual(parseSlashCommand("/mode plan"), {
    kind: "mode",
    raw: "/mode plan",
    value: "plan",
  })
  assert.deepEqual(parseSlashCommand("/permissions required"), {
    kind: "permissions",
    raw: "/permissions required",
    value: "required",
  })
})

test("parseSlashCommand parses collab commands and args", () => {
  assert.deepEqual(parseSlashCommand("/collab invite create"), {
    kind: "collab",
    raw: "/collab invite create",
    args: ["invite", "create"],
  })
})

test("sharedShellCommandForSlashCommand routes catalog-only kernel commands through the shared executor", () => {
  assert.equal(sharedShellCommandForSlashCommand("/collab invites"), "session invites")
  assert.equal(sharedShellCommandForSlashCommand("/workflow schedule preview --every 5m"), "workflow schedule preview --every 5m")
  assert.equal(sharedShellCommandForSlashCommand("/workflow code package export demo --out demo.json"), "workflow code package export demo --out demo.json")
  assert.equal(sharedShellCommandForSlashCommand("/workflow trigger show publication-1"), "workflow trigger show publication-1")
  assert.equal(sharedShellCommandForSlashCommand("/workflow registry list"), "workflow registry list")
  assert.equal(sharedShellCommandForSlashCommand("/workflow load demo"), "workflow load demo")
  assert.equal(
    sharedShellCommandForSlashCommand('/workflow run demo --endpoint entry --prompt "Run it"'),
    'workflow run demo --endpoint entry --prompt "Run it"',
  )
  assert.equal(
    sharedShellCommandForSlashCommand('/workflow run demo --prompt "Run it"'),
    'workflow run demo --prompt "Run it"',
  )
  assert.equal(sharedShellCommandForSlashCommand("/workflow run workflow-1 entry Run it"), null)
  assert.equal(sharedShellCommandForSlashCommand("/workflow schedule list"), null)
})

test("parseSlashCommand parses undo and fork commands with optional refs", () => {
  assert.deepEqual(parseSlashCommand("/undo"), {
    kind: "undo",
    raw: "/undo",
    args: [],
  })
  assert.deepEqual(parseSlashCommand("/undo agent-1"), {
    kind: "undo",
    raw: "/undo agent-1",
    args: ["agent-1"],
  })
  assert.deepEqual(parseSlashCommand("/fork qa"), {
    kind: "fork",
    raw: "/fork qa",
    args: ["qa"],
  })
  assert.deepEqual(parseSlashCommand("/agent fork qa"), {
    kind: "agent",
    raw: "/agent fork qa",
    args: ["fork", "qa"],
  })
})

test("shouldClearCommandCenterForSlashCommand only clears selector-backed commands", () => {
  assert.equal(shouldClearCommandCenterForSlashCommand(parseSlashCommand("/continue")!), true)
  assert.equal(shouldClearCommandCenterForSlashCommand(parseSlashCommand("/model openai/gpt-5")!), true)
  assert.equal(shouldClearCommandCenterForSlashCommand(parseSlashCommand("/undo")!), true)
  assert.equal(shouldClearCommandCenterForSlashCommand(parseSlashCommand("/fork agent-1")!), true)
  assert.equal(shouldClearCommandCenterForSlashCommand(parseSlashCommand("/loop Build a Kanban app")!), true)
  assert.equal(shouldClearCommandCenterForSlashCommand(parseSlashCommand("/goal Build a Kanban app")!), true)
  assert.equal(shouldClearCommandCenterForSlashCommand(parseSlashCommand("/wait-in 5 Check")!), true)
  assert.equal(shouldClearCommandCenterForSlashCommand(parseSlashCommand("/session list")!), false)
  assert.equal(shouldClearCommandCenterForSlashCommand(parseSlashCommand("/stop")!), false)
})

test("executeSlashCommand dispatches /wait-every as a schedule trigger", async () => {
  const calls: string[] = []
  const command = await executeSlashCommand("/wait-every 5 Check repeatedly", {
    onExit: () => undefined,
    onWaiting: () => undefined,
    onApprovals: () => undefined,
    onStop: () => undefined,
    onAttachment: () => undefined,
    onSession: () => undefined,
    onProvider: () => undefined,
    onModel: () => undefined,
    onVariant: () => undefined,
    onMode: () => undefined,
    onPermissions: () => undefined,
    onView: () => undefined,
    onUndo: () => undefined,
    onFork: () => undefined,
    onAgent: () => undefined,
    onKernel: () => undefined,
    onMachine: () => undefined,
    onSlice: () => undefined,
    onRoom: () => undefined,
    onRelay: () => undefined,
    onCloud: () => undefined,
    onCollab: () => undefined,
    onConfig: () => undefined,
    onWorkspace: () => undefined,
    onWorktree: () => undefined,
    onWorkflow: () => undefined,
    onLoop: () => undefined,
    onGoal: () => undefined,
    onTrigger: (command) => calls.push(`trigger:${JSON.stringify(command.action)}`),
    onMcp: () => undefined,
    onSkill: () => undefined,
    onEnv: () => undefined,
    onScript: () => undefined,
    onCredential: () => undefined,
    onConnector: () => undefined,
    onExtension: () => undefined,
  })

  assert.deepEqual(calls, [`trigger:${JSON.stringify({ type: "create", repeat: "every", minutes: 5, busyPolicy: "queue", prompt: "Check repeatedly" })}`])
  assert.equal(command?.kind, "trigger")
})

test("executeSlashCommand dispatches to the matching handlers", async () => {
  const calls: string[] = []
  const handlers = {
    onExit: () => calls.push("exit"),
    onWaiting: () => calls.push("waiting"),
    onApprovals: () => calls.push("approvals"),
    onStop: () => calls.push("stop"),
    onAttachment: () => calls.push("attachment"),
    onSession: () => calls.push("session"),
    onProvider: () => calls.push("provider"),
    onModel: () => calls.push("model"),
    onVariant: () => calls.push("variant"),
    onMode: () => calls.push("mode"),
    onPermissions: () => calls.push("permissions"),
    onView: () => calls.push("view"),
    onUndo: () => calls.push("undo"),
    onFork: () => calls.push("fork"),
    onAgent: () => calls.push("agent"),
    onKernel: () => calls.push("kernel"),
    onMachine: () => calls.push("machine"),
    onSlice: () => calls.push("slice"),
    onRoom: (room: { args: string[] }) => calls.push(`room:${room.args.join(" ")}`),
    onRelay: () => calls.push("relay"),
    onCloud: () => calls.push("cloud"),
    onCollab: () => calls.push("collab"),
    onConfig: () => calls.push("config"),
    onWorkspace: () => calls.push("workspace"),
    onWorktree: () => calls.push("worktree"),
    onWorkflow: () => calls.push("workflow"),
    onLoop: () => calls.push("loop"),
    onGoal: () => calls.push("goal"),
    onMcp: () => calls.push("mcp"),
    onSkill: () => calls.push("skill"),
    onEnv: () => calls.push("env"),
    onScript: () => calls.push("script"),
    onCredential: () => calls.push("credential"),
    onConnector: () => calls.push("connector"),
    onExtension: () => calls.push("extension"),
  }
  const command = await executeSlashCommand("/view split", handlers)
  const roomCommand = await executeSlashCommand("/room status", handlers)

  assert.deepEqual(calls, ["view", "room:status"])
  assert.deepEqual(command, {
    kind: "view",
    raw: "/view split",
    value: "split",
  })
  assert.deepEqual(roomCommand, {
    kind: "room",
    raw: "/room status",
    args: ["status"],
  })
})

test("executeSlashCommand returns null for non-command input", async () => {
  const command = await executeSlashCommand("hello", {
    onExit: () => undefined,
    onWaiting: () => undefined,
    onApprovals: () => undefined,
    onStop: () => undefined,
    onAttachment: () => undefined,
    onSession: () => undefined,
    onProvider: () => undefined,
    onModel: () => undefined,
    onVariant: () => undefined,
    onMode: () => undefined,
    onPermissions: () => undefined,
    onView: () => undefined,
    onUndo: () => undefined,
    onFork: () => undefined,
    onAgent: () => undefined,
    onKernel: () => undefined,
    onMachine: () => undefined,
    onSlice: () => undefined,
    onRoom: () => undefined,
    onRelay: () => undefined,
    onCloud: () => undefined,
    onCollab: () => undefined,
    onConfig: () => undefined,
    onWorkspace: () => undefined,
    onWorktree: () => undefined,
    onWorkflow: () => undefined,
    onLoop: () => undefined,
    onGoal: () => undefined,
    onMcp: () => undefined,
    onSkill: () => undefined,
    onEnv: () => undefined,
    onScript: () => undefined,
    onCredential: () => undefined,
    onConnector: () => undefined,
    onExtension: () => undefined,
  })

  assert.equal(command, null)
})

test("parseSlashCommand parses extension commands", () => {
  assert.deepEqual(parseSlashCommand("/mcp install browser"), {
    kind: "mcp",
    raw: "/mcp install browser",
    args: ["install", "browser"],
  })

  assert.deepEqual(parseSlashCommand("/skills list"), {
    kind: "skill",
    raw: "/skills list",
    args: ["list"],
  })

  assert.deepEqual(parseSlashCommand("/env register py"), {
    kind: "env",
    raw: "/env register py",
    args: ["register", "py"],
  })

  assert.deepEqual(parseSlashCommand("/environment status"), {
    kind: "env",
    raw: "/environment status",
    args: ["status"],
  })

  assert.deepEqual(parseSlashCommand("/script list"), {
    kind: "script",
    raw: "/script list",
    args: ["list"],
  })

  assert.deepEqual(parseSlashCommand("/extension grants script agent-1"), {
    kind: "extension",
    raw: "/extension grants script agent-1",
    args: ["grants", "script", "agent-1"],
  })
})


test("App slash tokenizes quoted recovery IDs while preserving input previews", () => {
  for (const [input, id] of [
    ['/app start "install-1"', "install-1"],
    ['/app start "my app"', "my app"],
    ["/app start 'install-1'", "install-1"],
  ]) {
    assert.deepEqual(parseSlashCommand(input!), { kind: "app", raw: input, args: ["start", id] })
  }
  assert.equal(parseSlashCommand('/app start "install-1')?.kind, "app")
})

// MP-08/MP-10/MP-11: actual TUI enables the shared kernel notification contract.
test("workflow notification settings use the shared shell path", () => {
  assert.equal(sharedShellCommandForSlashCommand("/workflow notifications"), "workflow notifications")
  assert.equal(sharedShellCommandForSlashCommand("/workflow notifications on retained-source"), "workflow notifications on retained-source")
  assert.equal(sharedShellCommandForSlashCommand("/workflow notifications-other on"), null)
})

// MP-08 / MP-09 / MP-10 / MP-11 A12: use goal-control confirmations under sudo.
test("nested sudo goal controls use the goal command route", () => {
  for (const prompt of ["resume", "edit Updated objective", "cancel", "pause", "interval 5"]) {
    const raw = `/sudo /goal ${prompt}`
    assert.deepEqual(parseSlashCommand(raw), { kind: "goal", raw, prompt })
  }
  assert.equal(parseSlashCommand("/sudo /goal List session count"), null)
  assert.equal(parseSlashCommand("/sudo ordinary task"), null)
})

// MP-08 / MP-09 / MP-10 / MP-11 EA2-80: handled locally, sent through normal submission.
test("Continue is an exact slash action rather than a provider prompt", async () => {
  assert.deepEqual(parseSlashCommand("/continue"), { kind: "continue", raw: "/continue" })
  assert.equal(parseSlashCommand("/continue later"), null)
  assert.equal(sharedShellCommandForSlashCommand("/continue"), null)
  let calls = 0
  await executeSlashCommand("/continue", { onContinue: () => { calls++ } } as Parameters<typeof executeSlashCommand>[1])
  assert.equal(calls, 1)
})

test("/trigger notification keeps its words for the source and the prompt", () => {
  const parsed = parseSlashCommand("/trigger notification Studio/Release pipeline-1 summarize failures")
  assert.deepEqual(parsed, { kind: "trigger", raw: "/trigger notification Studio/Release pipeline-1 summarize failures", action: { type: "notification", words: ["Studio/Release", "pipeline-1", "summarize", "failures"] }, error: null })
  const bare = parseSlashCommand("/trigger notification") as { error: string | null }
  assert.match(bare.error ?? "", /notification <source> \[prompt\]/)
})

test("/trigger add rejects ambiguous or malformed options before sending", () => {
  for (const command of [
    "/trigger add schedule", "/trigger add schedule --every 0m", "/trigger add schedule --every 2x",
    "/trigger add schedule --every 2m --cron '0 0 9 * * *'", "/trigger add schedule --every 2m --timezone UTC",
    "/trigger add schedule --cron", "/trigger add schedule --cron '0 0 9 * * *' --cron '0 0 8 * * *'",
    "/trigger add schedule --every 1m --agent peer", "/trigger add http --methods DELETE",
    "/trigger add http --parser invalid", "/trigger add http --parser path_template",
    "/trigger add http --template '/:id'", "/trigger add http --mode invalid", "/trigger add http --poll-ms NaN",
    "/trigger add http --input-schema '{'", "/trigger add http --queue --steer",
  ]) {
    const parsed = parseSlashCommand(command)
    assert.equal(parsed?.kind, "trigger")
    assert.ok((parsed as { error: string | null }).error, command)
    assert.equal((parsed as { action: unknown }).action, null, command)
  }
  const parsed = parseSlashCommand("/trigger add http --parser path_template --template '/:id' --methods GET,POST")
  assert.equal(parsed?.kind, "trigger")
  assert.deepEqual((parsed as { action: unknown }).action, { type: "add", source: { kind: "http", methods: ["GET", "POST"], parser: { kind: "path_template", template: "/:id" } }, busyPolicy: "queue" })

  for (const invalid of [
    "/trigger add http --methods GET,GET",
    "/trigger add http --poll-ms 0x10",
    "/trigger add http --sync-timeout-ms 1e3",
    "/trigger add http --input-schema '123'",
    "/trigger add http --input-schema '[]'",
  ]) {
    const rejected = parseSlashCommand(invalid)
    assert.equal(rejected?.kind, "trigger")
    assert.ok((rejected as { error: string | null }).error, invalid)
    assert.equal((rejected as { action: unknown }).action, null, invalid)
  }
})

test("parseSlashCommand enforces slash-command word boundaries and accepts tab separators", () => {
  for (const input of [
    "/attachments list",
    "/sessions list",
    "/providers list",
    "/accounts list",
    "/models list",
    "/variants list",
    "/modes list",
    "/permissionsx",
    "/viewport 100",
    "/undone",
    "/forks list",
    "/agents list",
    "/kernels list",
    "/machines list",
    "/slices list",
    "/rooms list",
    "/relays list",
    "/clouds list",
    "/collaborate",
    "/configure",
    "/workspaces",
    "/worktrees",
    "/workflows",
    "/mcpx",
    "/skillful",
    "/envelope",
    "/scripts",
    "/credentials",
    "/connectors",
    "/extensions",
  ]) {
    assert.equal(parseSlashCommand(input), null, input)
  }

  assert.deepEqual(parseSlashCommand("/model\topenai/gpt-5"), {
    kind: "model",
    raw: "/model\topenai/gpt-5",
    value: "openai/gpt-5",
  })
  assert.deepEqual(parseSlashCommand("/room\tstatus"), {
    kind: "room",
    raw: "/room\tstatus",
    args: ["status"],
  })
  assert.deepEqual(parseSlashCommand("/skills\tlist"), {
    kind: "skill",
    raw: "/skills\tlist",
    args: ["list"],
  })
  assert.deepEqual(parseSlashCommand("/environment\tstatus"), {
    kind: "env",
    raw: "/environment\tstatus",
    args: ["status"],
  })
  assert.equal(sharedShellCommandForSlashCommand("/workflow notifications\ton"), "workflow notifications\ton")
})

test("parseSlashCommand rejects non-decimal schedule trigger minutes", () => {
  for (const raw of [
    "/wait-in 0x10 Check",
    "/wait-in 1e2 Check",
    "/wait-in +5 Check",
    "/wait-every 0b10 Check",
    "/trigger every 0o10 Check",
    "/trigger in 1e-1 Check",
  ]) {
    const parsed = parseSlashCommand(raw)
    assert.equal(parsed?.kind, "trigger", raw)
    assert.equal(parsed?.kind === "trigger" ? parsed.action : "unexpected", null, raw)
    assert.ok(parsed?.kind === "trigger" && parsed.error, raw)
  }

  const decimal = parseSlashCommand("/wait-in .5 Check")
  assert.deepEqual(decimal, {
    kind: "trigger",
    raw: "/wait-in .5 Check",
    action: { type: "create", repeat: "once", minutes: 0.5, busyPolicy: "queue", prompt: "Check" },
    error: null,
  })
})
