import { parseTriggerAdd, TRIGGER_ADD_USAGE, type AddTriggerAction } from "./trigger-add-command.js"
import { tokenizeShellLine } from "@chariox/kernel-client/shell-core"

export type SessionCommandAction = "create" | "new" | "attach" | "list" | "ls" | "status" | "info" | "inspect" | "delete"

/** `/trigger` and its `/wait-in` / `/wait-every` aliases. */
export type TriggerCommandAction =
  | AddTriggerAction
  | { type: "list" }
  | {
      type: "create"
      repeat: "once" | "every"
      minutes: number
      busyPolicy: "queue" | "steer"
      prompt: string
    }
  | { type: "update"; triggerId: string; change: "on" | "off" | "queue" | "steer" }
  | { type: "remove"; triggerId: string }
  | { type: "resend"; promptId: string }
  | { type: "notification"; words: string[] }

export type ParsedSlashCommand =
  | { kind: "exit"; raw: string }
  | { kind: "waiting"; raw: string }
  | { kind: "stop"; raw: string }
  | { kind: "continue"; raw: string }
  | { kind: "approvals"; raw: string }
  | { kind: "attachment"; raw: string }
  | {
      kind: "session"
      raw: string
      action: string | null
      args: string[]
      value: string
    }
  | { kind: "provider"; raw: string; value: string }
  | { kind: "account"; raw: string; value: string }
  | { kind: "model"; raw: string; value: string }
  | { kind: "variant"; raw: string; value: string }
  | { kind: "mode"; raw: string; value: string }
  | { kind: "permissions"; raw: string; value: string }
  | { kind: "view"; raw: string; value: string }
  | { kind: "undo"; raw: string; args: string[] }
  | { kind: "fork"; raw: string; args: string[] }
  | { kind: "agent"; raw: string; args: string[] }
  | { kind: "kernel"; raw: string; args: string[] }
  | { kind: "machine"; raw: string; args: string[] }
  | { kind: "slice"; raw: string; args: string[] }
  | { kind: "room"; raw: string; args: string[] }
  | { kind: "relay"; raw: string; args: string[] }
  | { kind: "cloud"; raw: string; args: string[] }
  | { kind: "collab"; raw: string; args: string[] }
  | { kind: "config"; raw: string; args: string[]; error?: string }
  | { kind: "workspace"; raw: string; args: string[] }
  | { kind: "worktree"; raw: string; args: string[] }
  | { kind: "workflow"; raw: string; args: string[] }
  | { kind: "notifications"; raw: string; args: string[] }
  | { kind: "app"; raw: string; args: string[] }
  | { kind: "access"; raw: string; args: string[] }
  | { kind: "computer"; raw: string; args: string[] }
  | { kind: "settings"; raw: string; args: string[] }
  | { kind: "loop"; raw: string; prompt: string }
  | { kind: "goal"; raw: string; prompt: string }
  | { kind: "trigger"; raw: string; action: TriggerCommandAction | null; error: string | null }
  | { kind: "mcp"; raw: string; args: string[] }
  | { kind: "skill"; raw: string; args: string[] }
  | { kind: "env"; raw: string; args: string[] }
  | { kind: "script"; raw: string; args: string[] }
  | { kind: "credential"; raw: string; args: string[] }
  | { kind: "connector"; raw: string; args: string[] }
  | { kind: "extension"; raw: string; args: string[] }

export type SlashCommandHandlers = {
  onExit: () => Promise<unknown> | unknown
  onWaiting: () => Promise<unknown> | unknown
  onApprovals: () => Promise<unknown> | unknown
  onStop: () => Promise<unknown> | unknown
  onContinue?: () => Promise<unknown> | unknown
  onAttachment: (command: Extract<ParsedSlashCommand, { kind: "attachment" }>) => Promise<unknown> | unknown
  onSession: (command: Extract<ParsedSlashCommand, { kind: "session" }>) => Promise<unknown> | unknown
  onProvider: (command: Extract<ParsedSlashCommand, { kind: "provider" }>) => Promise<unknown> | unknown
  onAccount?: (command: Extract<ParsedSlashCommand, { kind: "account" }>) => Promise<unknown> | unknown
  onModel: (command: Extract<ParsedSlashCommand, { kind: "model" }>) => Promise<unknown> | unknown
  onVariant: (command: Extract<ParsedSlashCommand, { kind: "variant" }>) => Promise<unknown> | unknown
  onMode: (command: Extract<ParsedSlashCommand, { kind: "mode" }>) => Promise<unknown> | unknown
  onPermissions: (command: Extract<ParsedSlashCommand, { kind: "permissions" }>) => Promise<unknown> | unknown
  onView: (command: Extract<ParsedSlashCommand, { kind: "view" }>) => Promise<unknown> | unknown
  onUndo: (command: Extract<ParsedSlashCommand, { kind: "undo" }>) => Promise<unknown> | unknown
  onFork: (command: Extract<ParsedSlashCommand, { kind: "fork" }>) => Promise<unknown> | unknown
  onAgent: (command: Extract<ParsedSlashCommand, { kind: "agent" }>) => Promise<unknown> | unknown
  onKernel: (command: Extract<ParsedSlashCommand, { kind: "kernel" }>) => Promise<unknown> | unknown
  onMachine: (command: Extract<ParsedSlashCommand, { kind: "machine" }>) => Promise<unknown> | unknown
  onSlice: (command: Extract<ParsedSlashCommand, { kind: "slice" }>) => Promise<unknown> | unknown
  onRoom: (command: Extract<ParsedSlashCommand, { kind: "room" }>) => Promise<unknown> | unknown
  onRelay: (command: Extract<ParsedSlashCommand, { kind: "relay" }>) => Promise<unknown> | unknown
  onCloud: (command: Extract<ParsedSlashCommand, { kind: "cloud" }>) => Promise<unknown> | unknown
  onCollab: (command: Extract<ParsedSlashCommand, { kind: "collab" }>) => Promise<unknown> | unknown
  onConfig: (command: Extract<ParsedSlashCommand, { kind: "config" }>) => Promise<unknown> | unknown
  onWorkspace: (command: Extract<ParsedSlashCommand, { kind: "workspace" }>) => Promise<unknown> | unknown
  onWorktree: (command: Extract<ParsedSlashCommand, { kind: "worktree" }>) => Promise<unknown> | unknown
  onWorkflow: (command: Extract<ParsedSlashCommand, { kind: "workflow" }>) => Promise<unknown> | unknown
  onNotifications?: (command: Extract<ParsedSlashCommand, { kind: "notifications" }>) => Promise<unknown> | unknown
  onApp?: (command: Extract<ParsedSlashCommand, { kind: "app" }>) => Promise<unknown> | unknown
  onSettings?: (command: Extract<ParsedSlashCommand, { kind: "settings" }>) => Promise<unknown> | unknown
  onLoop: (command: Extract<ParsedSlashCommand, { kind: "loop" }>) => Promise<unknown> | unknown
  onGoal: (command: Extract<ParsedSlashCommand, { kind: "goal" }>) => Promise<unknown> | unknown
  onTrigger?: (command: Extract<ParsedSlashCommand, { kind: "trigger" }>) => Promise<unknown> | unknown
  onMcp: (command: Extract<ParsedSlashCommand, { kind: "mcp" }>) => Promise<unknown> | unknown
  onSkill: (command: Extract<ParsedSlashCommand, { kind: "skill" }>) => Promise<unknown> | unknown
  onEnv: (command: Extract<ParsedSlashCommand, { kind: "env" }>) => Promise<unknown> | unknown
  onScript: (command: Extract<ParsedSlashCommand, { kind: "script" }>) => Promise<unknown> | unknown
  onCredential: (command: Extract<ParsedSlashCommand, { kind: "credential" }>) => Promise<unknown> | unknown
  onConnector: (command: Extract<ParsedSlashCommand, { kind: "connector" }>) => Promise<unknown> | unknown
  onExtension: (command: Extract<ParsedSlashCommand, { kind: "extension" }>) => Promise<unknown> | unknown
}

export function parseSlashCommand(input: string): ParsedSlashCommand | null {
  const trimmed = input.trim()
  if (!trimmed.startsWith("/")) {
    return null
  }
  if (trimmed === "/exit") {
    return { kind: "exit", raw: trimmed }
  }
  if (trimmed === "/waiting") {
    return { kind: "waiting", raw: trimmed }
  }
  if (trimmed === "/approvals") {
    return { kind: "approvals", raw: trimmed }
  }
  if (trimmed === "/continue") return { kind: "continue", raw: trimmed }
  if (trimmed === "/stop") {
    return { kind: "stop", raw: trimmed }
  }
  if (trimmed.startsWith("/attach")) {
    return { kind: "attachment", raw: input }
  }
  if (trimmed.startsWith("/session")) {
    const [_, action, ...args] = trimmed.split(/\s+/)
    return {
      kind: "session",
      raw: trimmed,
      action: action ?? null,
      args,
      value: args.join(" ").trim(),
    }
  }
  if (trimmed === "/processes") return { kind: "provider", raw: trimmed, value: "session-processes" }
  if (trimmed.startsWith("/provider")) {
    return {
      kind: "provider",
      raw: trimmed,
      value: trimmed.replace(/^\/provider\s*/, "").trim(),
    }
  }
  if (trimmed.startsWith("/account")) {
    return {
      kind: "account",
      raw: trimmed,
      value: trimmed.replace(/^\/account\s*/, "").trim(),
    }
  }
  if (trimmed.startsWith("/model")) {
    return {
      kind: "model",
      raw: trimmed,
      value: trimmed.replace(/^\/model\s*/, "").trim(),
    }
  }
  if (trimmed.startsWith("/variant")) {
    return {
      kind: "variant",
      raw: trimmed,
      value: trimmed.replace(/^\/variant\s*/, "").trim(),
    }
  }
  if (trimmed === "/mode" || trimmed.startsWith("/mode ")) {
    return {
      kind: "mode",
      raw: trimmed,
      value: trimmed.replace(/^\/mode\s*/, "").trim(),
    }
  }
  if (trimmed === "/permissions" || trimmed.startsWith("/permissions ")) {
    return {
      kind: "permissions",
      raw: trimmed,
      value: trimmed.replace(/^\/permissions\s*/, "").trim(),
    }
  }
  if (trimmed.startsWith("/view")) {
    return {
      kind: "view",
      raw: trimmed,
      value: trimmed.replace(/^\/view\s*/, "").trim(),
    }
  }
  if (trimmed.startsWith("/undo")) {
    return {
      kind: "undo",
      raw: trimmed,
      args: trimmed.replace(/^\/undo\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/fork")) {
    return {
      kind: "fork",
      raw: trimmed,
      args: trimmed.replace(/^\/fork\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/agent")) {
    return {
      kind: "agent",
      raw: trimmed,
      args: trimmed.replace(/^\/agent\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  // MP-08/MP-10/MP-11 A04: window controls; any other `/sudo …` is a prompt.
  const sudo = /^\/sudo\s+(extend|revoke|status)(?:\s+(sudo:[0-9a-f]+))?\s*$/u.exec(trimmed)
  if (sudo) return { kind: "kernel", raw: trimmed, args: ["sudo", sudo[1]!, ...(sudo[2] ? [sudo[2]] : [])] }
  if (trimmed.startsWith("/kernel")) {
    return {
      kind: "kernel",
      raw: trimmed,
      args: trimmed.replace(/^\/kernel\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/machine")) {
    return {
      kind: "machine",
      raw: trimmed,
      args: trimmed.replace(/^\/machine\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/slice")) {
    return {
      kind: "slice",
      raw: trimmed,
      args: trimmed.replace(/^\/slice\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed === "/room" || trimmed.startsWith("/room ")) {
    return {
      kind: "room",
      raw: trimmed,
      args: trimmed.replace(/^\/room\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/relay")) {
    return {
      kind: "relay",
      raw: trimmed,
      args: trimmed.replace(/^\/relay\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/cloud")) {
    return {
      kind: "cloud",
      raw: trimmed,
      args: trimmed.replace(/^\/cloud\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/collab")) {
    return {
      kind: "collab",
      raw: trimmed,
      args: trimmed.replace(/^\/collab\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/config")) {
    const rest = trimmed.replace(/^\/config\s*/, "").trim()
    if (rest === "agents-offload" || /^agents-offload\s/.test(rest)) {
      try {
        return {
          kind: "config",
          raw: trimmed,
          args: tokenizeShellLine(rest),
        }
      } catch (error) {
        return {
          kind: "config",
          raw: trimmed,
          args: ["agents-offload"],
          error: error instanceof Error ? error.message : "invalid quotes in /config agents-offload",
        }
      }
    }
    return {
      kind: "config",
      raw: trimmed,
      args: rest ? rest.split(/\s+/).filter(Boolean) : [],
    }
  }
  if (trimmed.startsWith("/workspace")) {
    return {
      kind: "workspace",
      raw: trimmed,
      args: trimmed.replace(/^\/workspace\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/worktree")) {
    return {
      kind: "worktree",
      raw: trimmed,
      args: trimmed.replace(/^\/worktree\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (/^\/computer(?:\s|$)/.test(trimmed)) {
    return { kind: "computer", raw: trimmed, args: trimmed.slice(9).trim().split(/\s+/).filter(Boolean) }
  }
  if (/^\/access(?:\s|$)/.test(trimmed)) {
    return { kind: "access", raw: trimmed, args: trimmed.slice(7).trim().split(/\s+/).filter(Boolean) }
  }
  if (/^\/app(?:\s|$)/.test(trimmed)) {
    try {
      return { kind: "app", raw: trimmed, args: tokenizeShellLine(trimmed.slice(4)) }
    } catch {
      // Keep incomplete input recognizable during editing; dispatch validates it.
      return { kind: "app", raw: trimmed, args: trimmed.slice(4).trim().split(/\s+/).filter(Boolean) }
    }
  }
  if (trimmed === "/notifications" || trimmed.startsWith("/notifications ")) {
    return {
      kind: "notifications",
      raw: trimmed,
      args: trimmed.replace(/^\/notifications\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed === "/settings prompts" || trimmed.startsWith("/settings prompts ")) {
    return {
      kind: "settings",
      raw: trimmed,
      args: trimmed.replace(/^\/settings\s+/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed === "/loop" || trimmed.startsWith("/loop ")) {
    return {
      kind: "loop",
      raw: trimmed,
      prompt: trimmed.replace(/^\/loop\s*/, "").trim(),
    }
  }
  const sudoGoalControl = /^\/sudo\s+\/goal\s+((?:pause|resume|cancel|interval|edit)(?:\s+[\s\S]*)?)$/u.exec(trimmed)
  if (sudoGoalControl) {
    return { kind: "goal", raw: trimmed, prompt: sudoGoalControl[1]!.trim() }
  }
  if (trimmed === "/goal" || trimmed.startsWith("/goal ")) {
    return {
      kind: "goal",
      raw: trimmed,
      prompt: trimmed.replace(/^\/goal\s*/, "").trim(),
    }
  }
  if (trimmed === "/wait-in" || trimmed.startsWith("/wait-in ")) {
    return parseScheduleTrigger(trimmed, trimmed.slice("/wait-in".length), "once", "/wait-in")
  }
  if (trimmed === "/wait-every" || trimmed.startsWith("/wait-every ")) {
    return parseScheduleTrigger(trimmed, trimmed.slice("/wait-every".length), "every", "/wait-every")
  }
  if (trimmed === "/trigger" || trimmed.startsWith("/trigger ")) {
    return parseTriggerCommand(trimmed)
  }
  if (trimmed.startsWith("/workflow")) {
    return {
      kind: "workflow",
      raw: trimmed,
      args: trimmed.replace(/^\/workflow\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }

  if (trimmed.startsWith("/mcp")) {
    return {
      kind: "mcp",
      raw: trimmed,
      args: trimmed.replace(/^\/mcp\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/skill") || trimmed.startsWith("/skills")) {
    return {
      kind: "skill",
      raw: trimmed,
      args: trimmed.replace(/^\/skills?\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/env") || trimmed.startsWith("/environment")) {
    return {
      kind: "env",
      raw: trimmed,
      args: trimmed.replace(/^\/(?:environment|env)\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/script")) {
    return {
      kind: "script",
      raw: trimmed,
      args: trimmed.replace(/^\/script\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/credential")) {
    return {
      kind: "credential",
      raw: trimmed,
      args: trimmed.replace(/^\/credential\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/connector")) {
    return {
      kind: "connector",
      raw: trimmed,
      args: trimmed.replace(/^\/connector\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  if (trimmed.startsWith("/extension")) {
    return {
      kind: "extension",
      raw: trimmed,
      args: trimmed.replace(/^\/extension\s*/, "").trim().split(/\s+/).filter(Boolean),
    }
  }
  return null
}

export function sharedShellCommandForSlashCommand(input: string): string | null {
  const command = input.trim()
  // `/app` runs in this terminal's App handler, never the shared shell: the
  // shell tokenizer strips the quotes of an inbox test's JSON payload. The
  // handler (appSlashArgs) keeps that payload exact, like the web palette.
  if (/^\/app(?:\s|$)/.test(command)) return null
  if (command === "/settings prompts" || command.startsWith("/settings prompts ")) {
    return command.slice(1)
  }
  if (command === "/collab invites" || command === "/collab invites list") {
    return "session invites"
  }
  if (
    command === "/workflow code"
    || command.startsWith("/workflow code ")
    || command === "/workflow trigger"
    || command.startsWith("/workflow trigger ")
    || command === "/workflow notifications"
    || command.startsWith("/workflow notifications ")
    || command === "/workflow registry"
    || command.startsWith("/workflow registry ")
    || command === "/workflow load"
    || command.startsWith("/workflow load ")
    || command === "/workflow schedule preview"
    || command.startsWith("/workflow schedule preview ")
    || (
      /^\/workflow\s+run\s+\S+\s+/.test(command)
      && /(?:^|\s)--(?:endpoint|prompt|provider-rebinding|provider-rebind)(?:\s|$)/.test(command)
    )
  ) {
    return command.slice(1)
  }
  return null
}

export const TRIGGER_USAGE =
  `usage: /trigger [list] | every|in <minutes> [--steer|--queue] <prompt> | notification <source> [prompt] | on|off|queue|steer <id> | remove <id> | resend <prompt-id> · ${TRIGGER_ADD_USAGE}`

function parseTriggerCommand(command: string): Extract<ParsedSlashCommand, { kind: "trigger" }> {
  const [verb = "list", ...rest] = command.slice("/trigger".length).trim().split(/\s+/).filter(Boolean)
  if (verb === "add") {
    try { return { kind: "trigger", raw: command, action: parseTriggerAdd(command), error: null } }
    catch (error) { return { kind: "trigger", raw: command, action: null, error: error instanceof Error ? error.message : TRIGGER_ADD_USAGE } }
  }
  if (verb === "list" && rest.length === 0) {
    return { kind: "trigger", raw: command, action: { type: "list" }, error: null }
  }
  if (verb === "every" || verb === "in") {
    return parseScheduleTrigger(command, rest.join(" "), verb === "every" ? "every" : "once", `/trigger ${verb}`)
  }
  if (verb === "notification" && rest.length > 0) {
    return { kind: "trigger", raw: command, action: { type: "notification", words: rest }, error: null }
  }
  const triggerId = rest[0]
  if (triggerId && rest.length === 1) {
    if (verb === "resend") {
      return { kind: "trigger", raw: command, action: { type: "resend", promptId: triggerId }, error: null }
    }
    if (verb === "on" || verb === "off" || verb === "queue" || verb === "steer") {
      return { kind: "trigger", raw: command, action: { type: "update", triggerId, change: verb }, error: null }
    }
    if (verb === "remove") {
      return { kind: "trigger", raw: command, action: { type: "remove", triggerId }, error: null }
    }
  }
  return { kind: "trigger", raw: command, action: null, error: TRIGGER_USAGE }
}

function parseScheduleTrigger(
  command: string,
  remainder: string,
  repeat: "once" | "every",
  usagePrefix: string,
): Extract<ParsedSlashCommand, { kind: "trigger" }> {
  const words = remainder.trim().split(/\s+/).filter(Boolean)
  const minutes = Number(words[0] ?? "")
  let busyPolicy: "queue" | "steer" = "queue"
  let promptWords = words.slice(1)
  // Only /trigger takes a policy; the /wait aliases always queue.
  if (usagePrefix.startsWith("/trigger") && (promptWords[0] === "--steer" || promptWords[0] === "--queue")) {
    busyPolicy = promptWords[0] === "--steer" ? "steer" : "queue"
    promptWords = promptWords.slice(1)
  }
  const prompt = promptWords.join(" ")
  if (!words[0] || !Number.isFinite(minutes) || minutes <= 0 || !prompt) {
    const policy = usagePrefix.startsWith("/trigger") ? " [--steer|--queue]" : ""
    return { kind: "trigger", raw: command, action: null, error: `usage: ${usagePrefix} <minutes>${policy} <prompt>` }
  }
  return {
    kind: "trigger",
    raw: command,
    action: { type: "create", repeat, minutes, busyPolicy, prompt },
    error: null,
  }
}

export async function executeSlashCommand(
  input: string,
  handlers: SlashCommandHandlers,
): Promise<ParsedSlashCommand | null> {
  const command = parseSlashCommand(input)
  if (!command) {
    return null
  }
  switch (command.kind) {
    case "exit":
      await handlers.onExit()
      break
    case "waiting":
      await handlers.onWaiting()
      break
    case "approvals":
      await handlers.onApprovals()
      break
    case "continue":
      await handlers.onContinue?.()
      break
    case "stop":
      await handlers.onStop()
      break
    case "attachment":
      await handlers.onAttachment(command)
      break
    case "session":
      await handlers.onSession(command)
      break
    case "provider":
      await handlers.onProvider(command)
      break
    case "account":
      await handlers.onAccount?.(command)
      break
    case "model":
      await handlers.onModel(command)
      break
    case "variant":
      await handlers.onVariant(command)
      break
    case "mode":
      await handlers.onMode(command)
      break
    case "permissions":
      await handlers.onPermissions(command)
      break
    case "view":
      await handlers.onView(command)
      break
    case "undo":
      await handlers.onUndo(command)
      break
    case "fork":
      await handlers.onFork(command)
      break
    case "agent":
      await handlers.onAgent(command)
      break
    case "kernel":
      await handlers.onKernel(command)
      break
    case "machine":
      await handlers.onMachine(command)
      break
    case "slice":
      await handlers.onSlice(command)
      break
    case "room":
      await handlers.onRoom(command)
      break
    case "relay":
      await handlers.onRelay(command)
      break
    case "cloud":
      await handlers.onCloud(command)
      break
    case "collab":
      await handlers.onCollab(command)
      break
    case "config":
      await handlers.onConfig(command)
      break
    case "workspace":
      await handlers.onWorkspace(command)
      break
    case "worktree":
      await handlers.onWorktree(command)
      break
    case "workflow":
      await handlers.onWorkflow(command)
      break
    case "notifications":
      await handlers.onNotifications?.(command)
      break
    case "computer":
    case "access":
      // Owner access commands are intercepted by the shared command route.
      break
    case "app":
      await handlers.onApp?.(command)
      break
    case "settings":
      await handlers.onSettings?.(command)
      break
    case "loop":
      await handlers.onLoop(command)
      break
    case "goal":
      await handlers.onGoal(command)
      break
    case "trigger":
      await handlers.onTrigger?.(command)
      break
    case "mcp":
      await handlers.onMcp(command)
      break
    case "skill":
      await handlers.onSkill(command)
      break
    case "env":
      await handlers.onEnv(command)
      break
    case "script":
      await handlers.onScript(command)
      break
    case "credential":
      await handlers.onCredential(command)
      break
    case "connector":
      await handlers.onConnector(command)
      break
    case "extension":
      await handlers.onExtension(command)
      break
  }
  return command
}

export function shouldClearCommandCenterForSlashCommand(command: ParsedSlashCommand): boolean {
  switch (command.kind) {
    case "continue":
    case "approvals":
    case "provider":
    case "model":
    case "variant":
    case "mode":
    case "permissions":
    case "view":
    case "undo":
    case "fork":
    case "agent":
    case "kernel":
    case "machine":
    case "slice":
    case "room":
    case "relay":
    case "cloud":
    case "collab":
    case "config":
    case "workspace":
    case "worktree":
    case "workflow":
    case "notifications":
    case "app":
    case "settings":
    case "loop":
    case "goal":
    case "trigger":
    case "mcp":
    case "skill":
    case "env":
    case "script":
    case "credential":
    case "connector":
    case "extension":
      return true
    default:
      return false
  }
}
