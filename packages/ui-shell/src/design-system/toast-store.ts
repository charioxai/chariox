// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { create } from "zustand"

export type ToastTone = "success" | "error" | "warning" | "info"

export type ToastItem = {
  readonly id: string
  readonly tone: ToastTone
  readonly message: string
  readonly duration: number
}

type ToastState = {
  readonly items: readonly ToastItem[]
  readonly add: (item: Omit<ToastItem, "id">) => void
  readonly dismiss: (id: string) => void
}

const maxTimeoutMs = 2_147_483_647
const toastTimers = new Map<string, ReturnType<typeof setTimeout>>()

function clearToastTimer(id: string): void {
  const timer = toastTimers.get(id)
  if (timer !== undefined) {
    clearTimeout(timer)
    toastTimers.delete(id)
  }
}

export const useToastStore = create<ToastState>((set) => ({
  items: [],
  add(item) {
    const id = `toast-${Date.now()}-${Math.random().toString(36).slice(2)}`
    const toast: ToastItem = { id, ...item }
    set((s) => ({ items: [...s.items, toast] }))
    if (Number.isFinite(toast.duration) && toast.duration > 0) {
      const delayMs = Math.min(toast.duration, maxTimeoutMs)
      const timer = setTimeout(() => {
        toastTimers.delete(id)
        set((s) => ({ items: s.items.filter((t) => t.id !== id) }))
      }, delayMs)
      toastTimers.set(id, timer)
    }
  },
  dismiss(id) {
    clearToastTimer(id)
    set((s) => ({ items: s.items.filter((t) => t.id !== id) }))
  },
}))

// Imperative API — call from anywhere without a hook
export function toast(
  message: string,
  options: { tone?: ToastTone; duration?: number } = {},
): void {
  useToastStore.getState().add({
    tone: options.tone ?? "info",
    message,
    duration: options.duration ?? 4000,
  })
}

toast.success = (message: string, opts?: { duration?: number }) =>
  toast(message, { tone: "success", ...opts })

toast.error = (message: string, opts?: { duration?: number }) =>
  toast(message, { tone: "error", duration: 0, ...opts })

toast.warning = (message: string, opts?: { duration?: number }) =>
  toast(message, { tone: "warning", ...opts })
