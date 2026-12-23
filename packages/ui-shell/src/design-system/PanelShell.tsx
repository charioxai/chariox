// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type HTMLAttributes, type ReactElement, type ReactNode } from "react"

export type PanelShellProps = Omit<HTMLAttributes<HTMLDivElement>, "title"> & {
  readonly title: ReactNode
  readonly meta?: ReactNode
  readonly actions?: ReactNode
  readonly footer?: ReactNode
  readonly headerClassName?: string
  readonly children: ReactNode
}

export const PanelShell = memo(function PanelShell({
  title,
  meta,
  actions,
  footer,
  headerClassName,
  children,
  className,
  ...rest
}: PanelShellProps): ReactElement {
  const headerClass = [
    "ds-panel-header terminal-app-panel-header",
    headerClassName,
  ].filter(Boolean).join(" ")

  return (
    <div className={className ? `ds-panel terminal-app-sidebar-panel ${className}` : "ds-panel terminal-app-sidebar-panel"} {...rest}>
      <header className={headerClass}>
        <strong className="ds-panel-title">{title}</strong>
        {meta != null && <span className="ds-panel-meta">{meta}</span>}
        {actions != null && <span className="ds-panel-actions">{actions}</span>}
      </header>
      <div className="ds-panel-body">
        {children}
      </div>
      {footer != null && <footer className="ds-panel-footer">{footer}</footer>}
    </div>
  )
})
