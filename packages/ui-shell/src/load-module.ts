// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** recover a failed asset fetch before module evaluation.
 * A fresh URL avoids the browser's cached failed module-map entry. */
export async function loadModule<T = unknown>(url: string, load: (url: string) => Promise<T> = url => import(/* @vite-ignore */ url), wait: (ms: number) => Promise<void> = ms => new Promise(resolve => setTimeout(resolve, ms))): Promise<T> {
  for (let attempt = 0; ; attempt++) {
    try {
      const hash = url.indexOf("#"), address = hash < 0 ? url : url.slice(0, hash), fragment = hash < 0 ? "" : url.slice(hash)
      return await load(attempt ? `${address}${address.includes("?") ? "&" : "?"}load_retry=${attempt}${fragment}` : url)
    } catch (error) {
      const fetchFailure = error instanceof TypeError && /Failed to fetch dynamically imported module|Importing a module script failed|error loading dynamically imported module/i.test(error.message)
      if (!fetchFailure || attempt >= 2) throw error
      await wait(500 * (attempt + 1))
    }
  }
}
