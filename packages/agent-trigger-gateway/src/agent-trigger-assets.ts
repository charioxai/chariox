import type { FastifyInstance } from "fastify"
import { readFile, readdir } from "node:fs/promises"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

const types: Record<string, string> = { css: "text/css", woff2: "font/woff2", woff: "font/woff", ttf: "font/ttf" }

/** Serves the pages' scripts, styles and fonts below `prefix`, read once at start: no request names a file on this machine. */
export async function servePageAssets(app: FastifyInstance, prefix: string): Promise<void> {
  const assets = new Map<string, Buffer>()
  const read = async (path: string, below = ""): Promise<void> => {
    for (const file of await readdir(path, { withFileTypes: true })) {
      if (file.isDirectory()) await read(join(path, file.name), `${below}${file.name}/`)
      else assets.set(below + file.name, await readFile(join(path, file.name)))
    }
  }
  await read(join(dirname(fileURLToPath(import.meta.url)), "agent-trigger-assets"))
  app.get(prefix + "*", async (request, reply) => {
    const name = (request.params as { "*": string })["*"]
    const bytes = assets.get(name)
    if (!bytes) return reply.code(404).send({ error: "not found" })
    return reply.type(types[name.split(".").at(-1)!] ?? "text/javascript").send(bytes)
  })
}
