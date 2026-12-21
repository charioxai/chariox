// These requests wait for a human, and sudo can also wait for an idle agent.
// The kernel owns expiry/revocation. Replaying can duplicate the authorization.
export function waitsForKernelAuthorization(request: unknown): boolean {
  if (typeof request !== "object" || request === null || Array.isArray(request)) return false
  if (Object.hasOwn(request, "CopyProviderAccountFromKernel")) return true
  if (
    Object.hasOwn(request, "RequestKernelAccess")
    || Object.hasOwn(request, "RequestKernelSudo")
    || Object.hasOwn(request, "ExtendKernelSudo")
  ) return true
  if (!Object.hasOwn(request, "SubmitPrompt")) return false
  const submission = (request as { SubmitPrompt?: unknown }).SubmitPrompt
  return typeof submission === "object" && submission !== null && !Array.isArray(submission)
    && Object.hasOwn(submission, "prompt") && typeof (submission as { prompt?: unknown }).prompt === "string"
    && /^\/sudo(?:\s|$)/u.test(((submission as { prompt: string }).prompt).trimStart())
}
