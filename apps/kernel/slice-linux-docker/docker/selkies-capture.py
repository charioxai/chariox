"""Managed capture lifetime for read-only viewers on the pinned Selkies server."""

def retain_primary_for_viewers(server_class):
    original = server_class._reconfigure_displays_locked
    if getattr(original, "_chariox_primary_retained", False):
        return

    async def reconfigure(server):
        # A temporary kernel controller may release display ownership after
        # resize. It must not stop a capture that normal viewers still consume.
        # Viewer permissions are unchanged: this supplies no resize/input path.
        capture_instances = getattr(server, "capture_instances", None)
        if (not server.display_clients and isinstance(capture_instances, dict)
                and "primary" in capture_instances and server._active_primary_consumers()):
            for display_id in list(capture_instances):
                if display_id != "primary":
                    await server._stop_capture_for_display(display_id)
            return
        # Upstream retains its normal last/paused-viewer teardown and layout.
        await original(server)

    reconfigure._chariox_primary_retained = True
    server_class._reconfigure_displays_locked = reconfigure


if __name__ == "__main__":
    from selkies.selkies import DataStreamingServer
    retain_primary_for_viewers(DataStreamingServer)
    from selkies.__main__ import main
    main()
