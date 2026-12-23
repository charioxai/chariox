// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: Mirror2FontStyle CSSOM resource hydration updates nested CSS rules
// (CSS Nesting inside CSSStyleRule, CSSNestedDeclarations, nested @media, @keyframes) and preserves
// loaded @font-face instances inside grouping rules (@layer / @media / @supports).
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2-fonts.ts')],
  bundle: true, format: 'iife', globalName: 'FontsMod', write: false,
})

test('MP-08/MP-10 Row 1449: Mirror2FontStyle hydrates nested CSS rules and preserves @font-face inside grouping rules', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div id="root"></div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(async () => {
    const fontBlobUrl = URL.createObjectURL(FontsMod.mirror2AbsentFont())
    const secondFontBlobUrl = URL.createObjectURL(FontsMod.mirror2AbsentFont())
    const placeholderUrl = 'blob:https://viewer.invalid/00000000-0000-0000-0000-000000000001'
    const hydratedHeroUrl = 'blob:https://viewer.invalid/00000000-0000-0000-0000-000000000002'
    const hydratedBadgeUrl = 'blob:https://viewer.invalid/00000000-0000-0000-0000-000000000003'
    const hydratedTrailingUrl = 'blob:https://viewer.invalid/00000000-0000-0000-0000-000000000004'
    const hydratedLayeredUrl = 'blob:https://viewer.invalid/00000000-0000-0000-0000-000000000005'
    const hydratedMediaUrl = 'blob:https://viewer.invalid/00000000-0000-0000-0000-000000000006'
    const hydratedSupportsUrl = 'blob:https://viewer.invalid/00000000-0000-0000-0000-000000000007'
    const hydratedKeyframeUrl = 'blob:https://viewer.invalid/00000000-0000-0000-0000-000000000008'

    document.getElementById('root').innerHTML = `
      <div class="card">
        <div class="hero"></div>
        <div class="badge"></div>
      </div>
      <div class="layered-hero"></div>
      <div class="media-hero"></div>
      <div class="supports-hero"></div>
      <div class="trailing"><div class="inner"></div></div>
    `
    const byFamily = family => [...document.fonts].find(f => f.family.replace(/^['"]|['"]$/g, '') === family) ?? null

    // Case 1: Top-level + @layer + @media + @supports + nested CSSStyleRule + nested @media.
    const style1 = document.createElement('style')
    document.head.appendChild(style1)
    const fs1 = new FontsMod.Mirror2FontStyle(style1)
    const raw1 = `
      @font-face { font-family: "TopFace"; src: url("mr:r1"); }
      @layer base {
        @font-face { font-family: "LayeredFace"; src: url("mr:r1"); }
        .layered-hero { background-image: url("mr:r5"); }
      }
      @media screen {
        @font-face { font-family: "MediaFace"; src: url("mr:r1"); }
        .media-hero { background-image: url("mr:r6"); }
      }
      @supports (display: block) {
        @font-face { font-family: "SupportsFace"; src: url("mr:r1"); }
        .supports-hero { background-image: url("mr:r7"); }
      }
      .card {
        color: rgb(10, 20, 30);
        background-image: url("mr:r4");
        .hero { background-image: url("mr:r2"); }
        @media (min-width: 1px) {
          .badge { background-image: url("mr:r3"); }
        }
      }
    `
    let hydrated = false
    const resolve1 = text => text
      .replaceAll('mr:r1', fontBlobUrl)
      .replaceAll('mr:r2', hydrated ? hydratedHeroUrl : placeholderUrl)
      .replaceAll('mr:r3', hydrated ? hydratedBadgeUrl : placeholderUrl)
      .replaceAll('mr:r4', hydrated ? hydratedTrailingUrl : placeholderUrl)
      .replaceAll('mr:r5', hydrated ? hydratedLayeredUrl : placeholderUrl)
      .replaceAll('mr:r6', hydrated ? hydratedMediaUrl : placeholderUrl)
      .replaceAll('mr:r7', hydrated ? hydratedSupportsUrl : placeholderUrl)

    fs1.set(raw1)
    fs1.paint(resolve1)
    const topBefore = byFamily('TopFace')
    const layeredBefore = byFamily('LayeredFace')
    const mediaBefore = byFamily('MediaFace')
    const supportsBefore = byFamily('SupportsFace')
    await Promise.all([topBefore.load(), layeredBefore.load(), mediaBefore.load(), supportsBefore.load()])
    const sheet1Before = style1.sheet

    hydrated = true
    fs1.paint(resolve1)

    const topAfter = byFamily('TopFace')
    const layeredAfter = byFamily('LayeredFace')
    const mediaAfter = byFamily('MediaFace')
    const supportsAfter = byFamily('SupportsFace')

    const case1 = {
      sameSheet: sheet1Before === style1.sheet,
      topPreserved: topBefore === topAfter && topAfter?.status === 'loaded',
      layeredPreserved: layeredBefore === layeredAfter && layeredAfter?.status === 'loaded',
      mediaPreserved: mediaBefore === mediaAfter && mediaAfter?.status === 'loaded',
      supportsPreserved: supportsBefore === supportsAfter && supportsAfter?.status === 'loaded',
      cardBg: getComputedStyle(document.querySelector('.card')).backgroundImage,
      heroBg: getComputedStyle(document.querySelector('.hero')).backgroundImage,
      badgeBg: getComputedStyle(document.querySelector('.badge')).backgroundImage,
      layeredBg: getComputedStyle(document.querySelector('.layered-hero')).backgroundImage,
      mediaBg: getComputedStyle(document.querySelector('.media-hero')).backgroundImage,
      supportsBg: getComputedStyle(document.querySelector('.supports-hero')).backgroundImage,
    }
    style1.remove()

    // Case 2: Trailing CSSNestedDeclarations and @keyframes hydrate cleanly in place without staying on placeholder.
    const style2 = document.createElement('style')
    document.head.appendChild(style2)
    const fs2 = new FontsMod.Mirror2FontStyle(style2)
    const raw2 = `
      @font-face { font-family: "NestedDeclFace"; src: url("mr:r1"); }
      .trailing {
        .inner { color: rgb(1, 2, 3); }
        background-image: url("mr:r4");
      }
      @keyframes shimmer {
        from { background-image: url("mr:r8"); }
        to { opacity: 1; }
      }
    `
    let h2 = false
    const resolve2 = text => text
      .replaceAll('mr:r1', fontBlobUrl)
      .replaceAll('mr:r4', h2 ? hydratedTrailingUrl : placeholderUrl)
      .replaceAll('mr:r8', h2 ? hydratedKeyframeUrl : placeholderUrl)
    fs2.set(raw2)
    fs2.paint(resolve2)
    const sheet2Before = style2.sheet
    h2 = true
    fs2.paint(resolve2)
    const case2 = {
      sameSheet: sheet2Before === style2.sheet,
      trailingBg: getComputedStyle(document.querySelector('.trailing')).backgroundImage,
      keyframeCss: style2.sheet.cssRules[2].cssText,
    }
    style2.remove()

    // Case 3: A second @font-face hydrating its own src updates and loads cleanly.
    const style3 = document.createElement('style')
    document.head.appendChild(style3)
    const fs3 = new FontsMod.Mirror2FontStyle(style3)
    const raw3 = `
      @font-face { font-family: "FirstFace"; src: url("mr:r1"); }
      @font-face { font-family: "SecondFace"; src: url("mr:r9"); }
    `
    let h3 = false
    const resolve3 = text => text
      .replaceAll('mr:r1', fontBlobUrl)
      .replaceAll('mr:r9', h3 ? secondFontBlobUrl : placeholderUrl)
    fs3.set(raw3)
    fs3.paint(resolve3)
    const firstBefore = byFamily('FirstFace')
    await firstBefore.load()
    h3 = true
    fs3.paint(resolve3)
    const firstAfter = byFamily('FirstFace')
    const secondAfter = byFamily('SecondFace')
    let secondLoaded = false
    try { await secondAfter.load(); secondLoaded = secondAfter.status === 'loaded' } catch { secondLoaded = false }
    const case3 = {
      firstStatus: firstAfter?.status,
      secondLoaded,
      secondSrcCss: style3.sheet.cssRules[1].cssText,
    }
    style3.remove()

    // Case 4: LOSSY_CSSOM guard still falls back to textContent when nested rule has empty longhand from var() shorthand.
    const style4 = document.createElement('style')
    document.head.appendChild(style4)
    const fs4 = new FontsMod.Mirror2FontStyle(style4)
    const raw4 = `
      @font-face { font-family: "LossyFace"; src: url("mr:r1"); }
      .lossy-wrap {
        .icon { mask: var(--un-icon) no-repeat; mask-size: 100% 100%; background-image: url("mr:r2"); }
      }
    `
    let h4 = false
    const resolve4 = text => text
      .replaceAll('mr:r1', fontBlobUrl)
      .replaceAll('mr:r2', h4 ? hydratedHeroUrl : placeholderUrl)
    fs4.set(raw4)
    fs4.paint(resolve4)
    h4 = true
    fs4.paint(resolve4)
    const case4 = {
      hasVarMask: style4.textContent.includes('var(--un-icon)') && style4.textContent.includes(hydratedHeroUrl),
    }
    style4.remove()

    URL.revokeObjectURL(fontBlobUrl)
    URL.revokeObjectURL(secondFontBlobUrl)
    return {
      case1,
      case2,
      case3,
      case4,
      hydratedHeroUrl, hydratedBadgeUrl, hydratedTrailingUrl,
      hydratedLayeredUrl, hydratedMediaUrl, hydratedSupportsUrl, hydratedKeyframeUrl, secondFontBlobUrl,
    }
  })

  assert.equal(out.case1.sameSheet, true)
  assert.equal(out.case1.topPreserved, true, 'top-level @font-face must stay preserved and loaded')
  assert.equal(out.case1.layeredPreserved, true, '@font-face inside @layer must stay preserved and loaded')
  assert.equal(out.case1.mediaPreserved, true, '@font-face inside @media must stay preserved and loaded')
  assert.equal(out.case1.supportsPreserved, true, '@font-face inside @supports must stay preserved and loaded')
  assert.ok(out.case1.cardBg.includes(out.hydratedTrailingUrl), `outer .card with nested rules must hydrate (${out.case1.cardBg})`)
  assert.ok(out.case1.heroBg.includes(out.hydratedHeroUrl), `nested .hero must hydrate (${out.case1.heroBg})`)
  assert.ok(out.case1.badgeBg.includes(out.hydratedBadgeUrl), `nested @media .badge must hydrate (${out.case1.badgeBg})`)
  assert.ok(out.case1.layeredBg.includes(out.hydratedLayeredUrl), `@layer .layered-hero must hydrate (${out.case1.layeredBg})`)
  assert.ok(out.case1.mediaBg.includes(out.hydratedMediaUrl), `@media .media-hero must hydrate (${out.case1.mediaBg})`)
  assert.ok(out.case1.supportsBg.includes(out.hydratedSupportsUrl), `@supports .supports-hero must hydrate (${out.case1.supportsBg})`)
  assert.equal(out.case2.sameSheet, true)
  assert.ok(out.case2.trailingBg.includes(out.hydratedTrailingUrl), `trailing CSSNestedDeclarations must hydrate (${out.case2.trailingBg})`)
  assert.ok(out.case2.keyframeCss.includes(out.hydratedKeyframeUrl), `@keyframes rule must hydrate (${out.case2.keyframeCss})`)
  assert.equal(out.case3.secondLoaded, true, `hydrated second @font-face must load (${JSON.stringify(out.case3)})`)
  assert.ok(out.case3.secondSrcCss.includes(out.secondFontBlobUrl))
  assert.equal(out.case4.hasVarMask, true, 'LOSSY_CSSOM nested var() shorthand must preserve shorthand via full-sheet fallback')
})
