"""MP-08 / MP-11: native clipboard reads reach the model only from a proved public owner."""
# MP-08/MP-11: do not connect an owned display number to a host filesystem socket.
import importlib.util as _x11_import
from pathlib import Path as _X11Path
_x11_spec=_x11_import.spec_from_file_location('native_x11',_X11Path(__file__).with_name('native-x11.py'))
_x11_module=_x11_import.module_from_spec(_x11_spec);_x11_spec.loader.exec_module(_x11_module)

import subprocess


def owner_pid(connection, owner):
    # MP-11 review R3: GTK selection windows need not publish _NET_WM_PID.
    # XRes must identify the owning connection; a client claim is only an
    # optional consistency check and can never grant clipboard provenance.
    try:
        if not connection.has_extension('X-Resource'):return None
        version=connection.res_query_version()
        if (version.server_major,version.server_minor)<(1,2):return None
        identities=connection.res_query_client_ids([{'client':owner.id,'mask':2}]).ids
        pids=[int(item.value[0]) for item in identities if item.spec.mask & 2 and len(item.value)==1]
        if len(pids)!=1 or pids[0]<=1:return None
        prop=owner.get_full_property(connection.intern_atom('_NET_WM_PID'),0)
        if prop is not None and (prop.format!=32 or len(prop.value)!=1 or int(prop.value[0])!=pids[0]):return None
        return pids[0]
    except Exception:return None


def owner_identity(connection):
    owner=connection.get_selection_owner(connection.intern_atom('CLIPBOARD'))
    return (owner.id,owner_pid(connection,owner)) if owner else None


def clipboard_source(connection, processes, tree, accessibility):
    # X selections have no provenance by default. Only a live owned native app
    # with a proved process identity may supply an agent-requested clipboard.
    identity=owner_identity(connection)
    if identity is None or identity[1] is None:return None
    if not isinstance(tree,dict) or not isinstance(processes,list):return None
    # MP-11 #904 review 1: retained public nodes of a truncated walk can hide
    # a protected subtree of the owner; only a complete traversal proves it.
    if tree.get('available') is not True or tree.get('traversed') is not True:return None
    raw_nodes=tree.get('nodes',[])
    if not isinstance(raw_nodes,list):return None
    pid=identity[1]
    process=next((p for p in processes if isinstance(p,dict) and p.get('pid')==pid),None)
    started=process.get('started') if process else None
    nodes=[n for n in raw_nodes if isinstance(n,dict) and n.get('pid')==pid]
    if not process or not isinstance(started,str) or not started or not accessibility.alive(process) or not nodes:return None
    return (identity[0],pid,started)


def display_module():
    try:
        from Xlib import display
    except ModuleNotFoundError:
        from selkies.Xlib import display
    return display


def public_clipboard(processes, accessibility, browser_processes=None):
    if not isinstance(processes,list) or not processes:return None
    before=accessibility.snapshot(processes,browser_processes)
    if not isinstance(before,dict) or before.get('available') is not True or before.get('complete') is not True or before.get('uncovered'):return None
    if not isinstance(before.get('nodes'),list) or not before.get('nodes'):return None
    connection=None
    try:
        connection=_x11_module.open_display(display_module())
        source=clipboard_source(connection,processes,before,accessibility)
        if source is None:return None
        result=subprocess.run(['xclip','-selection','clipboard','-o'],check=True,capture_output=True,timeout=2)
        after=accessibility.snapshot(processes,browser_processes)
        if before!=after or source!=clipboard_source(connection,processes,after,accessibility):
            raise ValueError('native protection changed during clipboard read')
        if len(result.stdout)>65536:raise ValueError('clipboard too large')
        return (result.stdout.decode('utf-8'),source)
    finally:
        if connection is not None:connection.close()
