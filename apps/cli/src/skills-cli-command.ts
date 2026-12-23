import { CommandFailure, familyUsageOf, helpOf, parseArguments, wantsHelp } from "./agent-command-table.js"
import type { SendRequest } from "./kernel-files.js"
import { reportFailure, withAgentKernel } from "./kernels-command.js"

const SKILLS_VERBS = ["list"] as const
const DEFAULT_TIMEOUT_SECONDS = 30

interface WireSkillFileManifest {
  readonly path: string
  readonly sha256: string
  readonly bytes: number
  readonly executable: boolean
}

interface WireSkillProjection {
  readonly skill: {
    readonly id: string
    readonly name: string
    readonly scope: unknown
    readonly declared_version?: string | null
    readonly digest: string
    readonly files: readonly WireSkillFileManifest[]
  }
  readonly effective_state: string
}

interface WireSkillsCatalogResponse {
  readonly SkillsV2?: {
    readonly result?: {
      readonly kind?: string
      readonly revision?: number
      readonly skills?: readonly WireSkillProjection[]
    }
  }
}

function parseTimeout(value: string | true | undefined): number {
  if (value === undefined) return DEFAULT_TIMEOUT_SECONDS
  const seconds = Number(value)
  if (!Number.isFinite(seconds) || seconds <= 0) {
    throw new CommandFailure("usage", "--timeout needs a positive number of seconds")
  }
  return seconds
}

export async function runSkillsListRequest(
  { flags }: ReturnType<typeof parseArguments>,
  send: SendRequest,
) {
  const projectId = flags.get("--project") as string | undefined
  const response = await send({
    SkillsV2: {
      action: "catalog",
      project_id: projectId ?? null,
      agent_id: null,
    },
  }) as WireSkillsCatalogResponse
  const result = response?.SkillsV2?.result
  if (!result || result.kind !== "catalog" || !Array.isArray(result.skills) || typeof result.revision !== "number") {
    throw new CommandFailure("skills_response_invalid", "kernel returned no Skills v2 catalog; update Chariox")
  }
  const skills: readonly WireSkillProjection[] = result.skills
  return {
    revision: result.revision,
    skills: skills.map(entry => ({
      id: entry.skill.id,
      name: entry.skill.name,
      scope: entry.skill.scope,
      declared_version: entry.skill.declared_version ?? null,
      effective_state: entry.effective_state,
      digest: entry.skill.digest,
      file_count: entry.skill.files.length,
      files: entry.skill.files.map(file => ({
        path: file.path,
        sha256: file.sha256,
        bytes: file.bytes,
        executable: file.executable,
      })),
    })),
  }
}

export async function runSkillsCliCommand(argv: readonly string[]): Promise<boolean> {
  if (argv[0] !== "skills") return false
  const rest = argv.slice(1)
  const verb = SKILLS_VERBS.find(name => name === rest[0])
  if (wantsHelp(rest)) {
    console.log(verb ? helpOf(`skills ${verb}`) : familyUsageOf("skills", SKILLS_VERBS))
    return true
  }
  let kernel: string | undefined
  try {
    if (!verb) throw new CommandFailure("usage", familyUsageOf("skills", SKILLS_VERBS))
    const parsed = parseArguments(`skills ${verb}`, rest.slice(1))
    const { flags } = parsed
    kernel = flags.get("--kernel") as string | undefined
    const socket = flags.get("--socket") as string | undefined
    const timeoutSeconds = parseTimeout(flags.get("--timeout"))
    const result = await withAgentKernel({ kernel, socket, timeoutSeconds }, send => runSkillsListRequest(parsed, send))
    console.log(JSON.stringify(result))
  } catch (error) {
    reportFailure(error, kernel ?? null)
  }
  return true
}
