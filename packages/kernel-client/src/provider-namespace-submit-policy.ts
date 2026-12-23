export type ProviderNamespaceSubmitCommand = {
  raw: string
  provider: string
  forwardedCommand: string
}

export type ProviderNamespaceSubmitDecision = {
  ok: true
  forwardedCommand: string
} | {
  ok: false
  message: string
}

export function validateProviderNamespaceSubmit(options: {
  command: ProviderNamespaceSubmitCommand
  focusedProvider: string | null | undefined
  workflowScreenShowing: boolean
  pendingAttachmentCount: number
}): ProviderNamespaceSubmitDecision {
  const command = options.command
  if (command.provider !== options.focusedProvider) {
    return {
      ok: false,
      message: options.focusedProvider
        ? `${command.raw.split(/\s+/, 1)[0]} is unavailable while the focused agent uses ${options.focusedProvider}`
        : "provider-native commands require a focused provider agent",
    }
  }
  if (typeof command.forwardedCommand !== "string" || !command.forwardedCommand.trim()) {
    return {
      ok: false,
      message: `usage: ${command.raw} <provider-command>`,
    }
  }
  if (options.workflowScreenShowing) {
    return {
      ok: false,
      message: "provider-native commands are unavailable while the workflow screen owns the prompt",
    }
  }
  if (!Number.isFinite(options.pendingAttachmentCount) || options.pendingAttachmentCount > 0) {
    return {
      ok: false,
      message: "provider-native commands do not support attachments",
    }
  }
  return {
    ok: true,
    forwardedCommand: command.forwardedCommand,
  }
}
