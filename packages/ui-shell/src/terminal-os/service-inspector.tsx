// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ReactNode } from "react"
import { Overlay } from "./overlay.js"
import { useCompact } from "./use-compact.js"

export const ServiceInspector = memo(function ServiceInspector({ label, className, back, open = true, children }: { open?: boolean; label: string; className: string; back: () => void; children: ReactNode }) {
  const phone = useCompact()
  return phone ? <Overlay open={open} label={label} className={className} deferFocus="after-transition" onClose={back}>{children}</Overlay>
    : <aside aria-label={label} className={className}>{children}</aside>
})

export const ServicePage = memo(function ServicePage({ label, back, children }: { label: string; back: () => void; children: ReactNode }) {
  const phone = useCompact()
  return phone ? <Overlay label={label} className="phone-service-section workflow-settings" deferFocus="after-transition" onClose={back}>{children}</Overlay> : <>{children}</>
})
