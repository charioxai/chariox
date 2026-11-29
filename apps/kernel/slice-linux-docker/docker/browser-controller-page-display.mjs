// Read-only Room document-to-desktop measurement. No browser/window selection or emulation changes.
import { worldContext } from './browser-focus-world.mjs';
import { RoomNativeAccessibility } from './room-native-accessibility.mjs';
import { UserDomainRefusal } from './kernel-browser-refusal.mjs';

export async function roomPageDisplay(browser, params, {signal}={}) {
  const target=params?.target_id,document=params?.document_id,viewport=params?.viewport;
  if(typeof target!=='string'||!target||typeof document!=='string'||!document||!viewport)throw new UserDomainRefusal('stale_reference');
  const snapshot=await browser.snapshot({target_id:target,document_id:document});
  if(snapshot.target_id!==target||snapshot.document_id!==document)throw new UserDomainRefusal('stale_reference');
  const connection=await browser.ensureConnection(),session=await browser.ensureTargetSession(connection,target);
  const read=async()=>{
    const tree=(await connection.send('Page.getFrameTree',{},session)).frameTree?.frame;
    if(tree?.loaderId!==document)throw new UserDomainRefusal('stale_reference');
    const world=await browser.ensureFocusWorld(connection,session,target,tree);
    const context=worldContext(world),owner=browser.currentPageFrame(target);
    const assertCurrent=()=>{
      if(signal?.aborted||browser.connection!==connection||browser.sessionsByTarget.get(target)!==session
          ||browser.browserGeneration!==snapshot.browser_generation||!owner||browser.currentPageFrame(target)!==owner
          ||owner.frame.loaderId!==document||owner.frame.id!==tree.id||browser.focusWorldsByTarget.get(target)!==world
          ||world.connection!==connection||world.sessionId!==session||world.documentId!==document||world.frameId!==tree.id
          ||JSON.stringify(worldContext(world))!==JSON.stringify(context))throw new UserDomainRefusal('stale_reference');
    };
    assertCurrent();
    const {result,exceptionDetails}=await connection.send('Runtime.evaluate',{...context,returnByValue:true,
      expression:"({width:innerWidth,height:innerHeight,dpr:devicePixelRatio,visible:document.visibilityState==='visible',focused:document.hasFocus()})"},session);
    assertCurrent();
    const page=result?.value;
    if(exceptionDetails||!page?.visible||!page.focused||![page.width,page.height].every(n=>Number.isSafeInteger(n)&&n>0)
        ||page.dpr!==viewport.device_scale_factor)throw new UserDomainRefusal('stale_reference');
    const {bounds}=await connection.send('Browser.getWindowForTarget',{targetId:target},session);
    if(bounds?.windowState==='minimized'||![bounds?.left,bounds?.top,bounds?.width,bounds?.height].every(Number.isFinite))throw new UserDomainRefusal('stale_reference');
    const {processInfo}=await connection.send('SystemInfo.getProcessInfo');
    const owners=(processInfo??[]).filter(info=>info.type==='browser');
    if(owners.length!==1||!Number.isSafeInteger(owners[0].id)||owners[0].id<=1)throw new UserDomainRefusal('stale_reference');
    // CDP awaits can span renderer replacement even when its numeric context and layout are reused.
    const current=(await connection.send('Page.getFrameTree',{},session)).frameTree?.frame;
    assertCurrent();
    if(current?.loaderId!==document||current.id!==tree.id)throw new UserDomainRefusal('stale_reference');
    return {browser_pid:owners[0].id,window:[bounds.left,bounds.top,bounds.width,bounds.height],css_width:page.width,css_height:page.height,dpr:page.dpr};
  };
  const before=await read();
  browser.roomComputer??=new RoomNativeAccessibility();
  const rect=await browser.roomComputer.browserPageGeometry(before,viewport,browser,{signal});
  const after=await read();
  if(signal?.aborted||browser.browserGeneration!==snapshot.browser_generation||JSON.stringify(before)!==JSON.stringify(after)
      ||![rect?.x,rect?.y,rect?.width,rect?.height].every(Number.isSafeInteger)||rect.x<0||rect.y<0||rect.width<=0||rect.height<=0
      ||rect.x+rect.width>viewport.desktop_pixel_width||rect.y+rect.height>viewport.desktop_pixel_height
      ||rect.width!==before.css_width*before.dpr||rect.height!==before.css_height*before.dpr)throw new UserDomainRefusal('stale_reference');
  return {target_id:target,browser_generation:snapshot.browser_generation,document_id:document,css_width:before.css_width,css_height:before.css_height,content_rect:rect};
}
