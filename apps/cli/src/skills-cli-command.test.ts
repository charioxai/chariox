import assert from "node:assert/strict"
import test from "node:test"
import { CommandFailure, guideText, parseArguments } from "./agent-command-table.js"
import { runAgentVerb } from "./agent-verbs.js"
import { parseRequestBody } from "./kernels-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"

test("Row 193/194: chariox skills list parses flags and appears in the agent guide", () => {
  const parsed = parseArguments("skills list", ["--project", "proj-1", "--kernel", "nelpx", "--timeout", "30", "--socket", "/tmp/k.sock"])
  assert.equal(parsed.flags.get("--project"), "proj-1")
  assert.equal(parsed.flags.get("--kernel"), "nelpx")
  assert.equal(parsed.flags.get("--timeout"), "30")
  assert.equal(parsed.flags.get("--socket"), "/tmp/k.sock")
  assert.match(guideText(), /chariox skills list/)
})

test("Row 193/194: chariox skills list returns names, versions, file counts, and file manifests without contents", async () => {
  const seen: Record<string, unknown>[] = []
  const kernel = await startFakeKernel((socket, frame) => {
    seen.push(frame.request)
    if ("SkillsV2" in frame.request) {
      replyWith(socket, frame, {
        response: {
          SkillsV2: {
            result: {
              kind: "catalog",
              revision: 7,
              skills: [
                {
                  skill: {
                    id: "skill-audit",
                    name: "audit-helper",
                    scope: { kind: "chariox" },
                    package_id: null,
                    description: "Audit files",
                    short_description: null,
                    default_state: "auto",
                    state_override: null,
                    digest: "sha256:abc",
                    declared_version: "1.2.0",
                    files: [
                      { path: "SKILL.md", sha256: "111", bytes: 420, executable: false },
                      { path: "scripts/check.sh", sha256: "222", bytes: 128, executable: true },
                    ],
                    provenance: { kind: "manual" },
                    compatibility_notes: [],
                  },
                  effective_state: "auto",
                  project_override: null,
                  delivery: { kind: "chariox" },
                  also_in_provider: null,
                },
              ],
              packages: [],
              native: [],
              metadata_budget_percent: 2,
            },
          },
        },
      })
      return
    }
    replyWith(socket, frame, { error: { code: "unexpected", message: "unexpected", retryable: false } })
  })

  const stdout: string[] = []
  const origLog = console.log
  const prevExitCode = process.exitCode
  process.exitCode = undefined
  console.log = (...args: unknown[]) => { stdout.push(args.map(String).join(" ")) }
  try {
    const handled = await runAgentVerb(["skills", "list", "--project", "proj-42", "--socket", kernel.path])
    assert.equal(handled, true)
    assert.equal(process.exitCode ?? 0, 0)
  } finally {
    console.log = origLog
    process.exitCode = prevExitCode
    await kernel.close()
  }

  assert.deepEqual(seen, [{ SkillsV2: { action: "catalog", project_id: "proj-42", agent_id: null } }])
  const payload = JSON.parse(stdout.join("\n")) as {
    revision: number
    skills: Array<{
      id: string
      name: string
      declared_version: string | null
      effective_state: string
      digest: string
      file_count: number
      files: Array<{ path: string; bytes: number; sha256: string; executable: boolean }>
    }>
  }
  assert.equal(payload.revision, 7)
  assert.equal(payload.skills.length, 1)
  assert.equal(payload.skills[0]!.name, "audit-helper")
  assert.equal(payload.skills[0]!.declared_version, "1.2.0")
  assert.equal(payload.skills[0]!.file_count, 2)
  assert.deepEqual(payload.skills[0]!.files, [
    { path: "SKILL.md", sha256: "111", bytes: 420, executable: false },
    { path: "scripts/check.sh", sha256: "222", bytes: 128, executable: true },
  ])
  assert.equal("body" in payload.skills[0]!, false, "manifest listing must not include skill contents")
})

test("Row 195: retired legacy skill request names fail with a one-line replacement hint", () => {
  assert.throws(
    () => parseRequestBody(JSON.stringify({ ListSkills: { workspace_id: null } })),
    (error: unknown) =>
      error instanceof CommandFailure
      && error.code === "usage"
      && !error.message.includes("\n")
      && error.message.includes("ListSkills")
      && error.message.includes("chariox skills list")
      && error.message.includes("SkillsV2"),
  )
  assert.throws(
    () => parseRequestBody(JSON.stringify({ GetSkill: { skill_id: "x" } })),
    (error: unknown) =>
      error instanceof CommandFailure
      && error.code === "usage"
      && !error.message.includes("\n")
      && error.message.includes("GetSkill")
      && error.message.includes("SkillsV2"),
  )
})
