// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Smallest catcher in the first bundle: retries once on draw error, falls back quietly even if the lazy guard cannot load.
import { Component, useEffect, type CSSProperties, type ComponentPropsWithoutRef, type ReactNode, type RefObject } from "react"

import type { WindowTab } from "@chariox/terminal-os-model"

import { windowKeyOf, windowRegistry } from "./window-registry.js"

type GuardModule = typeof import("./window-event-guard.js")
const loadGuard = (): Promise<GuardModule> => import("./window-event-guard.js")

const logFallback = (name: string, error: unknown) => {
  console.error(`[terminal-os] window.${name}`, error instanceof Error && error.name ? error.name : "Error")
}

const logSafely = (name: string, error: unknown, loader: () => Promise<GuardModule> = loadGuard) => {
  void loader().then(m => m.logWindowError(name, error), () => logFallback(name, error))
}

/** Clean window kind name for logs and fallback copy (never uses user titles or window content). */
export function windowErrorName(tab: WindowTab): string {
  const key = windowKeyOf(tab)
  return key === "program" ? "This window" : windowRegistry[key].label
}

export function WindowSlot({ render }: { readonly render: () => ReactNode }): ReactNode {
  return render()
}

type Props = ComponentPropsWithoutRef<"div"> & {
  readonly name: string
  readonly resetKey?: string
  readonly render: () => ReactNode
  readonly guardLoader?: () => Promise<GuardModule>
}

// p: 0 = healthy, 1 = caught (flush before componentDidCatch), 2 = fallback shown; n: remount attempt key.
type State = { readonly p: 0 | 1 | 2; readonly n: number }

function FallbackView({ name, onReopen }: { readonly name: string; readonly onReopen: () => void }) {
  return (
    <div className="placeholder-view chunk-load-failed" data-window-error-view="true">
      <p role="alert" data-window-error>{`${name} could not be shown.`}</p>
      <button type="button" className="button-inverted" data-action="reopen-failed-window" onClick={onReopen}>Open again</button>
    </div>
  )
}

export class WindowErrorBoundary extends Component<Props, State> {
  override state: State = { p: 0, n: 0 }
  private r = false
  private dead = false

  static getDerivedStateFromError(): Partial<State> {
    return { p: 1 }
  }

  override componentDidUpdate(prev: Props): void {
    if (prev.resetKey !== this.props.resetKey) {
      this.r = false
      if (this.state.p) this.setState(s => ({ p: 0, n: s.n + 1 }))
    }
  }

  override componentWillUnmount(): void {
    this.dead = true
  }

  override componentDidCatch(error: unknown): void {
    logSafely(this.props.name, error, this.props.guardLoader)
    if (this.dead) return
    if (!this.r) {
      this.r = true
      this.setState(s => ({ p: 0, n: s.n + 1 }))
      return
    }
    this.setState({ p: 2 })
  }

  private readonly reopen = (): void => {
    this.r = false
    this.setState(s => ({ p: 0, n: s.n + 1 }))
  }

  override render(): ReactNode {
    const { name, resetKey: _, render, guardLoader: __, ...divProps } = this.props
    const { p, n } = this.state
    return (
      <div data-window-name={name} {...divProps}>
        {p === 1 ? null : p === 2 ? <FallbackView name={name} onReopen={this.reopen} /> : <WindowSlot key={n} render={render} />}
      </div>
    )
  }
}

/** Catches unmount-cleanup throws (window close/split move) and optional popup/aside throws without blanking sibling windows. */
export class WindowTeardownGuard extends Component<{ readonly name: string; readonly fallback?: boolean; readonly fallbackClassName?: string; readonly fallbackStyle?: CSSProperties; readonly resetKey?: unknown; readonly children?: ReactNode }, { readonly broken: boolean }> {
  override state = { broken: false }
  static getDerivedStateFromError(): { readonly broken: boolean } {
    return { broken: true }
  }
  override componentDidUpdate(prev: { readonly resetKey?: unknown; readonly children?: ReactNode }): void {
    if (this.state.broken && ((!prev.children && this.props.children) || prev.resetKey !== this.props.resetKey)) {
      this.setState({ broken: false })
    }
  }
  override componentDidCatch(error: unknown): void {
    logSafely(this.props.name, error)
  }
  private readonly reopen = (): void => {
    this.setState({ broken: false })
  }
  override render(): ReactNode {
    if (!this.props.children) return null
    if (!this.state.broken) return this.props.children
    if (!this.props.fallback) return null
    return <div className={this.props.fallbackClassName ?? "window-body"} style={this.props.fallbackStyle} data-window-name={this.props.name}><FallbackView name={this.props.name} onReopen={this.reopen} /></div>
  }
}

/** Lazily registers the per-Window UI event error logger so event errors log cleanly without touching windows. */
export function useWindowEventGuard(ref: RefObject<HTMLElement | null>): void {
  useEffect(() => {
    const win = ref.current?.ownerDocument.defaultView
    if (!win) return
    let cancelled = false
    let stop: (() => void) | undefined
    void loadGuard().then(
      m => { if (!cancelled) stop = m.acquireWindowEventGuard(win) },
      () => undefined,
    )
    return () => { cancelled = true; stop?.() }
  }, [ref])
}

/** Suppress React's raw caught-error console dump for window boundaries (which already log window.<Name> without content). */
export function handleCaughtRootError(error: unknown, info: { readonly errorBoundary?: unknown }): void {
  if (info.errorBoundary instanceof WindowErrorBoundary || info.errorBoundary instanceof WindowTeardownGuard) return
  logSafely("shell", error)
}
