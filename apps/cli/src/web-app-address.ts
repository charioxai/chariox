import { closeSync, constants as fsConstants, fstatSync, openSync, readFileSync, readdirSync } from "node:fs"
import { hostname } from "node:os"
import { join } from "node:path"
import { kernelHomes, runningKernels } from "./kernel-unix-client.js"

const maxCloudStateBytes = 256 * 1024

type SignedInKernel = { readonly home: string; readonly kernelId: string; readonly origin: string; readonly savedAtMs: number }

function webOrigin(value: unknown): string | undefined {
  if (typeof value !== "string" || !URL.canParse(value)) return undefined
  const url = new URL(value)
  return (url.protocol === "https:" || url.protocol === "http:") && url.hostname ? url.origin : undefined
}

/** The Cloud a kernel is signed in to, from the state the kernel saves at enrollment. That file also holds its credentials: only the address leaves this function. */
function signedInKernel(home: string, kernelId: string): SignedInKernel | undefined {
  let fd: number
  try { fd = openSync(join(home, "kernels", kernelId, "cloud-relay.json"), fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK) }
  catch { return undefined }
  try {
    const file = fstatSync(fd)
    if (!file.isFile() || file.size > maxCloudStateBytes) return undefined
    const state = JSON.parse(readFileSync(fd, "utf8")) as { profile?: { api_url?: unknown; kernel_unlinked?: unknown } | null } | null
    const origin = state?.profile?.kernel_unlinked === true ? undefined : webOrigin(state?.profile?.api_url)
    return origin ? { home, kernelId, origin, savedAtMs: file.mtimeMs } : undefined
  } catch { return undefined }
  finally { closeSync(fd) }
}

function signedInKernels(): SignedInKernel[] {
  return kernelHomes().flatMap(home => {
    try {
      return readdirSync(join(home, "kernels"), { withFileTypes: true })
        .filter(entry => entry.isDirectory())
        .flatMap(entry => signedInKernel(home, entry.name) ?? [])
    } catch { return [] }
  })
}

/** Where a person uses Chariox. Setup ends with the same words for the machine it has just connected. */
export function webAppSentence(): string {
  const signedIn = signedInKernels()
  const running = runningKernels()
  const ready = signedIn.filter(kernel => running.some(({ home, kernelId }) => home === kernel.home && kernelId === kernel.kernelId))
  if (ready.length) {
    const pages = [...new Set(ready.map(kernel => `${kernel.origin}/terminal`))].sort()
    return `Chariox is ready on ${hostname()}. Open ${pages.join(" or ")} in your browser.`
  }
  const latest = signedIn.sort((left, right) => right.savedAtMs - left.savedAtMs)[0]
  if (latest) return `Open ${latest.origin}/terminal in your browser.`
  return "No Chariox address was found on this computer. Run Chariox Setup to connect it."
}
