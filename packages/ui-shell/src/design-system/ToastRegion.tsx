// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ReactElement } from "react"
import { useToastStore, type ToastItem } from "./toast-store.js"

export const ToastRegion = memo(function ToastRegion(): ReactElement {
  const items = useToastStore((s) => s.items)
  const dismiss = useToastStore((s) => s.dismiss)

  const politeItems = items.filter((i) => i.tone !== "error")
  const assertiveItems = items.filter((i) => i.tone === "error")

  return (
    <div className="ds-toast-region" onKeyDown={(event) => event.stopPropagation()}>
      {/* polite region: success, info, warning */}
      <div aria-label="Notifications" aria-live="polite" aria-atomic="false">
        {politeItems.map((item) => (
          <ToastView key={item.id} item={item} onDismiss={dismiss} />
        ))}
      </div>
      {/* assertive region: errors — screen readers interrupt immediately */}
      <div aria-label="Errors" aria-live="assertive" aria-atomic="true">
        {assertiveItems.map((item) => (
          <ToastView key={item.id} item={item} onDismiss={dismiss} />
        ))}
      </div>
    </div>
  )
})

const ToastView = memo(function ToastView({
  item,
  onDismiss,
}: {
  readonly item: ToastItem
  readonly onDismiss: (id: string) => void
}): ReactElement {
  return (
    <div className="ds-toast" data-tone={item.tone}>
      <span className="ds-toast-message" tabIndex={item.message.includes("\n") ? 0 : undefined}>{item.message}</span>
      <button
        type="button"
        className="ds-toast-close"
        aria-label="Dismiss"
        onClick={() => onDismiss(item.id)}
      >
        ×
      </button>
    </div>
  )
})
