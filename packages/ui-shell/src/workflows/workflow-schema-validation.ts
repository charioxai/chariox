// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Ajv, type ErrorObject } from "ajv"

// A compiled schema registers its $id with the instance, so every check gets its own and the same schema can be checked again.
const createAjv = () => new Ajv({
  allErrors: true,
  strict: false,
  validateSchema: true,
})

type WorkflowSchemaValidationResult =
  | { readonly ok: true }
  | { readonly ok: false; readonly message: string }

export function validateWorkflowSchemaDraft7(schema: unknown): WorkflowSchemaValidationResult {
  try {
    createAjv().compile(schema as boolean | Record<string, unknown>)
    return { ok: true }
  } catch (error) {
    return {
      ok: false,
      message: error instanceof Error ? error.message : "schema is not valid JSON Schema Draft 7",
    }
  }
}

export function validateWorkflowPayloadDraft7(schema: unknown, payload: unknown): WorkflowSchemaValidationResult {
  try {
    const validate = createAjv().compile(schema as boolean | Record<string, unknown>)
    const valid = validate(payload)
    if (valid) {
      return { ok: true }
    }
    return {
      ok: false,
      message: formatAjvErrors(validate.errors),
    }
  } catch (error) {
    return {
      ok: false,
      message: error instanceof Error ? error.message : "schema is not valid JSON Schema Draft 7",
    }
  }
}

function formatAjvErrors(errors: readonly ErrorObject[] | null | undefined): string {
  if (!errors?.length) {
    return "payload does not match schema"
  }
  return errors.slice(0, 3).map((error) => {
    const path = error.instancePath || "/"
    return `${path} ${error.message ?? "does not match schema"}`
  }).join("; ")
}
