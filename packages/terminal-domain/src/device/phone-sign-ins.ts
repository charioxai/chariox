// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person signs in their other devices with this phone, at the phone's own screen. The machine checks the PIN itself.
import type { SignInsCommand, SignInsPermission, SignInsResult, SignedInDevice, WaitingDevice } from "@chariox/kernel-client/device"
import type { OutlineKernel } from "../navigator/outline.js"
import { deviceRefusal } from "./kernel-device.js"

export const phoneSignInsMinimumProtocolVersion = 1084

export function kernelSignsInDevices(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= phoneSignInsMinimumProtocolVersion
}

export interface PhoneSignInsState {
  readonly permission: SignInsPermission
  readonly pinConfigured: boolean
  readonly devices: readonly SignedInDevice[]
}

export interface PhoneSignIns {
  status(): Promise<PhoneSignInsState>
  showCode(code: string): Promise<WaitingDevice>
  /** Answers the device that may collect its sign-in now. */
  approve(code: string, pin: string): Promise<string>
  refuse(code: string): Promise<void>
  allow(pin: string): Promise<void>
  disallow(): Promise<void>
  signOut(id: string): Promise<void>
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)

export function startPhoneSignIns(send: (request: Record<string, unknown>) => Promise<unknown>): PhoneSignIns {
  const ask = async <K extends SignInsResult["kind"]>(command: SignInsCommand, kind: K): Promise<SignInsResult & { readonly kind: K }> => {
    const reply = await send({ Device: { command: { op: "sign_ins", ...command } } })
    const result = isRecord(reply) && isRecord(reply.Device) && isRecord(reply.Device.result) ? reply.Device.result.sign_ins : undefined
    if (!isRecord(result) || result.kind !== kind) throw new Error("This phone gave an unexpected answer. Nothing more was done.")
    return result as unknown as SignInsResult & { readonly kind: K }
  }
  return {
    status: async () => {
      const { permission, pin_configured, devices } = await ask({ action: "status" }, "state")
      return { permission, pinConfigured: pin_configured, devices }
    },
    showCode: async code => (await ask({ action: "show_code", code }, "waiting")).waiting,
    approve: async (code, pin) => (await ask({ action: "approve", code, pin }, "approved")).device,
    refuse: async code => { await ask({ action: "refuse", code }, "refused") },
    allow: async pin => { await ask({ action: "allow", pin }, "done") },
    disallow: async () => { await ask({ action: "disallow" }, "done") },
    signOut: async id => { await ask({ action: "sign_out", id }, "done") },
  }
}

/**
 * Why a request did not work. `unsure`: it was sent and no answer came, so it may have worked.
 * `noAnswer`: nobody said yes or no, so asking again can help.
 */
export function phoneSignInsRefusal(error: unknown): { readonly notLinked: boolean; readonly unsure: boolean; readonly noAnswer: boolean; readonly text: string } {
  const { code, text } = deviceRefusal(error, "This phone did not answer. Nothing was approved.")
  return { notLinked: code === "sign_ins_not_linked", unsure: code === "sign_ins_unsure", noAnswer: code === null || ["sign_ins_unsure", "sign_ins_offline", "sign_ins_server_down"].includes(code), text }
}
