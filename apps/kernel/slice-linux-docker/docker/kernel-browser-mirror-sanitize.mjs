// MP-08/MP-11: the final structured tree, hash and incremental base share one policy.
// Ordinary matching pixels remain visible through the protected compositor path.
import { containsProtected, observationSpellings } from './browser-controller-snapshot.mjs';

export function sanitizeMirrorTree(source, values) {
  const spellings=observationSpellings(values);
  if(!spellings.length)return false;
  if(!Array.isArray(source?.nodes)||source.nodes.some(node=>!node||typeof node!=='object'))return true;
  // A short value matches as a whole word only, like observation redaction: a link to /keys#key_token_1 stays a DOM node.
  const matches=value=>typeof value==='string'&&containsProtected(value,spellings);
  const contains=(value,seen=new WeakSet())=>{
    if(typeof value==='string')return matches(value);
    if(!value||typeof value!=='object')return false;
    if(seen.has(value))return false;
    seen.add(value);
    return Object.values(value).some(item=>contains(item,seen));
  };
  const byId=new Map(source.nodes.map(node=>[node.id,node])),tiles=new Set();
  // A scrubbed style/font can change layout outside its own node. Use the
  // existing full compositor fallback rather than an invented CSS replacement.
  if((source.fonts!=null&&(!Array.isArray(source.fonts)||source.fonts.some(font=>contains(font))))||source.nodes.some(node=>contains(node.style)))return true;
  for(const node of source.nodes) {
    if(!matches(node.text)&&!contains(node.attributes)&&!contains(node.form)&&!contains(node.pseudo))continue;
    let target=node;
    const walked=new Set();
    while(target&&!['element','tile','mask'].includes(target.kind)){
      if(walked.has(target))return true;
      walked.add(target);
      target=byId.get(target.parent);
    }
    if(!target?.box)return true;
    // Generated text has no measured paint bounds. Preserve all its pixels
    // through the existing compositor fallback instead of cropping the host.
    if(contains(node.pseudo))return true;
    // An overflowing text run needs more than the containing element's crop.
    if(node.kind==='text'&&node.box&&(node.box.x<target.box.x-.5||node.box.y<target.box.y-.5||node.box.x+node.box.width>target.box.x+target.box.width+.5||node.box.y+node.box.height>target.box.y+target.box.height+.5))return true;
    tiles.add(target);
  }
  for(const node of tiles) {
    // Keep layout geometry and safe sampled CSS, but no page text/attributes.
    // Descendants are removed by the service's normal opaque-subtree pass.
    node.kind='tile';node.reason='protected_text';
    delete node.text;delete node.attributes;delete node.form;delete node.pseudo;delete node.resource;
  }
  return false;
}
