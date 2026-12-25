use super::*;
use std::fs;

const HOUR: Duration = Duration::from_secs(3600);

#[cfg(target_os = "linux")]
#[test]
fn a_bound_unix_socket_survives_a_sweep_and_accepts_new_connections() {
    use std::os::unix::net::{UnixListener, UnixStream};
    let scratch = Scratch::new("socket");
    let folder = agent_folder(&scratch);
    let socket = folder.join("live.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    fs::write(folder.join("stale.txt"), b"disposable").unwrap();
    let held = held_paths().expect("Linux can inspect held paths");
    trim(&scratch.0.join("t"), later(2 * HOUR), HOUR, &held);
    assert!(!folder.join("stale.txt").exists());
    let connection = UnixStream::connect(&socket);
    assert!(
        connection.is_ok(),
        "the sweep unlinked a live Unix socket: {connection:?}"
    );
    listener.accept().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_unix_socket_bound_by_relative_name_survives_its_holder_changing_cwd() {
    use std::io::Read;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::process::{Command, Stdio};
    for (nested, prefix) in [(false, "live"), (true, "live"), (false, "@live")] {
        let scratch = Scratch::new("rel");
        let folder = agent_folder(&scratch);
        let name = format!("{prefix}-{}.sock", std::process::id());
        let (bind_dir, bind_name, socket) = if nested {
            (
                folder.join("binder"),
                format!("../tree/{name}"),
                folder.join("tree").join(&name),
            )
        } else {
            (folder.clone(), name.clone(), folder.join(&name))
        };
        fs::create_dir_all(&bind_dir).unwrap();
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        fs::write(folder.join("stale.txt"), b"disposable").unwrap();
        let stale_socket = folder.join("closed.sock");
        drop(UnixListener::bind(&stale_socket).unwrap());
        // The socket table retains the bind name after the holder changes cwd.
        let mut server = Command::new("python3")
            .current_dir(&bind_dir)
            .env("TMPDIR", &folder)
            .args([
                "-I",
                "-c",
                "import os,socket,sys,time\ns=socket.socket(socket.AF_UNIX)\ns.bind(sys.argv[1])\ns.listen()\nos.chdir('/')\nprint('ready',flush=True)\ntime.sleep(120)",
                &bind_name,
            ])
            .stdout(Stdio::piped())
            .spawn()
            .expect("python3 starts");
        let mut ready = [0u8; 5];
        server
            .stdout
            .take()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        let held = held_paths().expect("Linux can inspect held paths");
        trim(&scratch.0.join("t"), later(2 * HOUR), HOUR, &held);
        let connection = UnixStream::connect(&socket);
        let _ = server.kill();
        let _ = server.wait();
        assert!(
            connection.is_ok(),
            "the sweep unlinked a live Unix socket bound by {bind_name:?}: {connection:?}"
        );
        assert!(!folder.join("stale.txt").exists());
        assert!(
            !stale_socket.exists(),
            "an unrelated closed socket stays disposable"
        );
        drop(connection);
        let held = held_paths().expect("Linux can inspect held paths after the holder exits");
        trim(&scratch.0.join("t"), later(2 * HOUR), HOUR, &held);
        assert!(!socket.exists(), "the closed endpoint becomes disposable");
    }
}

/// Row 1979: one socket or mapped file on the machine whose name is no text.
#[cfg(target_os = "linux")]
#[test]
fn names_that_are_no_text_neither_stop_the_sweep_nor_lose_what_is_in_use() {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    let scratch = Scratch::new("odd");
    let folder = agent_folder(&scratch);
    let odd = |name: &[u8]| folder.join(std::ffi::OsStr::from_bytes(name));
    let socket = odd(b"live\xff.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    let mapped = odd(b"mapped\xff.bin");
    fs::write(&mapped, b"in use").unwrap();
    let file = fs::File::open(&mapped).unwrap();
    // SAFETY: a new read-only mapping of one page, only ever unmapped again.
    let page = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            1,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        )
    };
    assert_ne!(page, libc::MAP_FAILED);
    // From here only the mapping holds the file.
    drop(file);
    fs::write(folder.join("stale.txt"), b"disposable").unwrap();
    let held = held_paths().expect("an odd socket name does not hide what is in use");
    trim(&scratch.0.join("t"), later(2 * HOUR), HOUR, &held);
    // SAFETY: the mapping made above.
    unsafe { libc::munmap(page, 1) };
    assert!(UnixStream::connect(&socket).is_ok());
    assert!(mapped.exists(), "the sweep removed a mapped file");
    assert!(!folder.join("stale.txt").exists());
}

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("agent-temp-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn agent_folder(scratch: &Scratch) -> PathBuf {
    let folder = dir_in(&scratch.0.join("t"), "room0001", "agent-001");
    fs::create_dir_all(&folder).unwrap();
    folder
}

fn later(by: Duration) -> SystemTime {
    SystemTime::now() + by
}

#[test]
fn the_path_is_short_and_the_same_after_a_restart() {
    let scratch = Scratch::new("short");
    let root = scratch.0.join("t");
    let (room, agent) = ("18e4df7c1509db5b", "agent-210eff29d53051337c3df0cbaeb69178");
    let first = dir_in(&root, room, agent);
    let another_agent = "agent-210eff29d53051337c3df0cbaeb69179";
    assert_ne!(first, dir_in(&root, room, another_agent));
    assert_eq!(first, dir_in(&root, room, agent));
    assert_eq!(create_agent_directory(&root, room, agent).unwrap(), first);
    let home = scratch.0.join("long-name".repeat(20));
    let short = short_root(Path::new("/private/tmp"), &home, "127.0.0.1", 43118);
    assert!(dir_in(&short, room, agent).as_os_str().len() < 60);
    assert_ne!(
        short,
        short_root(Path::new("/private/tmp"), &home, "127.0.0.1", 43119)
    );
    assert!(first.is_dir());
}

#[test]
fn stale_items_go_and_fresh_ones_stay() {
    let scratch = Scratch::new("stale");
    let folder = agent_folder(&scratch);
    fs::write(folder.join("old.log"), vec![1u8; 4096]).unwrap();
    fs::create_dir_all(folder.join("build-cache")).unwrap();
    fs::write(folder.join("build-cache/obj.o"), b"x").unwrap();
    // Two hours on: both items have been idle for longer than the window.
    let trimmed = trim(
        &scratch.0.join("t"),
        later(2 * HOUR),
        HOUR,
        &HeldPaths::default(),
    );
    assert_eq!(trimmed.items, 2);
    assert!(trimmed.bytes >= 4096);
    assert!(
        folder.is_dir(),
        "an empty TMPDIR remains available until the Room ends"
    );
    // Now: nothing is older than the window.
    let folder = agent_folder(&scratch);
    fs::write(folder.join("fresh.txt"), b"x").unwrap();
    let trimmed = trim(
        &scratch.0.join("t"),
        later(Duration::ZERO),
        HOUR,
        &HeldPaths::default(),
    );
    assert_eq!(trimmed, Trimmed::default());
    assert!(folder.join("fresh.txt").exists());
}

#[test]
fn an_item_a_process_has_open_or_works_in_is_never_removed() {
    let scratch = Scratch::new("inuse");
    let folder = agent_folder(&scratch);
    fs::write(folder.join("open.sock"), b"x").unwrap();
    fs::create_dir_all(folder.join("busy/deep")).unwrap();
    fs::write(folder.join("busy/deep/out"), b"x").unwrap();
    fs::write(folder.join("stale.txt"), b"x").unwrap();
    let held = HeldPaths {
        paths: BTreeSet::from([folder.join("open.sock"), folder.join("busy/deep")]),
        ..HeldPaths::default()
    };
    let trimmed = trim(&scratch.0.join("t"), later(2 * HOUR), HOUR, &held);
    assert_eq!(trimmed.items, 1, "only the stale item goes");
    assert!(
        folder.join("open.sock").exists(),
        "an open file was removed"
    );
    assert!(
        folder.join("busy/deep/out").exists(),
        "a busy folder was removed"
    );
    assert!(!folder.join("stale.txt").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn an_open_file_survives_a_sweep_through_a_symlinked_home_or_ancestor() {
    let scratch = Scratch::new("aliased-home");
    let home = scratch.0.join("real/home");
    fs::create_dir_all(&home).unwrap();
    std::os::unix::fs::symlink(&home, scratch.0.join("home-link")).unwrap();
    std::os::unix::fs::symlink(scratch.0.join("real"), scratch.0.join("parent-link")).unwrap();
    for alias in [
        scratch.0.join("home-link"),
        scratch.0.join("parent-link/home"),
    ] {
        let root = alias.join("t");
        let folder = dir_in(&root, "room0001", "agent-001");
        fs::create_dir_all(&folder).unwrap();
        let open = folder.join("open.txt");
        fs::write(&open, b"keep").unwrap();
        let file = fs::File::open(&open).unwrap();
        fs::write(folder.join("stale.txt"), b"disposable").unwrap();
        let held = held_paths().expect("Linux can inspect the real open file");
        let trimmed = trim(&root, later(2 * HOUR), HOUR, &held);
        assert!(
            open.exists(),
            "a sweep through {alias:?} removed an open file"
        );
        assert!(!folder.join("stale.txt").exists());
        assert_eq!(trimmed.items, 1, "only the idle sibling is disposable");
        drop(file);
        trim(&root, later(2 * HOUR), HOUR, &held_paths().unwrap());
        assert!(!open.exists(), "the closed file becomes disposable");
    }
}

#[cfg(unix)]
#[test]
fn an_aliased_held_path_preserves_its_real_scratch_item() {
    let scratch = Scratch::new("aliased-holder");
    let folder = agent_folder(&scratch);
    std::os::unix::fs::symlink(&folder, scratch.0.join("alias")).unwrap();
    fs::write(folder.join("held.txt"), b"keep").unwrap();
    fs::write(folder.join("stale.txt"), b"disposable").unwrap();
    // Absolute Unix socket names can retain the alias used at bind time.
    let held = HeldPaths {
        paths: BTreeSet::from([scratch.0.join("alias/held.txt")]),
        ..HeldPaths::default()
    };
    let trimmed = trim(&scratch.0.join("t"), later(2 * HOUR), HOUR, &held);
    assert!(folder.join("held.txt").exists());
    assert!(!folder.join("stale.txt").exists());
    assert_eq!(trimmed.items, 1);
}

#[test]
fn a_symlink_is_removed_but_never_followed() {
    let scratch = Scratch::new("link");
    let folder = agent_folder(&scratch);
    let outside = scratch.0.join("workspace");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.rs"), b"fn main() {}").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, folder.join("to-workspace")).unwrap();
    trim(
        &scratch.0.join("t"),
        later(2 * HOUR),
        HOUR,
        &HeldPaths {
            paths: BTreeSet::from([outside.join("keep.rs")]),
            ..HeldPaths::default()
        },
    );
    #[cfg(unix)]
    assert!(!folder.join("to-workspace").is_symlink());
    assert!(
        outside.join("keep.rs").exists(),
        "the trim followed a link out of the temp folder"
    );
}

#[test]
fn ending_a_room_clears_its_temp_at_once() {
    let scratch = Scratch::new("room");
    let folder = agent_folder(&scratch);
    fs::write(folder.join("fresh.txt"), b"x").unwrap();
    let room = folder.parent().unwrap().to_path_buf();
    let other = dir_in(&scratch.0.join("t"), "room0002", "agent-001");
    fs::create_dir_all(&other).unwrap();
    clear_room_in(&scratch.0.join("t"), "room0001");
    assert!(!room.exists());
    assert!(other.exists(), "another Room's temp folder was cleared");
}

#[test]
fn ending_a_room_preserves_scratch_for_another_with_the_same_prefix() {
    let scratch = Scratch::new("shared-prefix");
    let root = scratch.0.join("t");
    let (ended, live) = ("18e4df7c1509db5b", "18e4df7c2509db5b");
    let agent = "agent-210eff29d53051337c3df0cbaeb69178";
    create_agent_directory(&root, ended, agent).unwrap();
    create_agent_directory(&root, live, agent).unwrap();
    let file = dir_in(&root, live, agent).join("keep.txt");
    fs::write(&file, b"live scratch").unwrap();
    clear_room_in(&root, ended);
    assert!(!room_dir(&root, ended).exists());
    assert_eq!(fs::read(&file).unwrap(), b"live scratch");
    #[cfg(unix)]
    {
        let socket = dir_in(&root, live, agent).join("live.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        clear_room_in(&root, ended);
        std::os::unix::net::UnixStream::connect(&socket).unwrap();
        listener.accept().unwrap();
    }
}

#[cfg(unix)]
#[test]
fn precreated_scratch_links_are_refused_without_touching_the_target() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("private");
    let outside = scratch.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(outside.join("keep"), b"preserved").unwrap();
    let root = scratch.0.join("t");
    std::os::unix::fs::symlink(&outside, &root).unwrap();
    assert!(create_agent_directory(&root, "room", "agent").is_err());
    assert_eq!(
        fs::metadata(&outside).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert!(outside.join("keep").exists());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn owned_permissive_temp_directories_are_repaired_to_0700_on_use() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("repair-root");
    let root = scratch.0.join("t");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();

    let agent_dir = create_agent_directory(&root, "room-1", "agent-1")
        .expect("owned 0755 root should be repaired to 0700");
    let room = agent_dir.parent().unwrap();
    assert_eq!(
        fs::symlink_metadata(&root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::symlink_metadata(room).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::symlink_metadata(&agent_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}

#[cfg(unix)]
#[test]
fn nested_permissive_temp_directories_are_repaired_to_0700_and_preserve_files() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("repair-nested");
    let root = scratch.0.join("t");
    let agent_dir = dir_in(&root, "room-nested", "agent-nested");
    let room = agent_dir.parent().unwrap();
    fs::create_dir_all(&agent_dir).unwrap();
    fs::write(agent_dir.join("existing.txt"), b"keep-me").unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(room, fs::Permissions::from_mode(0o775)).unwrap();
    fs::set_permissions(&agent_dir, fs::Permissions::from_mode(0o750)).unwrap();

    let repaired = create_agent_directory(&root, "room-nested", "agent-nested")
        .expect("owned nested permissive directories should be repaired to 0700");
    assert_eq!(repaired, agent_dir);
    for dir in [&root, room, &agent_dir] {
        assert_eq!(
            fs::symlink_metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700,
            "directory {} should be repaired to 0700",
            dir.display()
        );
    }
    assert_eq!(
        fs::read(agent_dir.join("existing.txt")).unwrap(),
        b"keep-me"
    );
}

#[cfg(unix)]
#[test]
fn nested_symlink_and_non_directory_are_refused_without_modifying_targets() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("nested-refusal");
    let outside = scratch.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();

    // Symlink at room level must be refused without touching target permissions.
    let root_room_link = scratch.0.join("t-room-link");
    fs::create_dir(&root_room_link).unwrap();
    fs::set_permissions(&root_room_link, fs::Permissions::from_mode(0o700)).unwrap();
    let room_link = room_dir(&root_room_link, "room-a");
    std::os::unix::fs::symlink(&outside, &room_link).unwrap();
    assert!(create_agent_directory(&root_room_link, "room-a", "agent-a").is_err());
    assert_eq!(
        fs::metadata(&outside).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // Symlink at agent level must be refused without touching target permissions.
    let root_agent_link = scratch.0.join("t-agent-link");
    let room_real = room_dir(&root_agent_link, "room-b");
    fs::create_dir_all(&room_real).unwrap();
    fs::set_permissions(&root_agent_link, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&room_real, fs::Permissions::from_mode(0o700)).unwrap();
    let agent_link = dir_in(&root_agent_link, "room-b", "agent-b");
    std::os::unix::fs::symlink(&outside, &agent_link).unwrap();
    assert!(create_agent_directory(&root_agent_link, "room-b", "agent-b").is_err());
    assert_eq!(
        fs::metadata(&outside).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // Non-directory file at root must be refused without changing its mode.
    let file_root = scratch.0.join("t-file");
    fs::write(&file_root, b"not-a-dir").unwrap();
    fs::set_permissions(&file_root, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(create_agent_directory(&file_root, "room-c", "agent-c").is_err());
    assert_eq!(
        fs::symlink_metadata(&file_root)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o644
    );
}

#[cfg(unix)]
#[test]
fn unowned_permissive_temp_directory_is_refused_without_modifying_mode() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("unowned");
    let other_uid = current_euid().wrapping_add(1);

    let root = scratch.0.join("t-root");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(create_agent_directory_for_uid(&root, "room-1", "agent-1", other_uid).is_err());
    assert_eq!(
        fs::symlink_metadata(&root).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // A missing path returns NotFound without creating anything, while an owned
    // permissive root is repaired in place without altering an unowned peer.
    let missing = scratch.0.join("t-missing");
    assert_eq!(
        check_or_repair_private_directory_for_uid(&missing, current_euid())
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound
    );
    assert!(!missing.exists());

    assert!(check_or_repair_private_directory_for_uid(&root, other_uid).is_err());
    assert_eq!(
        fs::symlink_metadata(&root).unwrap().permissions().mode() & 0o777,
        0o755
    );
    check_or_repair_private_directory_for_uid(&root, current_euid()).unwrap();
    assert_eq!(
        fs::symlink_metadata(&root).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[cfg(unix)]
#[test]
fn repair_never_modifies_temp_parent_sticky_dir_or_sibling_directories() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("parent-guard");

    // A sticky directory (like /tmp at 01777) must be refused without changing its mode.
    let sticky_parent = scratch.0.join("sticky-tmp");
    fs::create_dir(&sticky_parent).unwrap();
    fs::set_permissions(&sticky_parent, fs::Permissions::from_mode(0o1777)).unwrap();
    let sticky_before = fs::symlink_metadata(&sticky_parent)
        .unwrap()
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(
        ensure_private_directory(&sticky_parent)
            .expect_err("sticky temp parent must be refused")
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs::symlink_metadata(&sticky_parent)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        sticky_before,
        "sticky directory mode must remain untouched"
    );

    // The process's system/env temp_dir must never be chmodded even when owned.
    let env_tmp = std::env::temp_dir();
    let env_tmp_before = fs::symlink_metadata(&env_tmp).unwrap().permissions().mode() & 0o7777;
    assert_eq!(
        ensure_private_directory(&env_tmp)
            .expect_err("std::env::temp_dir() must be refused")
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        fs::symlink_metadata(&env_tmp).unwrap().permissions().mode() & 0o7777,
        env_tmp_before,
        "std::env::temp_dir() mode must remain untouched"
    );

    // Repairing a kernel's own temp root must leave its parent (01777 or 0755)
    // and any sibling cx-* directory owned by the same user completely untouched.
    let sibling = sticky_parent.join("cx-otherkernel0000");
    fs::create_dir(&sibling).unwrap();
    fs::set_permissions(&sibling, fs::Permissions::from_mode(0o755)).unwrap();

    let own_root = sticky_parent.join("cx-thiskernel0000");
    let room = room_dir(&own_root, "room-guard");
    let agent = dir_in(&own_root, "room-guard", "agent-guard");
    fs::create_dir_all(&agent).unwrap();
    fs::set_permissions(&own_root, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&room, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();

    let created = create_agent_directory(&own_root, "room-guard", "agent-guard").unwrap();
    assert_eq!(created, agent);
    assert_eq!(
        fs::symlink_metadata(&own_root)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::symlink_metadata(&sticky_parent)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        sticky_before,
        "parent of temp root must never be modified"
    );
    assert_eq!(
        fs::symlink_metadata(&sibling).unwrap().permissions().mode() & 0o777,
        0o755,
        "sibling kernel temp directory must never be modified"
    );

    // Configured temp parent accepts explicit override and short TMPDIR, and skips overly long TMPDIR.
    assert_eq!(
        configured_temp_parent_from(Some(sticky_parent.to_str().unwrap()), None),
        Some(sticky_parent.canonicalize().unwrap())
    );
    let long_dir = scratch
        .0
        .join("this-directory-name-is-intentionally-longer-than-twenty-eight-bytes");
    fs::create_dir(&long_dir).unwrap();
    assert_eq!(
        configured_temp_parent_from(None, Some(long_dir.to_str().unwrap())),
        None
    );

    // Inherited setgid (02700) on an owner-only directory under a `g+s` parent must be accepted
    // without error or permission loss, while permissive setgid (02755) is repaired to 0700.
    let setgid_private = scratch.0.join("setgid-private");
    fs::create_dir(&setgid_private).unwrap();
    fs::set_permissions(&setgid_private, fs::Permissions::from_mode(0o2700)).unwrap();
    ensure_private_directory(&setgid_private).expect("owner-only 02700 directory must be accepted");
    assert_eq!(
        fs::symlink_metadata(&setgid_private)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    let setgid_wide = scratch.0.join("setgid-wide");
    fs::create_dir(&setgid_wide).unwrap();
    fs::set_permissions(&setgid_wide, fs::Permissions::from_mode(0o2755)).unwrap();
    ensure_private_directory(&setgid_wide).expect("owned 02755 directory must be repaired");
    assert_eq!(
        fs::symlink_metadata(&setgid_wide)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );

    // A short symlink TMPDIR whose canonicalized target exceeds MAX_SHORT_TMPDIR_BYTES must be rejected.
    struct RemoveFileOnDrop(PathBuf);
    impl Drop for RemoveFileOnDrop {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let short_link = PathBuf::from(format!("/tmp/cx807l-{}", std::process::id()));
    let _ = fs::remove_file(&short_link);
    std::os::unix::fs::symlink(&long_dir, &short_link).unwrap();
    let _cleanup_link = RemoveFileOnDrop(short_link.clone());
    let resolved = configured_temp_parent_from(None, Some(short_link.to_str().unwrap()));
    assert_eq!(
        resolved, None,
        "short symlink expanding past MAX_SHORT_TMPDIR_BYTES after canonicalize must be skipped"
    );
}
