// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  type HTMLAttributes,
  type KeyboardEvent,
  type ReactElement,
  type ReactNode,
  createContext,
  memo,
  useCallback,
  useContext,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react"

// ─── context ────────────────────────────────────────────────────────────────

type MenuCtx = {
  readonly open: boolean
  readonly setOpen: (v: boolean) => void
  readonly triggerId: string
  readonly menuId: string
}

const MenuContext = createContext<MenuCtx | null>(null)

function useMenuContext(): MenuCtx {
  const ctx = useContext(MenuContext)
  if (!ctx) throw new Error("Menu sub-component used outside <Menu>")
  return ctx
}

// ─── Menu (root) ─────────────────────────────────────────────────────────────

export type MenuProps = HTMLAttributes<HTMLDivElement> & {
  readonly children: ReactNode
}

const MenuBase = memo(function Menu({ children, className, ...rest }: MenuProps): ReactElement {
  const id = useId()
  const triggerId = `${id}-trigger`
  const menuId = `${id}-menu`
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)

  // close on click outside
  useEffect(() => {
    if (!open) return
    function handleClick(e: MouseEvent) {
      if (ref.current && !ref.current.contains(e.target as Node)) {
        setOpen(false)
      }
    }
    document.addEventListener("mousedown", handleClick, { passive: true })
    return () => document.removeEventListener("mousedown", handleClick)
  }, [open])

  // close on Escape
  useEffect(() => {
    if (!open) return
    function handleKey(e: globalThis.KeyboardEvent) {
      if (e.key === "Escape") setOpen(false)
    }
    document.addEventListener("keydown", handleKey)
    return () => document.removeEventListener("keydown", handleKey)
  }, [open])

  const ctx = useMemo(() => ({ open, setOpen, triggerId, menuId }), [open, triggerId, menuId])

  return (
    <MenuContext.Provider value={ctx}>
      <div
        ref={ref}
        className={className ? `ds-menu-host ${className}` : "ds-menu-host"}
        {...rest}
      >
        {children}
      </div>
    </MenuContext.Provider>
  )
})

// ─── Menu.Trigger ────────────────────────────────────────────────────────────

export type MenuTriggerProps = HTMLAttributes<HTMLButtonElement> & {
  readonly children: ReactNode
}

const MenuTrigger = memo(function MenuTrigger({ children, className, ...rest }: MenuTriggerProps): ReactElement {
  const { open, setOpen, triggerId, menuId } = useMenuContext()
  return (
    <button
      type="button"
      id={triggerId}
      className={className ? `ds-menu-trigger ${className}` : "ds-menu-trigger"}
      aria-haspopup="menu"
      aria-expanded={open}
      aria-controls={menuId}
      onClick={() => setOpen(!open)}
      {...rest}
    >
      {children}
    </button>
  )
})

// ─── Menu.Content ────────────────────────────────────────────────────────────

export type MenuContentProps = HTMLAttributes<HTMLDivElement> & {
  readonly children: ReactNode
}

const MenuContent = memo(function MenuContent({ children, className, ...rest }: MenuContentProps): ReactElement | null {
  const { open, menuId, triggerId } = useMenuContext()
  const ref = useRef<HTMLDivElement>(null)

  // Focus first item when opened
  useEffect(() => {
    if (!open) return
    const first = ref.current?.querySelector<HTMLElement>("[role=menuitem]:not(:disabled)")
    first?.focus()
  }, [open])

  // Roving tabindex keyboard navigation
  const handleKeyDown = useCallback((e: KeyboardEvent<HTMLDivElement>) => {
    const items = Array.from(
      ref.current?.querySelectorAll<HTMLElement>("[role=menuitem]:not(:disabled)") ?? [],
    )
    const idx = items.indexOf(document.activeElement as HTMLElement)
    if (e.key === "ArrowDown") {
      e.preventDefault()
      items[(idx + 1) % items.length]?.focus()
    } else if (e.key === "ArrowUp") {
      e.preventDefault()
      items[(idx - 1 + items.length) % items.length]?.focus()
    } else if (e.key === "Home") {
      e.preventDefault()
      items[0]?.focus()
    } else if (e.key === "End") {
      e.preventDefault()
      items[items.length - 1]?.focus()
    }
  }, [])

  if (!open) return null

  return (
    <div
      ref={ref}
      id={menuId}
      className={className ? `ds-menu ${className}` : "ds-menu"}
      role="menu"
      aria-labelledby={triggerId}
      onKeyDown={handleKeyDown}
      {...rest}
    >
      {children}
    </div>
  )
})

// ─── Menu.Item ───────────────────────────────────────────────────────────────

export type MenuItemProps = HTMLAttributes<HTMLButtonElement> & {
  readonly onSelect?: () => void
  readonly children: ReactNode
  readonly disabled?: boolean
}

const MenuItem = memo(function MenuItem({ onSelect, children, className, onClick, ...rest }: MenuItemProps): ReactElement {
  const { setOpen } = useMenuContext()
  return (
    <button
      type="button"
      className={className ? `ds-menu-item ${className}` : "ds-menu-item"}
      role="menuitem"
      tabIndex={-1}
      onClick={(e) => {
        onSelect?.()
        setOpen(false)
        onClick?.(e)
      }}
      {...rest}
    >
      {children}
    </button>
  )
})

// ─── Menu.Separator ──────────────────────────────────────────────────────────

const MenuSeparator = memo(function MenuSeparator({ className, ...rest }: HTMLAttributes<HTMLHRElement>): ReactElement {
  return (
    <hr
      className={className ? `ds-menu-separator ${className}` : "ds-menu-separator"}
      role="separator"
      {...rest}
    />
  )
})

export const Menu = Object.assign(MenuBase, {
  Trigger: MenuTrigger,
  Content: MenuContent,
  Item: MenuItem,
  Separator: MenuSeparator,
})

export type { MenuTriggerProps as _MenuTriggerProps }
