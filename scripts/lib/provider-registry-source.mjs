// Parses `PROVIDERS` from apps/kernel/src/provider/descriptors.rs and renders
// fixtures/provider-registry.json plus <!-- provider-registry:start/end --> doc blocks.
export const DESCRIPTORS_PATH = 'apps/kernel/src/provider/descriptors.rs'
export const REGISTRY_FIXTURE_PATH = 'fixtures/provider-registry.json'
export const CLIS_FIXTURE_PATH = 'fixtures/provider-clis.json'
export const REGENERATE_COMMAND = 'pnpm provider-registry:generate'
export const DOC_BLOCK_START = '<!-- provider-registry:start -->'
export const DOC_BLOCK_END = '<!-- provider-registry:end -->'

function stripRustComments(source) {
  let out = ''
  let i = 0
  while (i < source.length) {
    if (source.startsWith('//', i)) {
      const nl = source.indexOf('\n', i)
      i = nl < 0 ? source.length : nl
      continue
    }
    if (source.startsWith('/*', i)) {
      let depth = 1
      let j = i + 2
      while (j < source.length && depth > 0) {
        if (source.startsWith('/*', j)) { depth += 1; j += 2 }
        else if (source.startsWith('*/', j)) { depth -= 1; j += 2 }
        else { if (source[j] === '\n') out += '\n'; j += 1 }
      }
      if (depth !== 0) throw new Error(`${DESCRIPTORS_PATH}: unclosed block comment`)
      i = j
      continue
    }
    if (source[i] === '"') {
      let j = i + 1
      while (j < source.length) {
        if (source[j] === '\\') j += 2
        else if (source[j] === '"') { j += 1; break }
        else j += 1
      }
      out += source.slice(i, j)
      i = j
      continue
    }
    out += source[i]
    i += 1
  }
  return out
}

function findMatchingDelimiter(text, openIndex, openChar, closeChar) {
  if (text[openIndex] !== openChar) {
    throw new Error(`${DESCRIPTORS_PATH}: expected ${openChar} at offset ${openIndex}`)
  }
  let depth = 0
  let i = openIndex
  while (i < text.length) {
    if (text[i] === '"') {
      i += 1
      while (i < text.length) {
        if (text[i] === '\\') i += 2
        else if (text[i] === '"') { i += 1; break }
        else i += 1
      }
      continue
    }
    if (text[i] === openChar) depth += 1
    else if (text[i] === closeChar) {
      depth -= 1
      if (depth === 0) return i
    }
    i += 1
  }
  throw new Error(`${DESCRIPTORS_PATH}: unclosed ${openChar}`)
}

function collectStructBodies(text, structName) {
  const bodies = []
  const pattern = new RegExp(`\\b${structName}\\s*\\{`, 'g')
  let cursor = 0
  while (cursor < text.length) {
    pattern.lastIndex = cursor
    const match = pattern.exec(text)
    if (!match) break
    const openBrace = match.index + match[0].length - 1
    const closeBrace = findMatchingDelimiter(text, openBrace, '{', '}')
    bodies.push(text.slice(openBrace + 1, closeBrace))
    cursor = closeBrace + 1
  }
  return bodies
}

function parseStringField(body, fieldName, context) {
  const match = new RegExp(`\\b${fieldName}\\s*:\\s*"((?:\\\\.|[^"\\\\])*)"`).exec(body)
  if (!match) throw new Error(`${DESCRIPTORS_PATH}: ${context} is missing string field ${fieldName}`)
  const value = JSON.parse(`"${match[1]}"`)
  if (!value) throw new Error(`${DESCRIPTORS_PATH}: ${context}.${fieldName} must not be empty`)
  return value
}

function parseBoolField(body, fieldName, context) {
  const match = new RegExp(`\\b${fieldName}\\s*:\\s*(true|false)\\b`).exec(body)
  if (!match) throw new Error(`${DESCRIPTORS_PATH}: ${context} is missing boolean field ${fieldName}`)
  return match[1] === 'true'
}

export function parseProviderDescriptors(rustSource) {
  if (typeof rustSource !== 'string' || !rustSource.trim()) {
    throw new Error(`${DESCRIPTORS_PATH}: missing source`)
  }
  const code = stripRustComments(rustSource)
  const header = /\bconst\s+PROVIDERS\s*:\s*\[\s*ProviderDescriptor\s*;\s*(\d+)\s*\]\s*=\s*\[/.exec(code)
  if (!header) {
    throw new Error(`${DESCRIPTORS_PATH}: could not find const PROVIDERS: [ProviderDescriptor; N]`)
  }
  const declaredCount = Number(header[1])
  const arrayOpen = header.index + header[0].length - 1
  const arrayClose = findMatchingDelimiter(code, arrayOpen, '[', ']')
  const arrayBody = code.slice(arrayOpen + 1, arrayClose)
  const descriptorBodies = collectStructBodies(arrayBody, 'ProviderDescriptor')
  if (descriptorBodies.length !== declaredCount) {
    throw new Error(`${DESCRIPTORS_PATH}: declared ${declaredCount} PROVIDERS entries but parsed ${descriptorBodies.length}`)
  }

  const seenIds = new Set()
  const providers = descriptorBodies.map((body, index) => {
    const context = `PROVIDERS[${index}]`
    const id = parseStringField(body, 'id', context)
    if (seenIds.has(id)) throw new Error(`${DESCRIPTORS_PATH}: duplicate provider id ${id}`)
    seenIds.add(id)
    const display_name = parseStringField(body, 'display_name', context)
    const backendsMatch = /\bbackends\s*:\s*&\s*\[/.exec(body)
    if (!backendsMatch) throw new Error(`${DESCRIPTORS_PATH}: ${context} is missing backends slice`)
    const backendsOpen = backendsMatch.index + backendsMatch[0].length - 1
    const backendsClose = findMatchingDelimiter(body, backendsOpen, '[', ']')
    const backendBodies = collectStructBodies(body.slice(backendsOpen + 1, backendsClose), 'ProviderBackend')
    if (backendBodies.length === 0) {
      throw new Error(`${DESCRIPTORS_PATH}: ${context}.backends must not be empty`)
    }
    const backends = backendBodies.map((backendBody, backendIndex) => ({
      id: parseStringField(backendBody, 'id', `${context}.backends[${backendIndex}]`),
      label: parseStringField(backendBody, 'label', `${context}.backends[${backendIndex}]`),
    }))
    const hosts_third_party_models = parseBoolField(body, 'hosts_third_party_models', context)
    return {
      id,
      display_name,
      backends,
      hosts_third_party_models,
    }
  })

  return { providers }
}

export function formatProviderRegistryJson(registry) {
  return `${JSON.stringify(registry, null, 2)}\n`
}

export function renderProviderRegistryDocBlock(registry) {
  const rows = registry.providers.map((provider) => {
    const backends = provider.backends
      .map((backend) => `\`${backend.id}\` (${backend.label})`)
      .join(', ')
    return `| ${provider.display_name} | \`${provider.id}\` | ${backends} |`
  })
  return [
    DOC_BLOCK_START,
    '| Provider | ID | Launch backends |',
    '| --- | --- | --- |',
    ...rows,
    DOC_BLOCK_END,
  ].join('\n')
}

export function refreshProviderRegistryDocBlocks(markdown, registry) {
  const rendered = renderProviderRegistryDocBlock(registry)
  let cursor = 0
  let out = ''
  while (cursor < markdown.length) {
    const start = markdown.indexOf(DOC_BLOCK_START, cursor)
    if (start < 0) {
      const strayEnd = markdown.indexOf(DOC_BLOCK_END, cursor)
      if (strayEnd >= 0) {
        throw new Error(`unexpected ${DOC_BLOCK_END} without matching ${DOC_BLOCK_START}`)
      }
      out += markdown.slice(cursor)
      break
    }
    const end = markdown.indexOf(DOC_BLOCK_END, start + DOC_BLOCK_START.length)
    if (end < 0) {
      throw new Error(`unclosed ${DOC_BLOCK_START} (missing ${DOC_BLOCK_END})`)
    }
    const nestedStart = markdown.indexOf(DOC_BLOCK_START, start + DOC_BLOCK_START.length)
    if (nestedStart >= 0 && nestedStart < end) {
      throw new Error(`nested ${DOC_BLOCK_START} before ${DOC_BLOCK_END}`)
    }
    out += markdown.slice(cursor, start) + rendered
    cursor = end + DOC_BLOCK_END.length
  }
  return out
}

const CLI_SEMVER_PATTERN = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/

function lineOfJsonKey(text, key) {
  const escaped = JSON.stringify(key).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const match = new RegExp(`^\\s*${escaped}\\s*:`, 'm').exec(text)
  if (!match) return 1
  return text.slice(0, match.index).split('\n').length
}

function validateProviderCliEntryShape(entry) {
  if (!entry || typeof entry !== 'object' || Array.isArray(entry)) {
    return 'entry must be a JSON object'
  }
  if (entry.install === 'not-npm') {
    if (typeof entry.comment !== 'string' || !entry.comment.trim()) {
      return 'non-npm entry must include a non-empty "comment"'
    }
    return null
  }
  if (typeof entry.package !== 'string' || !entry.package.trim()) {
    return 'npm entry must include a non-empty "package" (or {"install": "not-npm", "comment": "..."})'
  }
  if (typeof entry.binary !== 'string' || !entry.binary.trim()) {
    return 'npm entry must include a non-empty "binary"'
  }
  if (typeof entry.version !== 'string' || !CLI_SEMVER_PATTERN.test(entry.version)) {
    return 'npm entry must include a pinned semver "version"'
  }
  if (entry.version_output !== undefined && (typeof entry.version_output !== 'string' || !entry.version_output.includes('{version}'))) {
    return '"version_output" must be a string containing "{version}"'
  }
  return null
}

export function validateProviderClisManifest(clisText, registry) {
  if (clisText === null) {
    return [{
      file: CLIS_FIXTURE_PATH,
      line: 1,
      what: `missing provider CLI manifest ${CLIS_FIXTURE_PATH}; add an entry for every provider in ${DESCRIPTORS_PATH}`,
    }]
  }
  let parsed
  try {
    parsed = JSON.parse(clisText)
  } catch (error) {
    return [{
      file: CLIS_FIXTURE_PATH,
      line: 1,
      what: `invalid JSON in ${CLIS_FIXTURE_PATH}: ${error.message}; fix ${CLIS_FIXTURE_PATH} so every provider in ${DESCRIPTORS_PATH} has an entry`,
    }]
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    return [{
      file: CLIS_FIXTURE_PATH,
      line: 1,
      what: `${CLIS_FIXTURE_PATH} must be a JSON object keyed by provider id from ${DESCRIPTORS_PATH}`,
    }]
  }

  const findings = []
  const registeredIds = new Set(registry.providers.map((provider) => provider.id))

  for (const id of registeredIds) {
    if (!Object.prototype.hasOwnProperty.call(parsed, id)) {
      findings.push({
        file: CLIS_FIXTURE_PATH,
        line: 1,
        what: `missing provider CLI entry for "${id}" from ${DESCRIPTORS_PATH}; add "${id}" ({package, binary, version} or {"install": "not-npm", "comment": "..."}) to ${CLIS_FIXTURE_PATH}`,
      })
      continue
    }
    const shapeError = validateProviderCliEntryShape(parsed[id])
    if (shapeError) {
      findings.push({
        file: CLIS_FIXTURE_PATH,
        line: lineOfJsonKey(clisText, id),
        what: `invalid entry for provider "${id}" in ${CLIS_FIXTURE_PATH}: ${shapeError}; fix "${id}" in ${CLIS_FIXTURE_PATH}`,
      })
    }
  }

  for (const id of Object.keys(parsed)) {
    if (!registeredIds.has(id)) {
      findings.push({
        file: CLIS_FIXTURE_PATH,
        line: lineOfJsonKey(clisText, id),
        what: `unknown provider "${id}" not in ${DESCRIPTORS_PATH}; remove "${id}" from ${CLIS_FIXTURE_PATH}`,
      })
    }
  }

  return findings
}
