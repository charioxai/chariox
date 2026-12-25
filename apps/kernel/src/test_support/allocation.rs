pub use chariox_kernel_base::test_support::allocation::*;

#[global_allocator]
static COUNTING: chariox_kernel_base::test_support::allocation::Counting =
    chariox_kernel_base::test_support::allocation::Counting;

/// A kernel whose store holds `rooms` Rooms, none of them using triggers,
/// publications or steers.
pub fn runtime_with_rooms(rooms: usize) -> crate::runtime::state::KernelRuntimeState {
    let mut app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests())
        .expect("the kernel should boot");
    let mut sessions = crate::app::KernelSessionService::new(&mut app);
    for _ in 0..rooms {
        sessions
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .expect("the Room should be created");
    }
    crate::runtime::router::CommandRouter::with_interactive_capacity(
        std::sync::Arc::new(tokio::sync::Mutex::new(app)),
        1,
    )
    .runtime_state()
}
