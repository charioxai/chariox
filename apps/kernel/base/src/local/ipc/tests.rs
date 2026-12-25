use super::*;

#[tokio::test]
async fn unix_listener_is_private_and_refuses_symlink_or_regular_file() {
    let root = std::env::temp_dir().join(format!("chx-ipc-{:016x}", rand::random::<u64>()));
    let path = root.join("private/kernel.sock");
    let listener = LocalIpcListener::bind(path.clone()).unwrap();
    assert_eq!(
        fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(LocalIpcListener::bind(path.clone()).is_err());
    drop(listener);
    assert!(!path.exists());
    fs::write(&path, "keep").unwrap();
    assert!(LocalIpcListener::bind(path.clone()).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "keep");
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(root.join("private"), root.join("link")).unwrap();
    assert!(LocalIpcListener::bind(root.join("link/kernel.sock")).is_err());
    fs::remove_file(root.join("link")).unwrap();
    fs::remove_dir_all(&root).unwrap();
}

fn directory_with_mode(mode: u32) -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!("chx-ipc-{:016x}", rand::random::<u64>()));
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(mode)).unwrap();
    directory
}

fn mode_of(directory: &std::path::Path) -> u32 {
    fs::metadata(directory).unwrap().permissions().mode() & 0o7777
}

/// Row 1028: a kernel whose socket was `/k.sock` set `/` to mode 700, and drill kernels with a
/// socket directly in `/tmp` did the same to `/tmp`. A directory that was already there is used
/// as it is.
#[tokio::test]
async fn a_socket_directory_that_was_already_there_is_never_changed() {
    // 755 like `/`, and sticky and open to all like `/tmp`.
    for mode in [0o755, 0o1777] {
        let directory = directory_with_mode(mode);
        let path = directory.join("kernel.sock");
        let listener = LocalIpcListener::bind(path.clone())
            .unwrap_or_else(|error| panic!("mode {mode:o}: {error}"));
        assert_eq!(
            mode_of(&directory),
            mode,
            "the kernel did not create this directory"
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(listener);
        fs::remove_dir_all(&directory).unwrap();
    }
}

/// Others who can write to the socket's directory could replace the socket: the kernel refuses
/// it, and still does not change it.
#[tokio::test]
async fn a_socket_directory_other_users_can_write_to_is_refused_and_not_changed() {
    let directory = directory_with_mode(0o777);
    let error = LocalIpcListener::bind(directory.join("kernel.sock"))
        .err()
        .expect("a directory others can write to is no place for the socket");
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(
        error
            .to_string()
            .contains("does not change a directory it did not create"),
        "{error}"
    );
    assert_eq!(mode_of(&directory), 0o777);
    assert!(!directory.join("kernel.sock").exists());
    fs::remove_dir_all(&directory).unwrap();
}

#[tokio::test]
async fn row390_second_bind_on_live_socket_names_path_reason_and_next_step() {
    let root = std::env::temp_dir().join(format!("chx-ipc-r390-{:016x}", rand::random::<u64>()));
    let path = root.join("private/kernel.sock");
    let listener = LocalIpcListener::bind(path.clone()).unwrap();
    let error = LocalIpcListener::bind(path.clone())
        .err()
        .expect("second kernel binding a live socket must be refused");
    assert_eq!(error.kind(), io::ErrorKind::AddrInUse, "{error}");
    let message = error.to_string();
    assert!(
        message.contains(&path.display().to_string()),
        "error should name the colliding socket path: {message}"
    );
    assert!(
        message.contains("already in use"),
        "error should state why startup was refused: {message}"
    );
    assert!(
        message.contains("CHARIOX_HOME") && message.contains("CHARIOX_DAEMON_SOCKET"),
        "error should name how to start a separate kernel: {message}"
    );
    drop(listener);
    fs::remove_dir_all(&root).unwrap();
}
