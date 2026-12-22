// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { isLocalUiBootCandidate } from "@chariox/ui-web-platform/local-ui-boot"
import { connectLocalUi } from "@chariox/ui-web-platform/local-ui-session"

export async function startTerminalOs(document: Document, onFailure = showTerminalStartupFailure): Promise<void> {
  const local = isLocalUiBootCandidate(document.location, document.documentElement)
  try {
    // Exchange the short-lived ticket before loading the shell. A failed
    // exchange must never open the pairing page or try a hosted session.
    const connection = local ? await connectLocalUi(document) : null
    // Asked while the shell loads: the page shows nothing stored before it knows whose it is.
    void connection?.identity.principal()
    const { mount } = await import("./mount.js")
    await mount(document, connection)
  } catch (error) {
    console.error("[ui] startup failed", error)
    onFailure(document, local
      ? "Local Chariox session could not start. Reload this page, or reopen Chariox on this device. "
      : "Chariox could not finish loading. ")
  }
}

export function showTerminalStartupFailure(document: Document, message: string): void {
  document.documentElement.dataset.terminalBoot = "error"
  for (const placeholder of document.querySelectorAll("[data-terminal-boot-placeholder], [data-terminal-loading-delay]")) placeholder.remove()
  const status = document.createElement("p")
  status.className = "terminal-initial-view-error"
  status.setAttribute("role", "alert")
  const retry = document.createElement("a")
  retry.href = document.location.href
  retry.textContent = "Reload"
  status.append(message, retry)
  document.body.append(status)
}
