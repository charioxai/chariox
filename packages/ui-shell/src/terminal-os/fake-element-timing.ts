// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { TestContext } from "node:test"

/** The browser's element timing for a test's page, which draws nothing: `paint` shows what the page holds now. */
export function fakeElementTiming(t: TestContext, view: Window & typeof globalThis): { readonly paint: () => void } {
  const seen = new WeakSet<Element>()
  const shown: PerformanceEntry[] = []
  const observers = new Set<Observer>()
  class Observer {
    constructor(readonly heard: (list: { getEntries: () => PerformanceEntry[] }) => void) {}
    observe({ type }: { readonly type: string }) {
      if (type !== "element") return
      observers.add(this)
      if (shown.length > 0) queueMicrotask(() => { if (observers.has(this)) this.heard({ getEntries: () => [...shown] }) })
    }
    disconnect() { observers.delete(this) }
  }
  const real = Object.getOwnPropertyDescriptor(view, "PerformanceObserver")
  Object.defineProperty(view, "PerformanceObserver", { configurable: true, value: Observer })
  t.after(() => {
    if (real) Object.defineProperty(view, "PerformanceObserver", real)
    else Reflect.deleteProperty(view, "PerformanceObserver")
  })
  return {
    paint: () => {
      const fresh = [...view.document.querySelectorAll("[elementtiming]")].filter(element => !seen.has(element)).map(element => {
        seen.add(element)
        // As in the browser, an entry names its element only while that is on the page.
        return { identifier: element.getAttribute("elementtiming"), renderTime: view.performance.now(), get element() { return element.isConnected ? element : null } } as unknown as PerformanceEntry
      })
      if (fresh.length === 0) return
      shown.push(...fresh)
      for (const observer of [...observers]) observer.heard({ getEntries: () => fresh })
    },
  }
}
