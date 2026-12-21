// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export function validateSliceResponseTarget(
  payload: Record<string, unknown>,
  sliceRef: string,
  action: string,
): void {
  const directRef = stringField(payload, "slice_ref") || stringField(payload, "slice_id")
  if (directRef && directRef !== sliceRef) {
    throw new Error(`machine ${action} slice ${directRef}, expected ${sliceRef}`)
  }
  validateSliceOperationTarget(objectRecord(payload.slice), sliceRef, action)
}

export function validateSliceOperationTarget(
  slice: Record<string, unknown>,
  fallbackRef: string,
  verb: string,
): void {
  const id = stringField(slice, "id")
  const name = stringField(slice, "name")
  if ((id || name) && id !== fallbackRef && name !== fallbackRef) {
    throw new Error(`machine ${verb} slice ${name || id}, expected ${fallbackRef}`)
  }
}

function objectRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : {}
}

function stringField(value: Record<string, unknown>, field: string): string {
  const candidate = value[field]
  return typeof candidate === "string" ? candidate : ""
}
