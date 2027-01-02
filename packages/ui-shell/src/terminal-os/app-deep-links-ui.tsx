// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ShellLink } from "./shell-link.js"
import { memo } from "react"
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
.terminal-os .ap-app-link-group { display: inline-flex; align-items: stretch; max-width: 100%; border: var(--rule); border-radius: var(--tooltip-radius); background: var(--panel); vertical-align: baseline; }
.terminal-os .ap-app-link-group:has(.ap-app-link:hover, .ap-app-link:focus-visible, .ap-app-link-external:hover, .ap-app-link-external:focus-visible) { border-color: var(--accent); }
.terminal-os .ap-app-link { position: relative; display: inline-flex; align-items: center; gap: var(--tooltip-offset); min-width: 0; max-width: 100%; padding: calc(var(--density-pad-block) / 4) var(--tooltip-pad-inline); border: var(--rule); border-radius: var(--tooltip-radius); background: var(--panel); color: var(--ink); text-decoration: none; vertical-align: baseline; }
.terminal-os .ap-app-link-group > .ap-app-link { border: 0; border-radius: var(--tooltip-radius) 0 0 var(--tooltip-radius); background: transparent; }
.terminal-os .ap-app-link:hover, .terminal-os .ap-app-link:focus-visible { background: var(--surface-hover); border-color: var(--accent); outline: 0; }
.terminal-os .ap-app-link-title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .ap-app-link-icon, .terminal-os .ap-app-link .icon { width: var(--ap-small); height: var(--ap-small); flex: 0 0 auto; object-fit: contain; }
.terminal-os .ap-app-link-external { position: relative; display: inline-flex; align-items: center; justify-content: center; flex: 0 0 auto; padding: calc(var(--density-pad-block) / 4) calc(var(--tooltip-pad-inline) * 0.8); border-left: var(--rule); border-radius: 0 var(--tooltip-radius) var(--tooltip-radius) 0; color: var(--muted); text-decoration: none; }
.terminal-os .ap-app-link-external:hover, .terminal-os .ap-app-link-external:focus-visible { background: var(--surface-hover); color: var(--ink); outline: 0; }
.terminal-os .ap-app-link-external .icon { width: var(--ap-small); height: var(--ap-small); flex: 0 0 auto; }
@media (max-width: 700px), (pointer: coarse) {
  .terminal-os .ap-app-link-external { min-width: 44px; }
  .terminal-os .ap-app-link::after, .terminal-os .ap-app-link-external::after { content: ""; position: absolute; left: 0; right: 0; top: 50%; height: 44px; transform: translateY(-50%); }
}
`

function ensureAppLinkStyles() {
  if (typeof document === "undefined" || document.getElementById("chariox-app-link-styles")) return
  const style = document.createElement("style")
  style.id = "chariox-app-link-styles"
  style.textContent = appLinkStyles
  document.head.append(style)
}
ensureAppLinkStyles()

function externalHostOf(href: string): string | null {
  if (!href.startsWith("https://")) return null
  try {
    return new URL(href).hostname.replace(/^www\./, "")
  } catch {
    return null
  }
}

/** Styled inline chip for a matched App deep link (`chariox-app://` or manifest external HTTPS matcher). */
export const AppDeepLinkChip = memo(function AppDeepLinkChip({ match, label, onOpen }: { readonly match: MatchedAppDeepLink; readonly label?: string; readonly onOpen: (match: MatchedAppDeepLink) => void }) {
  ensureAppLinkStyles()
  const display = label && label.trim() && label.trim() !== match.href ? label.trim() : match.title
  const externalHost = externalHostOf(match.href)
  const isExternal = externalHost !== null
  const chip = (
    <ShellLink
      className="ap-app-link"
      href={isExternal ? match.href : `#app-${encodeURIComponent(match.appId)}-${encodeURIComponent(match.route)}`}
      target={isExternal ? "_blank" : undefined}
      rel={isExternal ? "noreferrer noopener" : undefined}
      data-app-deep-link={match.appId}
      data-app-installation-id={match.installationId}
      data-app-route={match.route}
      title={`Open in ${match.name}: ${display}`}
      onClick={event => {
        if (isExternal && (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0)) return
        event.preventDefault()
        onOpen(match)
      }}
    >
      {match.icon ? <AppIconArtwork className="ap-app-link-icon" src={match.icon} /> : <Icon name="extensions" />}
      <span className="ap-app-link-title">{display}</span>
    </ShellLink>
  )
  if (!isExternal) return chip
  return (
    <span className="ap-app-link-group">
      {chip}
      <ShellLink
        className="ap-app-link-external"
        href={match.href}
        target="_blank"
        rel="noreferrer noopener"
        data-app-deep-link-external={match.appId}
        title={`Open on ${externalHost} in browser`}
        aria-label={`Open ${display} in browser`}
      >
        <Icon name="popout" />
      </ShellLink>
    </span>
  )
})

function withSelectedKernel(scope: AppLinkResolutionScope | undefined, selectedKernelId?: string | null): AppLinkResolutionScope | undefined {
  if (!selectedKernelId) return scope
  return { ...scope, selectedKernelId }
}

export function createAppLinkRenderer(
  apps: readonly AppLinkDescriptor[],
  onOpen: (match: MatchedAppDeepLink, scope?: AppLinkResolutionScope) => void,
  selectedKernelId?: string | null,
): PaneAppLinkRenderer {
  ensureAppLinkStyles()
  return {
    renderLink(href, label, scope) {
      const effectiveScope = withSelectedKernel(scope, selectedKernelId)
      const matched = matchAppDeepLink(href, apps, effectiveScope)
      return matched ? <AppDeepLinkChip match={matched} label={label} onOpen={m => onOpen(m, effectiveScope)} /> : null
    },
    renderBare(text, scope, renderFiles) {
      const segments = splitBareAppDeepLinks(text)
      if (segments.length === 1 && segments[0]!.kind === "text") return renderFiles(text, "f")
      const effectiveScope = withSelectedKernel(scope, selectedKernelId)
      return <>{segments.map((segment, index) => {
        if (segment.kind === "text") return <span key={`t-${index}`}>{renderFiles(segment.value, `f-${index}`)}</span>
        const matched = matchAppDeepLink(segment.value, apps, effectiveScope)
        return matched ? <AppDeepLinkChip key={`u-${index}`} match={matched} onOpen={m => onOpen(m, effectiveScope)} /> : segment.value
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
  selectedKernelId?: string | null,
): PaneAppLinkRenderer {
  return createAppLinkRenderer(apps, (match, scope) => {
    const resolved = resolveAppDeepLinkOpen(apps, match, scope)
    if (resolved) openAppView(resolved.target.kernelId, resolved.target.installationId, resolved.target.name, match.windowMode, resolved.navigation, scope?.roomId ?? undefined)
  }, selectedKernelId)
}
