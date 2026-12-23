"""MP-08 / MP-11: private-session AT-SPI tree; only verified owned applications."""
# MP-08/MP-11: do not connect an owned display number to a host filesystem socket.
import importlib.util as _x11_import
from pathlib import Path as _X11Path
_x11_spec=_x11_import.spec_from_file_location('native_x11',_X11Path(__file__).with_name('native-x11.py'))
_x11_module=_x11_import.module_from_spec(_x11_spec);_x11_spec.loader.exec_module(_x11_module)
# MP-08/MP-11: proven CDP document-to-desktop placement for the kernel browser.
_protection_spec=_x11_import.spec_from_file_location('browser_desktop_protection',_X11Path(__file__).with_name('browser-desktop-protection.py'))
_protection=_x11_import.module_from_spec(_protection_spec);_protection_spec.loader.exec_module(_protection)
_fill_spec=_x11_import.spec_from_file_location('native_fill_targets',_X11Path(__file__).with_name('native-fill-targets.py'))
_fills=_x11_import.module_from_spec(_fill_spec);_fill_spec.loader.exec_module(_fills)

import hashlib
import json
import os
import pyatspi
from collections import deque
# MP-08 / MP-10 / MP-11: private protection coverage is independent of
# the 64-node / 3 KiB public projection. Exhaustion still masks captures.
MAX_NODES=8192
MAX_DEPTH=32
MAX_TEXT=65536


class NativeInputDenied(ValueError):
    """MP-11: trusted helper refusal maps to the existing Browser/Vault code."""
    pass


def owned_uids():
    # Only the root controller can add its dedicated graphical uid. Process
    # ancestry/start identity remains required for every admitted application.
    uid = os.environ.get('CHARIOX_OWNED_DESKTOP_UID', '')
    return {0, int(uid)} if os.getuid() == 0 and uid.isdecimal() and int(uid) > 0 else {os.getuid()}


def _strict_int(value):
    return isinstance(value, int) and not isinstance(value, bool)


def alive(process):
    if not isinstance(process, dict):
        return False
    pid = process.get('pid')
    started = process.get('started')
    if not _strict_int(pid) or pid <= 0 or not isinstance(started, str):
        return False
    try:
        # A process name may hold bytes that are not UTF-8; it is not used here.
        with open(f'/proc/{pid}/stat', encoding='utf-8', errors='replace') as handle:
            stat = handle.read()
        rparen = stat.rfind(')')
        if rparen == -1:
            return False
        return (stat[rparen + 2:].split()[19] == started and
                os.stat(f'/proc/{pid}').st_uid in owned_uids())
    except (OSError, KeyError, IndexError):
        return False



def visible_table_children(node, bounds):
    """MP-08 / MP-10 / MP-11: cover a managed virtual table's visible pixels.

    AT-SPI MANAGES_DESCENDANTS tables may advertise billions of virtual cells.
    Walk their actual screen rectangles, rather than enumerating invisible cells.
    Every covered rectangle must resolve to a showing, direct table cell; gaps,
    invalid geometry and budget exhaustion leave capture protection uncertain.
    """
    if not isinstance(bounds, (list, tuple)) or len(bounds) != 4 or any(not _strict_int(value) for value in bounds):
        raise ValueError('table geometry unavailable')
    x, y, width, height = bounds
    if x < 0 or y < 0 or width <= 0 or height <= 0 or x+width > 16384 or y+height > 16384:
        raise ValueError('table geometry out of bounds')
    component = node.queryComponent()
    result = []; seen = set(); bottom = y+height; right = x+width
    while y < bottom:
        column = x; next_row = bottom
        while column < right:
            if len(result) >= MAX_NODES:
                raise ValueError('visible table budget exhausted')
            child = component.getAccessibleAtPoint(column, y, pyatspi.DESKTOP_COORDS)
            if child is None or child.getRole() != pyatspi.ROLE_TABLE_CELL or not child.getState().contains(pyatspi.STATE_SHOWING):
                raise ValueError('visible table coverage unavailable')
            index = child.getIndexInParent()
            if index < 0 or index >= node.childCount:
                raise ValueError('visible table child changed')
            rect = child.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
            indexed = node.getChildAtIndex(index)
            # Managed descendants may be recreated with different object paths.
            # Bind the indexed target to the same visible cell geometry/content.
            if indexed is None or indexed.getRole() != pyatspi.ROLE_TABLE_CELL or not indexed.getState().contains(pyatspi.STATE_SHOWING) or indexed.name != child.name:
                raise ValueError('visible table child changed')
            indexed_rect = indexed.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
            if (indexed_rect.x, indexed_rect.y, indexed_rect.width, indexed_rect.height) != (rect.x, rect.y, rect.width, rect.height):
                raise ValueError('visible table child geometry changed')
            child = indexed
            if rect.width <= 0 or rect.height <= 0 or not (rect.x <= column < rect.x+rect.width and rect.y <= y < rect.y+rect.height):
                raise ValueError('visible table geometry changed')
            if index not in seen:
                result.append((index, child)); seen.add(index)
            column = min(right, rect.x+rect.width)
            next_row = min(next_row, rect.y+rect.height)
        y = next_row
    return result


def frame_rect(root, window):
    """MP-08: the whole window-manager frame (title included) of a client window."""
    for _ in range(16):
        parent=window.query_tree().parent
        if parent.id==root.id:
            geometry=window.get_geometry()
            return [geometry.x,geometry.y,geometry.width+2*geometry.border_width,geometry.height+2*geometry.border_width]
        window=parent
    raise ValueError('window frame unavailable')


def frame_insets(connection, window):
    """MP-11: the client's GTK frame extents (left, right, top, bottom); zeros when it has none."""
    try:
        from Xlib import X
    except ModuleNotFoundError:
        from selkies.Xlib import X
    value=window.get_full_property(connection.intern_atom('_GTK_FRAME_EXTENTS'),X.AnyPropertyType)
    if value is None:return [0,0,0,0]
    values=[int(part) for part in value.value]
    if len(values)!=4 or any(part<0 or part>64 for part in values):raise ValueError('client frame insets invalid')
    return values


def visible_rect(rect, screen):
    # MP-11 review R3: GTK owns an offscreen selection window. Only actual
    # desktop pixels need coverage; partially visible popups remain masked.
    x,y,width,height=rect
    left,top=max(0,x),max(0,y)
    right,bottom=min(screen.width_in_pixels,x+width),min(screen.height_in_pixels,y+height)
    return [left,top,right-left,bottom-top] if right>left and bottom>top else None


def subtract(rect, cover):
    """MP-08: parts of rect [x,y,w,h] not hidden by an opaque cover rect."""
    x,y,w,h=rect;cx,cy,cw,ch=cover
    if cx>=x+w or cx+cw<=x or cy>=y+h or cy+ch<=y:return [rect]
    top,bottom=max(y,cy),min(y+h,cy+ch)
    parts=[[x,y,w,cy-y]] if cy>y else []
    if cy+ch<y+h:parts.append([x,cy+ch,w,y+h-cy-ch])
    if cx>x:parts.append([x,top,cx-x,bottom-top])
    if cx+cw<x+w:parts.append([cx+cw,top,x+w-cx-cw,bottom-top])
    return parts


def native_frame_scale(bounds, frame, client):
    """MP-08/MP-11: GTK reports logical coordinates on a scaled X11 desktop.
    Admit only an integer scale whose entire frame matches X11 (rounding <=1
    pixel at scale 2). Browser placement keeps its independent CDP proof."""
    if not isinstance(bounds, (list, tuple)) or len(bounds) != 4 or any(not _strict_int(value) for value in bounds) or bounds[2] <= 0 or bounds[3] <= 0:
        return None
    for scale in (1,2):
        if any(all(abs(a-b*scale)<scale for a,b in zip(rect,bounds)) for rect in (frame,client)):
            return scale
    return None


def capture_snapshot(processes, browser_processes=None, browser_protection=None, values=(), fill=None):
    """MP-08/MP-11: capture only live Vault fill fields; input uses snapshot().

    `fill` is given by the desktop stream oracle and the model Computer capture (True while a Vault fill is tracked): there a
    kernel-browser window whose filled field cannot be placed (no adopted measurement yet, no document pairing) is reported
    `unplaced` with the whole window as its mask, so the observer sees a covered window, never a stale picture. A measurement
    that was adopted and holds no visible field region (a password input draws dots) masks nothing. Other callers refuse
    such a capture."""
    masks = _fills.regions()
    pages = [page for page in (browser_protection or {}).get('pages', []) if page.get('regions')]
    unplaced = False
    if pages or (fill and browser_protection is None):
        owned = {item['pid'] for item in browser_processes or () if alive(item)}
        try:
            from Xlib import X, display
        except ModuleNotFoundError:
            from selkies.Xlib import X, display
        connection = _x11_module.open_display(display)
        try:
            screen = connection.screen(); root = screen.root
            clients = root.get_full_property(connection.intern_atom('_NET_CLIENT_LIST'), X.AnyPropertyType)
            unmatched = list(pages)
            for window_id in clients.value if clients is not None else []:
                window = connection.create_resource_object('window', int(window_id))
                if window.get_attributes().map_state != X.IsViewable: continue
                pid = window.get_full_property(connection.intern_atom('_NET_WM_PID'), X.AnyPropertyType)
                pid = int(pid.value[0]) if pid is not None and len(pid.value) else None
                if pid not in owned: continue
                geometry = window.get_geometry(); origin = root.translate_coords(window, 0, 0)
                client = [origin.x, origin.y, geometry.width, geometry.height]
                frame = frame_rect(root, window)
                matching = [page for page in unmatched if _protection._screen_scale(page.get('window'), client)]
                if not matching and pages: continue
                placed = _protection.window_masks({'pages': matching}, client, frame_insets(connection, window)) if matching else None
                if placed is None:
                    if fill is None: raise ValueError('fill desktop placement unavailable')
                    placed = [frame]; unplaced = True
                masks.extend(part for part in (visible_rect(box, screen) for box in placed) if part)
                unmatched = [page for page in unmatched if page not in matching]
            if unmatched:
                if fill is None: raise ValueError('fill desktop window unavailable')
                # A measured page without a window to place it in: the whole desktop is covered.
                masks.append(visible_rect([0, 0, screen.width_in_pixels, screen.height_in_pixels], screen)); unplaced = True
        finally: connection.close()
    return {'available': True, 'complete': True, 'protected': False, 'masks': masks, 'nodes': [], 'unplaced': unplaced}


def snapshot(processes, browser_processes=None, browser_protection=None, values=()):
    allowed={item['pid']:item['started'] for item in processes if alive(item)}
    browsers={item['pid'] for item in browser_processes or () if alive(item)}
    # Only the kernel's own Chromium tree was measured through CDP.
    measured=set(browsers) if browser_protection is not None else set()
    withheld=0
    # MP-08 / MP-11: slice placement does not own Chromium's launch object.
    # Kernel host placement supplies the full tracked browser process tree.
    # OS executable metadata and document-web roles conservatively protect
    # additional browser apps; they never grant coverage or input authority.
    for pid in allowed:
        try:
            binary=os.path.basename(os.readlink('/proc/'+str(pid)+'/exe')).lower()
            if 'chrome' in binary or 'chromium' in binary or 'firefox' in binary:browsers.add(pid)
        except OSError:pass
    # MP-11: `complete` also requires every window attributed (capture masking);
    # `traversed` only that the owned AT-SPI trees were walked without truncation.
    nodes=[];complete=traversed=True;protected=False;pending=deque();uncovered=[];masks=[]
    try: desktop=pyatspi.Registry.getDesktop(0)
    except Exception:return {'available':False,'complete':False,'nodes':[],'protected':True}
    def visit(node,pid,started,path,depth):
        nonlocal complete,traversed,protected
        if depth>MAX_DEPTH or len(nodes)>=MAX_NODES:complete=traversed=False;return
        role=node.getRoleName()
        secret=node.getRole()==pyatspi.ROLE_PASSWORD_TEXT
        protected=protected or secret
        state=node.getState()
        states=[label for flag,label in [(pyatspi.STATE_SHOWING,'showing'),(pyatspi.STATE_ENABLED,'enabled'),(pyatspi.STATE_FOCUSED,'focused'),(pyatspi.STATE_EDITABLE,'editable')] if state.contains(flag)]
        bounds=None
        try:
            rect=node.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
            bounds=[rect.x,rect.y,rect.width,rect.height]
        except NotImplementedError:pass
        actions=[]
        if not secret:
            try:
                action=node.queryAction()
                actions=[action.getName(i) for i in range(min(action.nActions,16))]
            except NotImplementedError:pass
        name='[protected]' if secret else (node.name or '')[:4096]
        for value in values:
            if isinstance(value, str) and value:
                name = name.replace(value, '[redacted]')
        nodes.append({'pid':pid,'started':started,'path':path,'role':role,'name':name,'states':states,'bounds':bounds,'actions':actions,'protected':secret})
        if not secret:
            managed_table = (node.getRole() == pyatspi.ROLE_TABLE and
                             state.contains(pyatspi.STATE_MANAGES_DESCENDANTS) and
                             node.childCount > MAX_NODES)
            # MP-08 / MP-11: finite GTK tables include headers, empty space and
            # hidden views without screen geometry. Cover all their children,
            # including password descendants; only huge virtual tables need
            # the verified visible-cell walk.
            try:
                children = visible_table_children(node, bounds) if managed_table else (
                    (i, node.getChildAtIndex(i)) for i in range(min(node.childCount, MAX_NODES)))
                for i, child in children:
                    if len(nodes)+len(pending)>=MAX_NODES:
                        complete=traversed=False
                        break
                    if child:pending.append((child,pid,started,path+[i],depth+1))
                    else:
                        # MP-11: an advertised but unresolved child can hide
                        # protected clipboard contents; it is not a public proof.
                        complete=traversed=False
                if not managed_table and node.childCount>MAX_NODES:complete=traversed=False
            except (ValueError, NotImplementedError):
                complete=traversed=False
    try:
        for app_index in range(min(desktop.childCount,64)):
            app=desktop.getChildAtIndex(app_index)
            if not app:continue
            pid=app.get_process_id()
            if pid not in allowed:
                complete=False
                continue
            if pid in browsers:
                # MP-08 / MP-11: native observation already masks this entire
                # browser. Do not inspect its private, potentially huge tree.
                nodes.append({'pid':pid,'started':allowed[pid],'path':[],
                              'role':'application','name':'[protected]','states':[],
                              'bounds':None,'actions':[],'protected':True})
                continue
            pending.append((app,pid,allowed[pid],[],0))
        if desktop.childCount>64:complete=traversed=False
        # MP-08: traverse applications fairly before deep hidden menu trees.
        while pending and len(nodes)<MAX_NODES:
            visit(*pending.popleft())
        if pending:complete=traversed=False
        browsers.update(node['pid'] for node in nodes if node['role']=='document web')
        # A private bus alone does not prove all visible windows expose AT-SPI.
        # Unknown/unscoped native windows make password coverage uncertain.
        try:
            from Xlib import X, display
        except ModuleNotFoundError as error:
            if error.name != 'Xlib': raise
            from selkies.Xlib import X, display
        connection=_x11_module.open_display(display)
        active_window=None
        try:
            screen=connection.screen();root=screen.root
            active=root.get_full_property(connection.intern_atom('_NET_ACTIVE_WINDOW'),X.AnyPropertyType)
            active_id=int(active.value[0]) if active is not None and len(active.value) else None
            # MP-08: bottom-to-top order lets capture skip parts hidden by owned windows above.
            clients=root.get_full_property(connection.intern_atom('_NET_CLIENT_LIST_STACKING'),X.AnyPropertyType)
            stacked=clients is not None
            if not stacked:clients=root.get_full_property(connection.intern_atom('_NET_CLIENT_LIST'),X.AnyPropertyType)
            windows=[]
            for window_id in clients.value if clients is not None else []:
                window=connection.create_resource_object('window',int(window_id))
                if window.get_attributes().map_state!=X.IsViewable:continue
                pid=window.get_full_property(connection.intern_atom('_NET_WM_PID'),X.AnyPropertyType)
                pid=int(pid.value[0]) if pid is not None and len(pid.value) else None
                rect=frame_rect(root,window)
                geometry=window.get_geometry()
                origin=root.translate_coords(window,0,0)
                client_rect=[origin.x,origin.y,geometry.width,geometry.height]
                title=window.get_full_property(connection.intern_atom('_NET_WM_NAME'),X.AnyPropertyType)
                name=bytes(title.value).decode('utf-8',errors='replace') if title is not None else window.get_wm_name()
                # MP-11: PID membership alone is never window coverage. Match
                # a showing frame's title AND actual X11 screen geometry.
                # MP-08 / MP-11: GTK Save As is a top-level file chooser,
                # with the same exact title/geometry/owned-process proof.
                # Embedded chooser widgets never stand in for a window.
                frames=[node for node in nodes if node['pid']==pid and
                        (node['role'] in ('frame','window','dialog') or
                         (node['role']=='file chooser' and len(node['path'])==1)) and
                        node['name']==name and 'showing' in node['states'] and native_frame_scale(node['bounds'],rect,client_rect) is not None]
                insets=None
                if pid in measured:
                    try:insets=frame_insets(connection,window)
                    except ValueError:pass  # Unproven placement: the window stays withheld whole.
                windows.append((int(window_id),pid,rect,frames,client_rect,insets))
            for window_id,pid,rect,frames,client,insets in windows:
                # MP-11 #904 review 3: the frame proof needs the owned trees fully
                # traversed, not unrelated windows' capture coverage (masks still
                # require 'complete' in every pixel consumer).
                frame=frames[0] if traversed and len(frames)==1 else None
                # A single accessible frame cannot authorize two X windows.
                covered=frame is not None and sum(any(node is frame for node in candidates) for _,_,_,candidates,_,_ in windows)==1
                if covered:
                    scale=native_frame_scale(frame['bounds'],rect,client)
                    for node in nodes:
                        if node['pid']==pid and node['path'][:len(frame['path'])]==frame['path']:
                            # MP-08/MP-11: public pointer targets use physical
                            # desktop pixels; private focus fences retain raw extents.
                            if node['bounds'] is not None:
                                node['desktop_bounds']=[part*scale for part in node['bounds']]
                if pid not in allowed:complete=False
                if not covered or pid in browsers:
                    visible=visible_rect(rect,screen)
                    # MP-08/MP-11: a proven kernel-browser window masks only its
                    # protected regions; any unbound window stays withheld whole.
                    precise=_protection.window_masks(browser_protection,client,insets) if insets is not None else None
                    withheld+=pid in measured and precise is None
                    if visible:
                        uncovered.append(visible)
                        masks.extend(part for part in (visible_rect(mask,screen) for mask in (precise or [])) if part)
                elif stacked and masks:
                    masks=[part for region in masks for part in subtract(region,rect)]
                if covered and window_id==active_id:
                    active_window={key:frame[key] for key in ('pid','started','path')}
            # MP-08 / MP-11: menus, completion lists and tooltips are
            # override-redirect root children outside _NET_CLIENT_LIST with no
            # reliable owner. Mask every viewable one (over-masking is accepted).
            for child in root.query_tree().children:
                attributes=child.get_attributes()
                if attributes.override_redirect and attributes.map_state==X.IsViewable:
                    geometry=child.get_geometry()
                    visible=visible_rect([geometry.x,geometry.y,geometry.width+2*geometry.border_width,geometry.height+2*geometry.border_width],screen)
                    if visible:uncovered.append(visible)
        finally:connection.close()
        # MP-11: browser pixels are placed by the CDP transform above; the
        # structured browser app stays withheld (titles, OTP/payment/private
        # ancestors, nested frames and shadow content are never AT-SPI data).
        # The before/after capture fence includes these masks and identities.
        for node in nodes:
            if node['pid'] in browsers:
                node['native_protected']=node['protected']
                node.update(name='[protected]',actions=[],protected=True)
        return {'available':True,'complete':complete,'traversed':traversed,'nodes':nodes,'protected':protected,'active_window':active_window,'uncovered':uncovered,'masks':masks,'browser_withheld':withheld}
    except Exception:
        # Partial traversal cannot establish native password/pixel coverage.
        return {'available':False,'complete':False,'nodes':[],'protected':True}


def tree_digest(tree):
    return hashlib.sha256(json.dumps(tree,sort_keys=True,ensure_ascii=False,separators=(',',':')).encode()).hexdigest()


def input_target(processes, expected=None):
    """MP-08 / MP-11: ordinary text requires a proved, public native focus.

    AT-SPI cannot prove a Browser DOM leaf's Vault/private attributes. Browser
    web input uses the existing document-bound Browser path instead; this
    native fallback refuses it, including nested frame/shadow descendants.
    """
    if not processes:raise NativeInputDenied('native app scope unavailable')
    if expected is not None:
        # MP-11: recheck the bound native leaf/ancestors before every press,
        # without repeatedly traversing unrelated/background applications.
        # X focus/geometry is independently fenced by the keyboard helper.
        process=next((item for item in processes if item['pid']==expected['pid'] and item['started']==expected['started']),None)
        if not process or not alive(process):raise NativeInputDenied('native app changed during input')
        desktop=pyatspi.Registry.getDesktop(0)
        apps=[desktop.getChildAtIndex(i) for i in range(min(desktop.childCount,64))]
        apps=[app for app in apps if app and app.get_process_id()==expected['pid']]
        if len(apps)!=1 or not 0<len(expected['path'])<=MAX_DEPTH:raise NativeInputDenied('native app ambiguous')
        node=apps[0]
        for index in expected['path']:
            if node.getRole()==pyatspi.ROLE_PASSWORD_TEXT or node.getRoleName()=='document web':raise NativeInputDenied('protected native ancestor')
            node=node.getChildAtIndex(index)
            if node is None:raise NativeInputDenied('native focused leaf changed')
        if node.getRole()==pyatspi.ROLE_PASSWORD_TEXT or node.getRoleName()=='document web':raise NativeInputDenied('protected native focus')
        state=node.getState()
        rect=node.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
        if not state.contains(pyatspi.STATE_FOCUSED) or not state.contains(pyatspi.STATE_SHOWING) or [rect.x,rect.y,rect.width,rect.height]!=expected['bounds']:
            raise NativeInputDenied('native focus changed during input')
        return expected
    tree=snapshot(processes)
    active=tree.get('active_window')
    # Unattributed windows (e.g. a dock without _NET_WM_PID) stay masked but
    # cannot receive keys: X focus is fenced to the proved active owned frame.
    if not tree['available'] or not tree.get('traversed') or not active:
        raise NativeInputDenied('native focus protection unavailable')
    belongs=lambda node: (node['pid']==active['pid'] and node['started']==active['started'] and
                          node['path'][:len(active['path'])]==active['path'])
    focused=[node for node in tree['nodes'] if belongs(node) and 'focused' in node['states']]
    if not focused:raise NativeInputDenied('native focused leaf unavailable')
    depth=max(len(node['path']) for node in focused)
    leaves=[node for node in focused if len(node['path'])==depth]
    if len(leaves)!=1:raise NativeInputDenied('native focus ambiguous')
    leaf=leaves[0]
    ancestors=[node for node in tree['nodes'] if belongs(node) and leaf['path'][:len(node['path'])]==node['path']]
    if any(node.get('native_protected',node['protected']) or node['role'] in ('document web','password text') for node in ancestors):
        raise NativeInputDenied('protected target requires Browser or Vault input')
    identity={key:leaf[key] for key in ('pid','started','path','bounds')}
    return identity


def input_guard(processes):
    """MP-11: bind the admitted leaf once and recheck it before every press."""
    expected = input_target(processes)
    return lambda: input_target(processes, expected)


def act(request):
    tree=snapshot(request['processes'],request.get('browser_processes'))
    if not tree['available'] or tree_digest(tree)!=request['expected_tree_digest']:raise ValueError('stale target')
    expected=next((node for node in tree['nodes'] if node['pid']==request['pid'] and node['path']==request['path'] and node['started']==request['started']),None)
    if not expected or expected['protected'] or request['action'] not in expected['actions']:raise ValueError('target denied')
    desktop=pyatspi.Registry.getDesktop(0)
    app=None
    for i in range(min(desktop.childCount,64)):
        candidate=desktop.getChildAtIndex(i)
        if candidate is not None and candidate.get_process_id()==request['pid']:
            app=candidate
            break
    if app is None or not alive({'pid':request['pid'],'started':request['started']}):raise ValueError('stale app')
    node=app
    for index in request['path']:
        if not _strict_int(index) or index<0:raise ValueError('stale control')
        node=node.getChildAtIndex(index)
        if node is None:raise ValueError('stale control')
    if node.getRole()==pyatspi.ROLE_PASSWORD_TEXT or node.getRoleName()!=expected['role'] or node.name!=expected['name']:raise ValueError('stale control')
    interface=node.queryAction()
    index=next((i for i in range(min(interface.nActions,16)) if interface.getName(i)==request['action']),None)
    if index is None or not interface.doAction(index):raise ValueError('action refused')
    return {'applied':True}


# Geometry only: no page names, values, text, actions or descendants of a document are read.
# This shares existing process/X11/AT-SPI scale proof and traversal budgets; it grants no input capability.
def browser_page_geometry(request):
    process = next((item for item in request['processes'] if item['pid'] == request['browser_pid'] and alive(item)), None)
    if process is None:
        raise ValueError('browser page process unavailable')
    try:
        from Xlib import X, display
    except ModuleNotFoundError:
        from selkies.Xlib import X, display
    connection = _x11_module.open_display(display)
    try:
        root = connection.screen().root
        def measure():
            if not alive(process): raise ValueError('browser page process changed')
            active = root.get_full_property(connection.intern_atom('_NET_ACTIVE_WINDOW'), X.AnyPropertyType)
            if active is None or len(active.value) != 1: raise ValueError('browser page window unavailable')
            window = connection.create_resource_object('window', int(active.value[0]))
            if window.get_attributes().map_state != X.IsViewable: raise ValueError('browser page window is not visible')
            owner = window.get_full_property(connection.intern_atom('_NET_WM_PID'), X.AnyPropertyType)
            if owner is None or list(owner.value) != [process['pid']]: raise ValueError('browser page window owner changed')
            geometry = window.get_geometry(); origin = root.translate_coords(window, 0, 0)
            client = [origin.x, origin.y, geometry.width, geometry.height]
            if _protection._screen_scale(request['window'], client) is None: raise ValueError('browser CDP and native window differ')
            frame = frame_rect(root, window)
            desktop = pyatspi.Registry.getDesktop(0)
            if desktop.childCount > MAX_NODES: raise ValueError('browser application inventory incomplete')
            apps = [desktop.getChildAtIndex(i) for i in range(desktop.childCount)]
            apps = [app for app in apps if app and app.get_process_id() == process['pid']]
            if len(apps) != 1: raise ValueError('browser native application is ambiguous')
            pending = [(apps[0], 0, None)]; found = []; visited = desktop.childCount
            while pending:
                node, depth, scale = pending.pop(); visited += 1
                if depth > MAX_DEPTH or visited > MAX_NODES: raise ValueError('browser page geometry traversal incomplete')
                role = node.getRoleName(); state = node.getState()
                if not state.contains(pyatspi.STATE_SHOWING) and depth: continue
                if role in ('frame', 'window', 'dialog'):
                    rect = node.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
                    scale = native_frame_scale([rect.x, rect.y, rect.width, rect.height], frame, client)
                    if scale is None: continue
                if role == 'document web':
                    if scale is not None:
                        rect = node.queryComponent().getExtents(pyatspi.DESKTOP_COORDS)
                        bounds = [part * scale for part in (rect.x, rect.y, rect.width, rect.height)]
                        found.append(bounds)
                    continue  # Never traverse renderer content, including names/values in nested frames.
                if node.childCount + visited + len(pending) > MAX_NODES: raise ValueError('browser page geometry traversal incomplete')
                pending.extend((node.getChildAtIndex(i), depth + 1, scale) for i in range(node.childCount))
            if len(found) != 1: raise ValueError('browser page geometry is ambiguous')
            x, y, width, height = found[0]
            screen = connection.screen()
            if (not all(type(v) is int for v in found[0]) or width <= 0 or height <= 0 or x < max(0, client[0]) or y < max(0, client[1])
                    or x + width > min(screen.width_in_pixels, client[0] + client[2]) or y + height > min(screen.height_in_pixels, client[1] + client[3])):
                raise ValueError('browser page content is outside its measured window')
            if width != round(request['css_width'] * request['dpr']) or height != round(request['css_height'] * request['dpr']):
                raise ValueError('browser document and native content sizes differ')
            return {'x': x, 'y': y, 'width': width, 'height': height}
        before = measure(); after = measure()
        if before != after: raise ValueError('browser page geometry changed')
        return before
    finally:
        connection.close()
