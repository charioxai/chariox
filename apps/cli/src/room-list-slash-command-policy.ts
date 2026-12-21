import {
  parseSlashCommand,
} from "./commands.js"

export type RoomListSlashCommandPolicyDeps = {
  clearCommandCenter: () => void
  clearPromptText: () => void
  flashFooter: (message: string, tone: "info" | "error") => void
}

export async function handleRoomListSlashCommand(
  rawPrompt: string,
  deps: RoomListSlashCommandPolicyDeps,
): Promise<boolean> {
  const trimmed = rawPrompt.trim()
  if (!trimmed.startsWith("/")) {
    return false
  }

  const command = parseSlashCommand(rawPrompt)
  if (!command) {
    deps.flashFooter(`${trimmed} is not wired in the TUI yet`, "error")
    return true
  }

  switch (command.kind) {
    case "waiting":
      deps.flashFooter("already in room list", "info")
      clearHandledCommand(deps)
      return true
    case "stop":
      deps.flashFooter("no active prompt", "info")
      clearHandledCommand(deps)
      return true
    case "approvals":
      deps.flashFooter("start or join a session to view approvals", "info")
      clearHandledCommand(deps)
      return true
    case "attachment":
      deps.flashFooter("attachments require an open session", "error")
      clearHandledCommand(deps)
      return true
    case "agent":
    case "workflow":
      deps.flashFooter("start or join a session first", "error")
      clearHandledCommand(deps)
      return true
    default:
      return false
  }
}

function clearHandledCommand(deps: RoomListSlashCommandPolicyDeps) {
  deps.clearPromptText()
  deps.clearCommandCenter()
}
