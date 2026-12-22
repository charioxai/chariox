// MP-08 / MP-11: human desktop commands share kernel authority and transport.
type ComputerClient = { send<T>(request: unknown): Promise<T> }
type Transport = ComputerClient & { currentClient?(): ComputerClient }
export function createComputerCommandController(deps: {client: Transport; appendNotice(message: string): void}) {
  return {async handle(args: string[]): Promise<void> {
    const [op, ...rest] = args
    if (!["start", "state", "takeover", "release", "type"].includes(op ?? "") || (op !== "type" && rest.length) || (op === "type" && !rest.length)) throw new Error("Usage: /computer start|state|takeover|release|type <text>")
    const selected = () => deps.client.currentClient?.() ?? deps.client
    const client = selected()
    const send = async (command: object) => {
      const response = await client.send<{KernelBrowser?:{result?:Record<string, unknown>};Error?:{message?:string}}>({KernelBrowser:{command:{op:"computer", command}}})
      if (client !== selected()) throw new Error("Kernel changed during desktop command; refresh desktop state.")
      const kb = response && typeof response === "object" && Object.prototype.hasOwnProperty.call(response, "KernelBrowser")
        ? response.KernelBrowser
        : undefined
      const err = response && typeof response === "object" && Object.prototype.hasOwnProperty.call(response, "Error")
        ? response.Error
        : undefined
      if (!kb?.result || typeof kb.result !== "object" || Array.isArray(kb.result)) {
        throw new Error(typeof err?.message === "string" && err.message ? err.message : "Desktop command failed.")
      }
      return kb.result
    }
    if (op === "start" || op === "state") {
      const state = await send({op})
      deps.appendNotice(`Desktop ${state.surface_id} · generation ${state.generation} · ${state.width}×${state.height}`)
      return
    }
    const state = await send({op:"state"})
    if (typeof state.surface_id !== "string" || !state.surface_id.trim() || typeof state.generation !== "string" || !state.generation.trim()) {
      throw new Error("Desktop is unavailable; start it first.")
    }
    const target = {surface_id:state.surface_id, generation:state.generation}
    await send(op === "type" ? {op:"input",target,input:{kind:"text",text:rest.join(" ")}} : {op,target})
    deps.appendNotice(op === "release" ? "Desktop released to agents." : op === "type" ? "Text sent; agent desktop input is paused." : "Desktop taken over; agent desktop input is paused.")
  }}
}
