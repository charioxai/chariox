// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ShellLink } from "./shell-link.js"
import { memo, type ReactNode } from "react"
import type { AppWindowMode, KernelId } from "@chariox/terminal-domain"
import {
  matchAppDeepLink,
  resolveAppDeepLinkOpen,
  splitBareAppDeepLinks,
  type AppLinkDescriptor,
  type AppLinkResolutionScope,
  type AppNavigationRequest,
  type MatchedAppDeepLink,
} from "./app-deep-links.js"
import type { PaneAppLinkRenderer } from "./pane-references.js"
import { AppIconArtwork } from "./app-icon.js"
import { Icon } from "./icon.js"

const appLinkStyles = `
.terminal-os .ap-app-link { display: inline-flex; align-items: center; gap: var(--tooltip-offset); padding: calc(var(--density-pad-block) / 4) var(--tooltip-pad-inline); border: var(--rule); border-radius: var(--tooltip-radius); background: var(--panel); color: var(--ink); text-decoration: none; vertical-align: baseline; }
.terminal-os .ap-app-link:hover, .terminal-os .ap-app-link:focus-visible { background: var(--surface-hover); border-color: var(--accent); outline: 0; }
.terminal-os .ap-app-link-icon, .terminal-os .ap-app-link .icon { width: var(--ap-small); height: var(--ap-small); flex: 0 0 auto; object-fit: contain; }
`

function ensureAppLinkStyles() {
  if (typeof document === "undefined" || document.getElementById("chariox-app-link-styles")) return
  const style = document.createElement("style")
  style.id = "chariox-app-link-styles"
  style.textContent = appLinkStyles
  document.head.append(style)
}
ensureAppLinkStyles()

/** Styled inline chip for a matched App deep link (`chariox-app://` or manifest external HTTPS matcher). */
export const AppDeepLinkChip = memo(function AppDeepLinkChip({ match, label, onOpen }: { readonly match: MatchedAppDeepLink; readonly label?: string; readonly onOpen: (match: MatchedAppDeepLink) => void }) {
  ensureAppLinkStyles()
  const display = label && label.trim() && label.trim() !== match.href ? label.trim() : match.title
  return (
    <ShellLink
      className="ap-app-link"
      href={`#app-${encodeURIComponent(match.appId)}-${encodeURIComponent(match.route)}`}
      data-app-deep-link={match.appId}
      data-app-installation-id={match.installationId}
      data-app-route={match.route}
      title={`Open in ${match.name}: ${match.route}`}
      onClick={event => { event.preventDefault(); onOpen(match) }}
    >
      {match.icon ? <AppIconArtwork className="ap-app-link-icon" src={match.icon} /> : <Icon name="extensions" />}
      <span className="ap-app-link-title">{display}</span>
    </ShellLink>
  )
})

export function createAppLinkRenderer(
  apps: readonly AppLinkDescriptor[],
  onOpen: (match: MatchedAppDeepLink, scope?: AppLinkResolutionScope) => void,
): PaneAppLinkRenderer {
  ensureAppLinkStyles()
  return {
    renderLink(href, label, scope) {
      const matched = matchAppDeepLink(href, apps, scope)
      return matched ? <AppDeepLinkChip match={matched} label={label} onOpen={m => onOpen(m, scope)} /> : null
    },
    renderBare(text, scope, renderFiles) {
      const segments = splitBareAppDeepLinks(text)
      if (segments.length === 1 && segments[0]!.kind === "text") return renderFiles(text, "f")
      return <>{segments.map((segment, index) => {
        if (segment.kind === "text") return <span key={`t-${index}`}>{renderFiles(segment.value, `f-${index}`)}</span>
        const matched = matchAppDeepLink(segment.value, apps, scope)
        return matched ? <AppDeepLinkChip key={`u-${index}`} match={matched} onOpen={m => onOpen(m, scope)} /> : segment.value
      })}</>
    },
  }
}

export function createDesktopAppLinkRenderer(
  apps: readonly (AppLinkDescriptor & { readonly kernelId: KernelId })[],
  openAppView: (
    kernel: KernelId,
    installationId: string,
    name: string,
    windowMode?: AppWindowMode,
    navigation?: AppNavigationRequest,
    roomId?: string,
  ) => void,
): PaneAppLinkRenderer {
  return createAppLinkRenderer(apps, (match, scope) => {
    const resolved = resolveAppDeepLinkOpen(apps, match, scope)
    if (resolved) openAppView(resolved.target.kernelId, resolved.target.installationId, resolved.target.name, match.windowMode, resolved.navigation, scope?.roomId ?? undefined)
  })
}
