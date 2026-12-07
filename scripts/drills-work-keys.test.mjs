import assert from "node:assert/strict"
import { readdirSync, readFileSync } from "node:fs"
import { join, relative } from "node:path"
import { test } from "node:test"
import { fileURLToPath } from "node:url"

const repoRoot = fileURLToPath(new URL("..", import.meta.url))

function listMjs(dir) {
  const out = []
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name)
    if (entry.isDirectory()) {
      if (entry.name === "benchmarks" || entry.name === "node_modules") continue
      out.push(...listMjs(full))
    } else if (entry.isFile() && entry.name.endsWith(".mjs")) {
      out.push(full)
    }
  }
  return out.sort()
}

function findLegacyWireWorkKeyViolations(relPath, source) {
  const violations = []
  const lines = source.split("\n")
  const readsWireWork = source.includes("agent_work")

  for (let index = 0; index < lines.length; index++) {
    const line = lines[index]
    const trimmed = line.trim()
    if (trimmed.startsWith("//") || trimmed.startsWith("*")) continue

    // SQLite `agent_tasks` / `agent_wakes` rows intentionally keep `task_id` and `state="done"` on disk.
    const isSqliteLine = /\b(?:SELECT|INSERT|UPDATE)\b/.test(line) && /\bagent_(?:tasks|wakes|inbox)\b/.test(line)

    if (!isSqliteLine && /\bagent_work\b/.test(line)) {
      if (/\.\s*task_id\b/.test(line)) {
        violations.push(`${relPath}:${index + 1}: agent_work entry reads legacy .task_id (use .work_id)`)
      }
      if (/state\s*[!=]==?\s*['"]done['"]|\[\s*['"]done['"]/.test(line)) {
        violations.push(`${relPath}:${index + 1}: agent_work entry checks legacy "done" state (use "completed")`)
      }
    }

    if (!isSqliteLine && /\bagent_wakes\b/.test(line) && /\.\s*task_id\b/.test(line)) {
      violations.push(`${relPath}:${index + 1}: agent_wakes entry reads legacy .task_id (use .work_id)`)
    }

    if (/\bwaiting_events\b/.test(line) && /\btask_id\s*:/.test(line)) {
      violations.push(`${relPath}:${index + 1}: waiting_events entry uses legacy task_id (use work_id)`)
    }

    if (readsWireWork && !isSqliteLine) {
      if (/\b(?:task|settled|t)\??\.state\s*[!=]==?\s*['"]done['"]/.test(line)) {
        violations.push(`${relPath}:${index + 1}: wire work state compares against legacy "done" (use "completed")`)
      }
      if (/\[[^\]]*['"]done['"][^\]]*\]\.includes\(\s*(?:settled|task|t)\??\.state\s*\)/.test(line)) {
        violations.push(`${relPath}:${index + 1}: wire work state list checks legacy "done" (use "completed")`)
      }
      if (/timedWakes\[\d+\]\.task_id\b/.test(line)) {
        violations.push(`${relPath}:${index + 1}: wire wake reads legacy .task_id (use .work_id)`)
      }
      if (/assert\(\s*s1\s*===\s*['"]done['"]/.test(line)) {
        violations.push(`${relPath}:${index + 1}: wire work settlement asserts legacy "done" (use "completed")`)
      }
    }

    if (isSqliteLine && /\btask\.task_id\b/.test(line) && readsWireWork) {
      violations.push(`${relPath}:${index + 1}: passes undefined wire task.task_id into SQLite query (use task.work_id)`)
    }
  }

  return violations
}

test("drill scripts use protocol-1023 work_id and completed instead of legacy wire task_id and done", () => {
  const files = [
    ...listMjs(join(repoRoot, "apps/cli/scripts")),
    ...listMjs(join(repoRoot, "scripts/drills")),
    ...listMjs(join(repoRoot, "scripts/e2e-stack")),
  ]
  const violations = []
  for (const file of files) {
    const rel = relative(repoRoot, file)
    if (rel === "scripts/drills/work-vocabulary.mjs") continue
    violations.push(...findLegacyWireWorkKeyViolations(rel, readFileSync(file, "utf8")))
  }
  assert.deepEqual(violations, [], `legacy wire task/done keys found in drill scripts:\n${violations.join("\n")}`)
})

test("the guard catches optional-chaining and list forms of the legacy wire keys", () => {
  const legacy = [
    "const task=snapshot.agent_work?.find(task=>task.task_id===id)",
    "if(status.ok&&task?.state!=='done')return false",
    "row.ok=task?.state==='done'",
    "const open=(session.agent_work ?? []).filter(task => !['done', 'cancelled'].includes(task.state))",
    "const open=(session.agent_work ?? []).filter(task => !['cancelled', 'done'].includes(task?.state))",
  ]
  for (const line of legacy) {
    const source = `const work=snapshot.agent_work\n${line}\n`
    assert.notDeepEqual(findLegacyWireWorkKeyViolations("sample.mjs", source), [], line)
  }
  const current = "const task=snapshot.agent_work?.find(task=>task.work_id===id); if(task?.state!=='completed')return false"
  assert.deepEqual(findLegacyWireWorkKeyViolations("sample.mjs", current), [])
})
