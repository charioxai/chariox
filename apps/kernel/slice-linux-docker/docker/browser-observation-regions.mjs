// MP-08/MP-10/MP-11: exact fill targets share the browser/desktop collector.
import { BrowserCdpClient } from './browser-controller-cdp.mjs';
import { measureBrowserProtection, measurePageProtection, pruneBrowserFillTargets } from './browser-protection-regions.mjs';
import { fileURLToPath } from 'node:url';
function finiteRect(rect) {
  return Array.isArray(rect) && rect.length === 4
    && rect.every((value) => typeof value === 'number' && Number.isFinite(value))
    && rect[2] >= 0 && rect[3] >= 0;
}

function finiteWindowBounds(bounds, viewport) {
  return Array.isArray(bounds) && bounds.length === 4
    && bounds.every((value) => typeof value === 'number' && Number.isFinite(value))
    && Array.isArray(viewport) && viewport.length === 2
    && viewport.every((value) => typeof value === 'number' && Number.isFinite(value) && value >= 0);
}

export async function locateBrowserRegions(targets,browser,values=[],{contentTarget=null,contentScale=1,onPlainField}={}) {
  const safeTargets=Array.isArray(targets)?targets:[];
  const safeValues=Array.isArray(values)?values:[];
  if(contentTarget&&(!Number.isFinite(contentScale)||contentScale<=0))throw Error('MP-11: invalid capture density');
  const policy={targets:safeTargets,values:safeValues,unknown:false};
  let pages;
  if(contentTarget) {
    const {connection,sessionId}=await browser.resolvePageTarget(contentTarget);
    const supplied=safeTargets.filter(t=>t&&t.target_id===contentTarget),tracked=[...(browser.fillTargets?.values()??[])].filter(t=>t&&t.target_id===contentTarget);
    const merged=supplied.map(t=>tracked.find(own=>own.node_ref===t.node_ref&&own.document_id===t.document_id)??t);
    for(const target of tracked)if(!merged.includes(target))merged.push(target);
    pages=[await measurePageProtection(connection,sessionId,contentTarget,{...policy,targets:merged},{includeHidden:true,onPlainField})];
    pruneBrowserFillTargets(browser,connection);
  } else pages=(await measureBrowserProtection(browser,policy)).pages;
  const regions=[];
  for(const page of Array.isArray(pages)?pages:[]) {
    if(!page)continue;
    const pageRegions=Array.isArray(page.regions)?page.regions:[];
    for(const rect of pageRegions)if(!finiteRect(rect))throw Error('MP-11: invalid protection region geometry');
    if(contentTarget) {if(page.dpr!==contentScale)throw Error('MP-11: capture density changed');regions.push(...pageRegions);continue;}
    if(!pageRegions.length)continue;
    if(page.dpr!==1)throw Error('MP-11: desktop placement requires AT-SPI');
    const bounds=page.window,viewport=page.viewport;
    if(!finiteWindowBounds(bounds,viewport))throw Error('MP-11: desktop window geometry unavailable');
    const origin=[bounds[0],bounds[1]+bounds[3]-viewport[1]];
    regions.push(...pageRegions.map(([x,y,w,h])=>[x+origin[0],y+origin[1],w,h]));
  }
  return regions;
}
if(process.argv[1]===fileURLToPath(import.meta.url)) {
  const browser=new BrowserCdpClient({requestTimeoutMs:1500});
  try {let input='';for await(const chunk of process.stdin)input+=chunk;const policy=JSON.parse(input);
    process.stdout.write(JSON.stringify(await locateBrowserRegions(policy.targets,browser,policy.values)));
  } catch {process.stderr.write('observation redacted, retrying\n');process.exitCode=75;}
  finally {await browser.close();}
}
