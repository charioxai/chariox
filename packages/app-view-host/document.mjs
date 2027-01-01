// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { allowedOriginsOf, base64, verifiedSourcePayload } from './bundle.mjs';
import { bootstrap, assemble } from './bootstrap.mjs';
import { LINK_REPORTER_HASH } from './link-reporter.mjs';
import { fontStylesheetHref, readThemePayload, themeStylesheetHref } from './call-bridge.mjs';

// Let Apps handle native submit events. Both host and App policies forbid form destinations.
export const SANDBOX = 'allow-scripts allow-forms';
export const PERMISSIONS = "camera 'none'; microphone 'none'; geolocation 'none'; display-capture 'none'; payment 'none'; usb 'none'; serial 'none'; bluetooth 'none'; hid 'none'; fullscreen 'none'";
// `origins` are the hosts a trusted App's window may reach (kernel-decided tier); an untrusted App gets none.
const resourcesFor = origins => {
  const reach = origins.map(origin => ' ' + origin).join('');
  return "default-src 'none'; connect-src " + (reach ? reach.slice(1) : "'none'") + "; frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; style-src data: blob:; img-src data: blob:" + reach + "; font-src data: blob:" + reach + "; media-src data: blob:" + reach;
};
const resources = resourcesFor([]);
// Do not add a nonce or hash here: it would disable unsafe-inline and block the
// child's independently hashed scripts under the inherited policy.
export const HOST_CSP = resources + "; script-src 'unsafe-inline' 'wasm-unsafe-eval'";
// The trusted-App host lets its frame inherit https reach; each App document then narrows it to the
// exact origins the kernel sent. Untrusted Apps never use this host (AV1 keeps HOST_CSP).
export const TRUSTED_HOST_CSP = resourcesFor(['https:']) + "; script-src 'unsafe-inline' 'wasm-unsafe-eval'";


const encoder = new TextEncoder();
const bootstrapScript = '(' + bootstrap.toString() + ')();';
const assemblyScript = '(' + assemble.toString() + ')();';
async function scriptHash(text) {
  return "'sha256-" + base64(new Uint8Array(await crypto.subtle.digest('SHA-256', encoder.encode(text)))) + "'";
}
let staticScriptHashes = null;
function getStaticScriptHashes() {
  if (!staticScriptHashes) {
    const pending = Promise.all([scriptHash(bootstrapScript), scriptHash(assemblyScript)]).catch(error => {
      if (staticScriptHashes === pending) staticScriptHashes = null;
      throw error;
    });
    staticScriptHashes = pending;
  }
  return staticScriptHashes;
}

export async function renderAppDocument(source, allowedOrigins = [], theme = null, options = null) {
  const deliverScriptViaPort = options?.deliverScriptViaPort === true;
  // A frame inside an App's page obeys that page's rules too, so an App signed by Chariox that shows emails needs the link reporter allowed here.
  const reporter = options?.reportsLinks === true ? ' ' + LINK_REPORTER_HASH : '';
  const [[bootstrapHash, assemblyHash], appHash] = await Promise.all([getStaticScriptHashes(), scriptHash(source.script)]);
  const cleanTheme = theme ? readThemePayload(theme) : null;
  const htmlAttr = cleanTheme
    ? ' data-chariox-theme="' + cleanTheme.base + '"' + (cleanTheme.look ? ' data-chariox-look="' + cleanTheme.look + '"' : '')
    : '';
  const themeLink = cleanTheme ? '<link id="chariox-theme-sheet" rel="stylesheet" href="' + themeStylesheetHref(cleanTheme) + '">' : '';
  const fontHref = cleanTheme ? fontStylesheetHref(cleanTheme) : null;
  const fontLink = fontHref ? '<link id="chariox-font-sheet" rel="stylesheet" href="' + fontHref + '">' : '';
  if (deliverScriptViaPort) {
    if (!/^[a-z][a-z0-9_-]{0,63}$/.test(source.rootId)) throw new Error('Invalid self-contained App view source');
    const csp = resourcesFor(allowedOriginsOf(allowedOrigins)) + '; script-src ' + bootstrapHash + ' ' + appHash + reporter + " 'wasm-unsafe-eval'";
    const css = 'html,body{margin:0;width:100%;height:100%;overflow:hidden}#' + source.rootId + '{width:100%;height:100%}' + source.style;
    const styleLink = '<link rel="stylesheet" href="data:text/css;base64,' + base64(encoder.encode(css)) + '">';
    return '<!doctype html><html' + htmlAttr + '><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="' + csp
      + '"><meta name="referrer" content="no-referrer"><meta name="x-dns-prefetch-control" content="off">' + fontLink + themeLink + styleLink + '<script>' + bootstrapScript
      + '</script></head><body><div id="' + source.rootId + '"></div></body></html>';
  }
  const csp = resourcesFor(allowedOriginsOf(allowedOrigins)) + '; script-src ' + bootstrapHash + ' ' + assemblyHash + ' ' + appHash + reporter + " 'wasm-unsafe-eval'";
  const payload = verifiedSourcePayload(source) ?? base64(encoder.encode(JSON.stringify(source)));
  return '<!doctype html><html' + htmlAttr + '><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="' + csp
    + '"><meta name="referrer" content="no-referrer"><meta http-equiv="x-dns-prefetch-control" content="off">' + fontLink + themeLink + '<script>' + bootstrapScript
    + '</script></head><body><script type="application/octet-stream" id="app-source">' + payload + '</script><script>' + assemblyScript + '</script></body></html>';
}

export function renderHostDocument(runtimeScript, policy = HOST_CSP) {
  if (/<\/script/i.test(runtimeScript)) throw new Error('Host runtime must escape HTML raw-text boundaries');
  if (policy !== HOST_CSP && policy !== TRUSTED_HOST_CSP) throw new Error('Unknown App host policy');
  return '<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="' + policy
    + '"><meta name="referrer" content="no-referrer"><meta http-equiv="x-dns-prefetch-control" content="off"><link rel="stylesheet" href="data:text/css,html%2Cbody%2Ciframe%7Bmargin%3A0%3Bborder%3A0%3Bwidth%3A100%25%3Bheight%3A100%25%3Boverflow%3Ahidden%3Bbackground%3Atransparent%7Dhtml%2Cbody%7Bcolor-scheme%3Alight%20dark%7Diframe%7Bdisplay%3Ablock%7D"></head><body><script>'
    + runtimeScript + '</script></body></html>';
}
