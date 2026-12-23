const states = new Set(['Starting','Running','Parked','Ended','starting','running','parked','ended','failed','error'])
const variants = new Set(['ProviderRun','ProviderRunLaunched','ProviderRunLaunchAccepted','Agent','AgentSpawned','SessionCreated','Error','ProviderRunNotFound'])
const publicId = value => typeof value === 'string' && /^[a-zA-Z0-9_-]{1,128}$/.test(value) ? value : null
const isPlainRecord = value => Boolean(value && typeof value === 'object' && !Array.isArray(value))
const own = (record, key) => isPlainRecord(record) && Object.hasOwn(record, key) ? record[key] : undefined
export function publicProviderRun(run) {
  const id = own(run, 'id')
  const state = own(run, 'state')
  const serverUrl = own(run, 'runtime_mcp_server_url')
  const authToken = own(run, 'runtime_mcp_auth_token')
  return {id:publicId(id),state:states.has(state)?state:null,
    runtime_mcp_bound:Boolean(typeof serverUrl === 'string' && serverUrl && typeof authToken === 'string' && authToken)}
}
export function publicRuntimeResponse(value) {
  const variant = isPlainRecord(value) ? [...variants].find(key => Object.hasOwn(value,key)) : undefined
  const body = variant ? value[variant] : value
  const nested = own(body, 'provider_run')
  return {variant:variant??'unknown',provider_run:publicProviderRun(nested ?? body)}
}
export function publicRuntimeDiagnostic(value) {return JSON.stringify(publicRuntimeResponse(value))}
