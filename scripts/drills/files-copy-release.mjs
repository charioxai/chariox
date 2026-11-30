// Row 778: an agent's copy to another kernel of the owner ends with verified bytes, or at once with
// what to do. Run under a private systemd unit with a clean environment and an approved Codex account:
//   node scripts/drills/files-copy-release.mjs --state-root ~/.chariox/dev/<task>/drill --evidence-dir <dir> \
//     --kernel-binary <kernel> --relay-binary <relay> --codex-profile-path <codex home>
// A copy to a kernel of an older release is refused at once (unit tests: machine_files and
// machine_files_tools release_tests); this harness drives only kernels of the current release.
import assert from "node:assert/strict"
import { createHash, randomBytes } from "node:crypto"
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { getSessionHistoryOutlineRequest } from "../../packages/kernel-client/dist/ipc-recall-requests.js"
import { createDrill, until } from "./orchestration-acceptance-support.mjs"

const flags = new Map()
for (let i = 2; i < process.argv.length; i += 2) flags.set(process.argv[i], process.argv[i + 1])
flags.set("--provider", "codex")
const drill = await createDrill(flags, { kernelEnvironment: { CHARIOX_ROOM_AGENT_TOOLS: "1" } })
const { a, b, room, record, save } = drill
const digest = path => createHash("sha256").update(readFileSync(path)).digest("hex")

try {
  // The 11-29 pair: a two-file pins folder of 88 bytes, and a folder of many small files.
  const pins = join(a.dir, "work", "pins"), tree = join(a.dir, "work", "tree")
  mkdirSync(pins); mkdirSync(tree)
  writeFileSync(join(pins, "a.pin"), "x".repeat(44)); writeFileSync(join(pins, "b.pin"), "y".repeat(44))
  for (let n = 0; n < 200; n++) writeFileSync(join(tree, `f${n}.bin`), randomBytes(16 * 1024))
  const landing = join(b.dir, "work")
  const results = {}
  for (const [label, source] of [["pins", pins], ["tree", tree]]) {
    const marker = `copy-${label}-${Date.now()}`
    const started = Date.now()
    await drill.submit(`Call the chariox.files.copy tool once with arguments {"source":{"path":"${source}"},"destination":{"machine":"${b.status.daemon_id}","folder":"${landing}"},"wait_seconds":300}. Then reply with ${marker} followed by the tool result's state and error, nothing else.`)
    await until(async () => {
      const prompt = (await drill.state()).prompt_states?.[room.agent]
      return !prompt?.active_prompt && !prompt?.queued_prompts?.length
    }, `${label} copy turn ends`, 420000)
    const outline = JSON.stringify(await a.rpc(getSessionHistoryOutlineRequest(room.id, [room.agent], 50, null, true)))
    const copied = existsSync(join(landing, label)) && readdirSync(source).every(name =>
      existsSync(join(landing, label, name)) && digest(join(landing, label, name)) === digest(join(source, name)))
    results[label] = {
      seconds: Math.round((Date.now() - started) / 1000),
      copied,
      zeroByteWait: /stayed unreachable/.test(outline),
    }
    record(`${label}-copy`, results[label])
  }
  save("results.json", results)
  for (const [label, result] of Object.entries(results)) {
    assert(result.copied, `${label} was not copied with its digests: ${JSON.stringify(result)}`)
  }
  record("files-copy-cells-pass")
} finally {
  await drill.cleanup()
}
