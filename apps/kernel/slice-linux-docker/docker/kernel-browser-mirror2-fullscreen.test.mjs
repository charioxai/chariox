// Row 2423: Mirror2 :fullscreen / ::backdrop CSS sanitization and UA state propagation.
import test from 'node:test';
import assert from 'node:assert/strict';
import { sanitizeMirrorCss } from './kernel-browser-mirror2-observer.mjs';

const rewrite = css => sanitizeMirrorCss(css, 'https://site.example/', () => null);

test('Row 2423: :fullscreen, :-webkit-full-screen, :-moz-full-screen rewrite to [chariox-fullscreen] while preserving ::backdrop', () => {
  assert.equal(
    rewrite('#player:fullscreen{background:#000}#player:fullscreen::backdrop{background:rgb(10,20,30)}'),
    '#player[chariox-fullscreen]{background:#000}#player[chariox-fullscreen]::backdrop{background:rgb(10,20,30)}'
  );
  assert.equal(
    rewrite('video:-webkit-full-screen,iframe:-moz-full-screen,:not(:fullscreen){display:block}'),
    'video[chariox-fullscreen],iframe[chariox-fullscreen],:not([chariox-fullscreen]){display:block}'
  );
});

test('Row 2423: escaped colons, comments, attribute values, and declarations containing :fullscreen stay literal', () => {
  const css = String.raw`/* :fullscreen */[data-x=":fullscreen"] .fs\:fullscreen::after{content:":fullscreen"}`;
  assert.equal(rewrite(css), css);
  const decl = '--mode:fullscreen;color:red';
  assert.equal(rewrite(decl), decl);
});
