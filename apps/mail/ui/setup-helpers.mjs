/**
 * Normalizes an email address into a kernel-valid App account name matching
 * `apps/kernel/src/runtime/state/app_account_runtime.rs::account_name`:
 * 1..=32 ASCII lowercase letters, digits, or `-`.
 */
export function normalizeAccountSlug(email) {
  const cleaned = String(email ?? '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 32)
    .replace(/-+$/, '');
  return cleaned || 'mail-account';
}

export function formatAccountGrantCommand(email, discovery) {
  if (!discovery?.imap?.host || !discovery?.smtp?.host) return null;
  const acctSlug = normalizeAccountSlug(email);
  return `/app account grant <mail-installation-id> ${acctSlug} mail-secret <vault-entry-id> --allow write --auth-kind secret --tcp-endpoint ${discovery.imap.host}:${discovery.imap.port} --tcp-endpoint ${discovery.smtp.host}:${discovery.smtp.port}`;
}
