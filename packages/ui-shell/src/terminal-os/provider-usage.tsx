// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { BarButton } from "../design-system/BarButton.js"
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react"
import type { ClientStorage, Navigator } from "@chariox/terminal-domain"
import { providerRank } from "@chariox/terminal-domain"
import { Icon } from "./icon.js"
import { ActionControl } from "./action-control.js"
import { ProviderUsageMenu } from "./lazy-surfaces.js"
import { ProviderIcon } from "./provider-icon.js"
import { useProviderRegistry } from "./use-provider-registry.js"
import { useProviderUsage } from "./use-usage-reference.js"

// Reserve one provider button slot until the kernel or an earlier visit reports the real set; reserving three
// leaves an empty gap that shifts the Machine chip and Desks button 56 px right on single-provider installs.
const placeholders = ["first"]

const PendingSlots = () => <div className="system-providers pending" aria-hidden="true">{placeholders.map(slot => <span className="provider-slot" key={slot}><span className="bar-button provider-button" /></span>)}</div>

/** The principal names whose last values are shown; until it is known the slots only keep their room. */
export const ProviderUsage = memo(function ProviderUsage({ principal, ...rest }: { readonly compact?: boolean; readonly navigator: Navigator; readonly storage: ClientStorage; readonly principal: string | null; readonly onOpenChange?: (open: boolean) => void }) {
  return principal === null ? (rest.compact ? null : <PendingSlots />) : <KnownProviderUsage principal={principal} {...rest} />
})

function KnownProviderUsage({ compact, navigator, storage, principal, onOpenChange }: { readonly compact?: boolean; readonly navigator: Navigator; readonly storage: ClientStorage; readonly principal: string; readonly onOpenChange?: (open: boolean) => void }) {
  const registryVersion = useProviderRegistry()
  const { reading: { providers, stale, pending }, setMenuOpen } = useProviderUsage(navigator, storage, principal)
  const [open, setOpen] = useState<string | null>(null)
  const close = useCallback(() => setOpen(null), [])
  useEffect(() => {
    const isOpen = open !== null
    setMenuOpen(isOpen)
    onOpenChange?.(isOpen)
    return () => { setMenuOpen(false); onOpenChange?.(false) }
  }, [open, setMenuOpen, onOpenChange])
  const root = useRef<HTMLDivElement>(null)
  const orderedGroups = useMemo(() => {
    void registryVersion
    const groups = compact && providers.length ? [{ provider: "all", label: "Provider", accounts: providers.flatMap(group => group.accounts.map(account => ({ ...account, name: group.label + " · " + account.name }))) }] : providers
    return [...groups].sort((a, b) => providerRank(a.provider) - providerRank(b.provider))
  }, [providers, compact, registryVersion])
  useEffect(() => {
    const el = root.current
    if (!el) return
    const on = (event: Event) => {
      const env = (event as CustomEvent<{ readonly command?: { readonly kind?: string; readonly provider?: string; readonly open?: boolean }; handled?: boolean; code?: string; message?: string; detail?: Record<string, unknown> }>).detail
      if (env?.command?.kind !== "providerUsage") return
      env.handled = true
      const want = env.command.provider
      const next = env.command.open === false ? null : want ? (providers.some(g => g.provider === want) ? want : undefined) : (open ? null : providers[0]?.provider ?? null)
      if (next === undefined) { env.code = "provider_not_found"; env.message = `No provider usage for "${want}".`; return }
      setOpen(next)
      env.detail = { provider: next, open: next !== null }
    }
    el.addEventListener("chariox-settings-command", on)
    return () => el.removeEventListener("chariox-settings-command", on)
  })
  if (pending) return compact ? null : <PendingSlots />
  return <div ref={root} className={`system-providers${stale ? " stale" : ""}`}>{orderedGroups.map(group => {
    const { provider, label } = group
    const anchor = open === provider ? root.current?.querySelector<HTMLElement>(`[data-provider-usage='${provider}']`) ?? null : null
    return <span className={`provider-slot${open === provider ? " open" : ""}`} key={provider}>
      <ActionControl action="provider.usage"><BarButton className={`provider-button${open === provider ? " open" : ""}`} data-provider-usage={provider} aria-label={`${label} usage`} data-tooltip={`${label} usage`} data-tooltip-placement="bottom" aria-haspopup="true" aria-expanded={open === provider} onClick={() => setOpen(open === provider ? null : provider)}>{compact ? <Icon name="bolt" /> : <ProviderIcon provider={provider} />}</BarButton></ActionControl>
      {open === provider ? <ProviderUsageMenu group={group} anchor={anchor} root={root} onClose={close} /> : null}
    </span>
  })}</div>
}
