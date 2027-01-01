import {
  assert,
  baseConfig,
  buildServer,
  promptFromInvocationInput,
  publicationConfigFromKernelRecord,
  test,
  type WorkflowPublicationConfig,
} from "../index.test-support.js"
import { publicationViewerPage } from "../publication-viewer.js"

test("HTTP V1 keeps GET address-bar and POST form/API invocation on one trigger", async () => {
  const inputs: unknown[] = []
  const { app } = buildServer({
    ...baseConfig,
    transport: "human_http",
    route: "/",
    methods: ["GET", "POST"],
    parser: { kind: "query_params" },
    mode: "async",
  }, {
    invokeWorkflow: async (invocation) => {
      inputs.push(invocation.input)
      return {
        accepted: true,
        workflow_run: {
          id: `run-${inputs.length}`,
          status: "Completed",
          final_output: { message: `done-${inputs.length}` },
        },
      }
    },
  })
  try {
    const viewer = await app.inject({ method: "GET", url: "/", headers: { accept: "text/html" } })
    assert.equal(viewer.statusCode, 200)
    assert.match(viewer.body, /class="publication-viewer/)
    assert.equal(inputs.length, 0)

    const addressBar = await app.inject({
      method: "GET",
      url: "/?prompt=review%20this",
      headers: { accept: "text/html" },
    })
    assert.equal(addressBar.statusCode, 200)
    assert.equal(promptFromInvocationInput(inputs[0]), "review this")

    const form = await app.inject({
      method: "POST",
      url: "/.well-known/chariox/publication/human-http/invoke",
      headers: { "content-type": "application/json" },
      payload: { prompt: "ship it", artifacts: [] },
    })
    assert.equal(form.statusCode, 200)
    assert.equal(promptFromInvocationInput(inputs[1]), "ship it")
  } finally {
    await app.close()
  }
})

test("reading a published address never starts its workflow", async () => {
  const inputs: unknown[] = []
  const deps = { invokeWorkflow: async (invocation: { input: unknown }) => {
    inputs.push(invocation.input)
    return { accepted: true, workflow_run: { id: `run-${inputs.length}`, status: "Completed", final_output: { message: "done" } } }
  } }
  const root = buildServer({ ...baseConfig, transport: "human_http", route: "/", methods: ["GET", "POST"], parser: { kind: "query_params" }, mode: "async" }, deps)
  const own = buildServer({ ...baseConfig, transport: "human_http", route: "/run", methods: ["GET"], parser: { kind: "query_params" }, mode: "async" }, deps)
  try {
    for (const accept of [undefined, "*/*", "application/json", "text/html"]) {
      for (const url of ["/", "/?", "/?prompt=", "/?prompt=%20", "/?utm_source=share", "/?fbclid=abc", "/?prompt=&detail=one"]) {
        const page = await root.app.inject({ method: "GET", url, headers: accept ? { accept } : {} })
        assert.equal(page.statusCode, 200)
        assert.match(page.body, /class="publication-viewer/, `GET ${url} for ${accept} shows the page`)
      }
    }
    for (const [server, url] of [[root, "/"], [root, "/?prompt=review"], [own, "/run"], [own, "/run?prompt=review"]] as const) {
      const head = await server.app.inject({ method: "HEAD", url })
      assert.deepEqual([head.statusCode, head.body], [200, ""])
    }
    for (const [server, url] of [[root, "/?prompt=review"], [own, "/run"]] as const) for (const name of ["sec-purpose", "purpose"]) {
      const ahead = await server.app.inject({ method: "GET", url, headers: { [name]: "prefetch" } })
      assert.deepEqual([ahead.statusCode, ahead.headers["cache-control"]], [503, "no-store"])
    }
    assert.deepEqual(inputs, [])

    assert.equal((await root.app.inject({ method: "GET", url: "/?prompt=review" })).statusCode, 200)
    assert.equal((await own.app.inject({ method: "GET", url: "/run" })).statusCode, 200)
    assert.equal(inputs.length, 2, "a question at the root and a route of its own still start the workflow")
  } finally {
    await root.app.close()
    await own.app.close()
  }
})

test("only an input the workflow reads starts it from the root address", async () => {
  const inputs: unknown[] = []
  const deps = { invokeWorkflow: async (invocation: { input: unknown }) => { inputs.push(invocation.input); return { accepted: true } } }
  const config = { ...baseConfig, transport: "human_http", route: "/", mode: "async" } as const
  const json = buildServer({ ...config, parser: { kind: "json" } }, deps)
  const campaign = buildServer({ ...config, parser: { kind: "query_params" }, input_schema: { type: "object", properties: { utm_source: { type: "string" } } } }, deps)
  try {
    assert.match((await json.app.inject("/?ref=newsletter")).body, /class="publication-viewer/)
    assert.deepEqual(inputs, [])
    await campaign.app.inject("/?utm_source=share")
    assert.deepEqual(inputs.map(input => ({ ...input as object })), [{ utm_source: "share" }])
  } finally {
    await json.app.close()
    await campaign.app.close()
  }
})

test("a publication's methods are GET and POST, however its file writes them", async () => {
  let started = 0
  const deps = { invokeWorkflow: async () => { started++; return { accepted: true } } }
  for (const methods of [["GET", "HEAD"], ["get", "GET", "post"], ["HEAD"]]) {
    const { app } = buildServer({ ...baseConfig, transport: "human_http", route: "/", methods: methods as never, parser: { kind: "query_params" }, mode: "async" }, deps)
    try {
      const head = await app.inject({ method: "HEAD", url: "/?prompt=review" })
      assert.deepEqual([head.statusCode, head.body, started], [200, "", 0], methods.join())
      assert.match((await app.inject("/")).body, /class="publication-viewer/)
      assert.equal(started, 0)
      assert.equal((await app.inject("/?prompt=review")).statusCode, 200)
      assert.equal(started, 1, methods.join())
      started = 0
    } finally { await app.close() }
  }
})

test("HTTP V1 retains supported request parsers", async () => {
  const cases: Array<{
    config: WorkflowPublicationConfig
    request: { method: "GET" | "POST"; url: string; payload?: Record<string, unknown>; headers?: Record<string, string> }
    prompt: string
  }> = [{
    config: { ...baseConfig, transport: "human_http", route: "/prompt/:prompt", methods: ["GET"], parser: { kind: "path_template", template: "/prompt/:prompt" } },
    request: { method: "GET", url: "/prompt/path-value" },
    prompt: "path-value",
  }, {
    config: { ...baseConfig, transport: "human_http", route: "/invoke", methods: ["POST"], parser: { kind: "json" } },
    request: { method: "POST", url: "/invoke", headers: { "content-type": "application/json" }, payload: { prompt: "json-value" } },
    prompt: "json-value",
  }]
  for (const candidate of cases) {
    let prompt: string | null = null
    const { app } = buildServer(candidate.config, {
      invokeWorkflow: async (invocation) => {
        prompt = promptFromInvocationInput(invocation.input)
        return { accepted: true, workflow_run: { id: "run-parser", status: "Completed" } }
      },
    })
    try {
      const response = await app.inject({
        method: candidate.request.method,
        url: candidate.request.url,
        ...(candidate.request.payload ? { payload: candidate.request.payload } : {}),
        ...(candidate.request.headers ? { headers: candidate.request.headers } : {}),
      })
      assert.equal(response.statusCode, 200)
      assert.equal(prompt, candidate.prompt)
    } finally {
      await app.close()
    }
  }
})

test("the viewer contains only the HTTP adapter and internal SSE progress", () => {
  const html = publicationViewerPage({
    ...baseConfig,
    transport: "human_http",
    methods: ["GET", "POST"],
  })
  assert.match(html, /invokeHumanHttp/)
  assert.match(html, /EventSource/)
})
