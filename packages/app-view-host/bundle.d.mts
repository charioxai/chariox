// SPDX-License-Identifier: AGPL-3.0-only
export function canonical(value: unknown): string
export function base64(bytes: Uint8Array): string
export function unbase64(text: string, maxBytes?: number): Uint8Array<ArrayBuffer>
export function digest(bytes: BufferSource): Promise<string>
export function signingBytes(manifest: unknown, inventory: unknown): Uint8Array<ArrayBuffer>
export function encodeView(source: { readonly schema: string; readonly rootId: string; readonly script: string; readonly style: string }): Uint8Array<ArrayBuffer>
export function verifiedSourcePayload(source: unknown): string | null
export function verifyViewControls(bundle: unknown, trust: unknown): Promise<{ readonly manifest: unknown; readonly inventory: unknown; readonly entry: string; readonly expected: { readonly path: string; readonly size: number; readonly digest: string } | undefined }>
export function verifyViewBytes(controls: unknown, entry: string, bytes: Uint8Array, trust: unknown): Promise<Readonly<{ readonly schema: string; readonly rootId: string; readonly script: string; readonly style: string }>>
