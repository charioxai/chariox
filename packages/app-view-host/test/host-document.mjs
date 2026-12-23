// Builds a static App host document from the six host runtime modules without esbuild,
// the same way Cloud's build bundles host.mjs into renderHostDocument().
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { renderHostDocument } from '../document.mjs';

const pkgRoot = fileURLToPath(new URL('..', import.meta.url));

export async function buildHostHtml(policy) {
  const order = ['bundle.mjs', 'call-bridge.mjs', 'bootstrap.mjs', 'link-reporter.mjs', 'document.mjs', 'host.mjs'];
  const chunks = ['(() => {', 'const __m = {};'];
  for (const file of order) {
    let src = await readFile(join(pkgRoot, file), 'utf8');
    const exports = [];
    src = src.replace(/import\s*\{([^}]+)\}\s*from\s*'([^']+)';/g, (_, names, spec) => `const {${names}} = __m[${JSON.stringify(spec.replace(/^\.\//, ''))}];`);
    src = src.replace(/^export\s+(async\s+function|function|const)\s+(\w+)/gm, (_, kind, name) => {
      exports.push(name);
      return `${kind} ${name}`;
    });
    chunks.push(`__m[${JSON.stringify(file)}] = (() => {\n${src}\nreturn { ${exports.join(', ')} };\n})();`);
  }
  chunks.push('})();');
  return renderHostDocument(chunks.join('\n').replace(/<\/script/gi, '<\\/script'), policy);
}

export const hostPolicyOf = html => /<meta http-equiv="Content-Security-Policy" content="([^"]+)">/.exec(html)?.[1];
