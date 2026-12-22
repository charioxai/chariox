// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type HTMLAttributes, type ReactElement, type ReactNode, useEffect, useId, useRef, useState } from "react"

import { PhoneSheet } from "../terminal-os/phone-sheet.js"

export type ModalSize = "sm" | "md" | "lg"

type ModalBaseProps = Omit<HTMLAttributes<HTMLDialogElement>, "title"> & {
  readonly open: boolean
  readonly onClose: () => void
  readonly description?: ReactNode
  readonly footer?: ReactNode
  readonly size?: ModalSize
  /** Docks the dialog in the corner without a backdrop or focus trap, so the page behind stays usable. */
  readonly modeless?: boolean
}

/** A dialog has no title bar or close button: Esc and a click outside close it. `header` is the
 *  per-panel opt-in for a title bar with a close button; without it the dialog is named by `aria-label`. */
export type ModalProps = ModalBaseProps & (
  | { readonly header: ReactNode; readonly "aria-label"?: string }
  | { readonly header?: undefined; readonly "aria-label": string }
)

export const Modal = memo(function Modal({
  open,
  onClose,
  header,
  description,
  footer,
  size = "md",
  modeless = false,
  className,
  children,
  ...rest
}: ModalProps): ReactElement {
  const ref = useRef<HTMLDialogElement>(null)
  const [shown, setShown] = useState(false)
  const headerId = useId()
  const pressedOnBackdrop = useRef(false)

  useEffect(() => {
    const dialog = ref.current
    if (!dialog || !open) { setShown(false); return }
    const returnFocus = document.activeElement as HTMLElement | null
    if (!dialog.open) {
      if (modeless) {
        dialog.show()
        // Opening must not take the keyboard from whatever the user is typing in.
        if (returnFocus && returnFocus !== document.body) returnFocus.focus?.()
      } else dialog.showModal()
    }
    setShown(true)
    return () => {
      // Release the focus trap only after the consumer accepts closing or unmounts.
      if (dialog.open) dialog.close()
      returnFocus?.focus?.()
    }
  }, [open, modeless])

  return (
    <dialog
      ref={ref}
      className={className ? `ds-modal ${className}` : "ds-modal"}
      data-size={size !== "md" ? size : undefined}
      data-modeless={modeless ? "" : undefined}
      aria-labelledby={header !== undefined && !rest["aria-label"] ? headerId : undefined}
      onCancel={(e) => { e.preventDefault(); onClose() }}
      // The dialog fills the viewport around the panel, so a press and release on the dialog itself is a click outside.
      onPointerDown={(e) => { pressedOnBackdrop.current = e.target === e.currentTarget }}
      onClick={(e) => { if (e.target === e.currentTarget && pressedOnBackdrop.current) onClose(); pressedOnBackdrop.current = false }}
      {...rest}
    >
      <div className="ds-modal-inner">
        {open && shown && !modeless && <PhoneSheet back={onClose} />}
        {header !== undefined && (
          <div className="ds-modal-header">
            <strong id={headerId} className="ds-modal-title">{header}</strong>
            <button
              type="button"
              className="ds-modal-close"
              aria-label="Close"
              onClick={onClose}
            >
              ×
            </button>
          </div>
        )}
        {description && (
          <p className="ds-modal-description">{description}</p>
        )}
        <div className="ds-modal-body">{children}</div>
        {footer && <div className="ds-modal-footer">{footer}</div>}
      </div>
    </dialog>
  )
})
