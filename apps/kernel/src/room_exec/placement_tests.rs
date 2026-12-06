use super::placement::{ExecPlacement, PlacementFuture};
use super::queue_tests::{limited, queued, TempDir};
use super::*;
use crate::runtime::process_resources::SessionProcessOwner;

/// A second local kernel: its own Room exec service, pool and directory.
struct SecondKernel {
    service: RoomExecService,
    cwd: PathBuf,
    refuse: bool,
    /// Never answers what state a launch is in.
    silent: bool,
}

impl ExecPlacement for SecondKernel {
    fn open<'a>(
        &'a self,
        intent: &'a LaunchIntent,
        attributed_agent: Option<String>,
        deadline_unix_ms: Option<u64>,
    ) -> PlacementFuture<'a, String> {
        Box::pin(async move {
            if self.refuse {
                return Err(error(
                    "exec_target_refused",
                    "target kernel refused the launch",
                ));
            }
            self.service.open_launch(
                "room",
                "room",
                crate::session::DEFAULT_LOCAL_USER_ID,
                &self.cwd,
                &intent.command,
                &intent.command,
                None,
                attributed_agent,
                None,
                false,
                0,
                intent.timeout_ms,
                deadline_unix_ms,
                None,
                None,
            )
        })
    }
    fn write<'a>(&'a self, id: &'a str, offset: u64, data: &'a str) -> PlacementFuture<'a, u64> {
        Box::pin(async move { self.service.write("room", id, offset, data) })
    }
    fn close_stdin<'a>(&'a self, id: &'a str, offset: u64) -> PlacementFuture<'a, u64> {
        Box::pin(async move { self.service.close_stdin("room", id, offset) })
    }
    fn read<'a>(
        &'a self,
        id: &'a str,
        after_cursor: u64,
        wait: Duration,
    ) -> PlacementFuture<'a, ExecOutput> {
        Box::pin(async move { self.service.read("room", id, after_cursor, wait).await })
    }
    fn cancel<'a>(&'a self, id: &'a str) -> PlacementFuture<'a, ()> {
        Box::pin(async move { self.service.cancel("room", id) })
    }
    fn state<'a>(&'a self, id: &'a str) -> PlacementFuture<'a, Option<ExecState>> {
        Box::pin(async move {
            if self.silent {
                std::future::pending::<()>().await;
            }
            // An answer takes a round trip, as from a kernel over the relay.
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(self
                .service
                .list("room")
                .into_iter()
                .find(|exec| exec.exec_id == id)
                .map(|exec| exec.state))
        })
    }
}

fn second_kernel(cwd: &Path, refuse: bool) -> (RoomExecService, Arc<SecondKernel>) {
    let service = RoomExecService::default();
    let kernel = Arc::new(SecondKernel {
        service: service.clone(),
        cwd: cwd.to_path_buf(),
        refuse,
        silent: false,
    });
    (service, kernel)
}

fn open_held(service: &RoomExecService, cwd: &Path, script: &str, agent: Option<&str>) -> String {
    service
        .open_as(
            "room",
            crate::session::DEFAULT_LOCAL_USER_ID,
            cwd,
            &["/bin/bash".into(), "-c".into(), script.into()],
            None,
            agent.map(str::to_owned),
        )
        .unwrap()
}

#[tokio::test]
async fn held_launch_runs_on_the_second_kernel_with_the_same_io_and_its_agent() {
    let home = TempDir::new();
    let away = TempDir::new();
    let (second, target) = second_kernel(away.path(), false);
    let first = limited(0, u64::MAX / 2);
    let id = open_held(
        &first,
        home.path(),
        "pwd; cat; printf '\\377err' >&2; exit 7",
        Some("agent-1"),
    );
    queued(&first, &id).await;

    first.place("room", &id, "kernel-a", target).unwrap();
    let input = b"\x00bytes\xff";
    let encoded = base64::engine::general_purpose::STANDARD.encode(input);
    assert_eq!(
        first.write("room", &id, 0, &encoded).unwrap(),
        input.len() as u64
    );
    first.close_stdin("room", &id, input.len() as u64).unwrap();
    let (stdout, stderr, outcome) = super::tests::collect(&first, &id).await;

    let mut expected = format!("{}\n", away.path().canonicalize().unwrap().display()).into_bytes();
    expected.extend_from_slice(input);
    assert_eq!(
        stdout, expected,
        "ran in the second kernel's directory with the original stdin"
    );
    assert_eq!(stderr, b"\xfferr");
    assert_eq!(outcome, ExecOutcome::Exited { code: 7 });
    assert!(!first.has_running_work());
    let remote = second.list("room");
    assert_eq!(remote.len(), 1);
    assert_eq!(
        remote[0].owner,
        SessionProcessOwner::Agent("kernel-a/agent-1".into()),
        "the second kernel shows the owning agent of the first"
    );
    assert_eq!(
        first.list("room")[0].owner,
        SessionProcessOwner::Agent("agent-1".into())
    );
}

#[tokio::test]
async fn a_started_process_cannot_be_placed_elsewhere() {
    let away = TempDir::new();
    let (second, target) = second_kernel(away.path(), false);
    let first = RoomExecService::default();
    let id = super::tests::open(&first, "cat");
    tokio::time::timeout(Duration::from_secs(5), async {
        while first.list("room")[0].state != ExecState::Running {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let refused = first.place("room", &id, "kernel-a", target).unwrap_err();
    assert!(
        matches!(&refused, DaemonError::MachineRequest { code, .. } if code == "exec_not_queued"),
        "{refused}"
    );
    assert!(second.list("room").is_empty());
    first.close_stdin("room", &id, 0).unwrap();
    assert_eq!(
        super::tests::collect(&first, &id).await.2,
        ExecOutcome::Exited { code: 0 }
    );
}

#[tokio::test]
async fn cancelling_a_placed_launch_cancels_the_second_kernel_once() {
    let away = TempDir::new();
    let marker = away.path().join("marker");
    let (second, target) = second_kernel(away.path(), false);
    let first = limited(0, u64::MAX / 2);
    let id = open_held(
        &first,
        Path::new("/"),
        &format!("sleep 30; printf late > '{}'", marker.display()),
        None,
    );
    queued(&first, &id).await;
    first.place("room", &id, "kernel-a", target).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while second.list("room").is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    first.cancel("room", &id).unwrap();
    let (_, _, outcome) = super::tests::collect(&first, &id).await;
    assert!(matches!(outcome, ExecOutcome::Failed { .. }), "{outcome:?}");
    let remote = second.list("room");
    assert_eq!(remote.len(), 1, "one execution on the second kernel");
    let (_, _, remote_outcome) = super::tests::collect(&second, &remote[0].exec_id).await;
    assert!(matches!(remote_outcome, ExecOutcome::Failed { .. }));
    assert!(!marker.exists());
    assert!(!first.has_running_work());
}

#[tokio::test]
async fn a_refusing_target_ends_the_launch_without_running_it_at_home() {
    let home = TempDir::new();
    let away = TempDir::new();
    let marker = home.path().join("marker");
    let (second, target) = second_kernel(away.path(), true);
    let first = limited(0, u64::MAX / 2);
    let id = open_held(
        &first,
        home.path(),
        &format!("printf home > '{}'", marker.display()),
        None,
    );
    queued(&first, &id).await;
    first.place("room", &id, "kernel-a", target).unwrap();
    let (_, _, outcome) = super::tests::collect(&first, &id).await;
    match outcome {
        ExecOutcome::Failed { message } => {
            assert!(message.contains("target kernel refused"), "{message}")
        }
        other => panic!("{other:?}"),
    }
    assert!(second.list("room").is_empty());
    assert!(
        first.start_now("room", &id).is_err(),
        "a failed placement is final"
    );
    assert!(!marker.exists(), "the held command is not started at home");
}

#[tokio::test]
async fn capacity_freed_at_home_does_not_start_a_placed_launch() {
    let home = TempDir::new();
    let away = TempDir::new();
    let (second, target) = second_kernel(away.path(), false);
    let first = limited(32 * 1024 * 1024, u64::MAX / 2);
    let holder = super::tests::open(&first, "cat");
    tokio::time::timeout(Duration::from_secs(5), async {
        while first.list("room")[0].state != ExecState::Running {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let id = open_held(&first, home.path(), "pwd", None);
    queued(&first, &id).await;
    first.place("room", &id, "kernel-a", target).unwrap();
    first.close_stdin("room", &holder, 0).unwrap();
    assert_eq!(
        super::tests::collect(&first, &holder).await.2,
        ExecOutcome::Exited { code: 0 }
    );
    let (stdout, _, outcome) = super::tests::collect(&first, &id).await;
    assert_eq!(
        stdout,
        format!("{}\n", away.path().canonicalize().unwrap().display()).into_bytes(),
        "the freed capacity at home is not used for a placed launch"
    );
    assert_eq!(outcome, ExecOutcome::Exited { code: 0 });
    assert_eq!(second.list("room").len(), 1);
}

/// Row 526: a held launch placed on another kernel that holds it there too. Its own kernel took it
/// as running once the other kernel accepted it, so the owner's list never named the hold; listed,
/// it reads as held with that kernel's wait.
#[tokio::test]
async fn a_launch_placed_on_a_kernel_that_holds_it_lists_as_held_with_that_wait() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let second = limited(0, u64::MAX / 2);
    let target = Arc::new(SecondKernel {
        service: second.clone(),
        cwd: away.path().to_path_buf(),
        refuse: false,
        silent: false,
    });
    let id = open_held(&first, home.path(), "true", None);
    queued(&first, &id).await;
    first.place("room", &id, "kernel-a", target).unwrap();
    let remote = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(exec) = second.list("room").into_iter().next() {
                if matches!(exec.state, ExecState::Queued { .. })
                    && first.list("room")[0].state == ExecState::Running
                {
                    return exec;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the other kernel takes the launch and holds it");

    let listed = first.list_with_placed("room").await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].exec_id, id, "it keeps its own exec id here");
    assert_eq!(
        listed[0].state, remote.state,
        "listed here as the other kernel holds it"
    );
    first.cancel("room", &id).unwrap();
}

/// Places one held launch of `first` on a second kernel that holds it too; `silent`: that kernel
/// never says what state the launch is in. Returns once the other kernel took it.
async fn placed_and_held_there(first: &RoomExecService, home: &Path, away: &Path, silent: bool) {
    let second = limited(0, u64::MAX / 2);
    let target = Arc::new(SecondKernel {
        service: second.clone(),
        cwd: away.to_path_buf(),
        refuse: false,
        silent,
    });
    let id = open_held(first, home, "true", None);
    queued(first, &id).await;
    first.place("room", &id, "kernel-a", target).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !second
            .list("room")
            .iter()
            .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the other kernel takes the launch and holds it");
}

/// Reviewer P2 (row 526): a placed launch whose other kernel does not say it started reads as
/// starting, never as running, so a caller keeps asking for its hold.
#[tokio::test]
async fn a_placed_launch_the_other_kernel_has_not_confirmed_reads_as_starting() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    placed_and_held_there(&first, home.path(), away.path(), true).await;
    let listed = first.list_with_placed("room").await;
    assert_eq!(listed[0].state, ExecState::Starting, "{listed:?}");
}

/// Reviewer P2 (row 526): one list asks every other kernel at once, within one bound, however
/// many do not answer; one that answers still names its hold.
#[tokio::test]
async fn a_list_asks_every_placement_target_at_once_within_one_bound() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    for _ in 0..3 {
        placed_and_held_there(&first, home.path(), away.path(), true).await;
    }
    placed_and_held_there(&first, home.path(), away.path(), false).await;
    let started = std::time::Instant::now();
    let listed = first.list_with_placed("room").await;
    assert!(
        started.elapsed() < PLACED_STATE_WAIT + Duration::from_secs(2),
        "the list took {:?}",
        started.elapsed()
    );
    assert_eq!(listed.len(), 4);
    assert_eq!(
        listed
            .iter()
            .filter(|exec| matches!(exec.state, ExecState::Queued { .. }))
            .count(),
        1,
        "{listed:?}"
    );
}

/// Reviewer P2 (row 526): more silent targets than one list asks at a time, and one that answers,
/// last in list order. A later list gives that target its turn, so its hold is named.
#[tokio::test]
async fn a_target_that_answers_gets_its_turn_behind_more_silent_targets_than_a_list_asks() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let mut ids = Vec::new();
    for _ in 0..=PLACED_STATE_ASKS {
        let id = open_held(&first, home.path(), "true", None);
        queued(&first, &id).await;
        ids.push(id);
    }
    ids.sort();
    let answering = limited(0, u64::MAX / 2);
    for (n, id) in ids.iter().enumerate() {
        let last = n == ids.len() - 1;
        let target = Arc::new(SecondKernel {
            service: if last {
                answering.clone()
            } else {
                limited(0, u64::MAX / 2)
            },
            cwd: away.path().to_path_buf(),
            refuse: false,
            silent: !last,
        });
        first.place("room", id, "kernel-a", target).unwrap();
    }
    let responsive = ids.last().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !answering
            .list("room")
            .iter()
            .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
            || first
                .list("room")
                .iter()
                .any(|exec| exec.state != ExecState::Running)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("every launch is taken by its other kernel");
    let mut named = false;
    for _ in 0..2 {
        let listed = first.list_with_placed("room").await;
        named |= listed.iter().any(|exec| {
            &exec.exec_id == responsive && matches!(exec.state, ExecState::Queued { .. })
        });
    }
    assert!(named, "the answering target's hold was never named");
}

/// Reviewer P2 (row 526): lists from another Room interleave with this Room's lists, and this Room
/// has twice as many silent targets as one list asks, the one that answers last. This Room's next
/// list still asks the targets its last list did not reach, so that target's hold is named.
#[tokio::test]
async fn interleaved_lists_from_another_room_leave_each_room_its_own_turns() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let mut ids = Vec::new();
    for _ in 0..2 * PLACED_STATE_ASKS {
        let id = open_held(&first, home.path(), "true", None);
        queued(&first, &id).await;
        ids.push(id);
    }
    ids.sort();
    let other = first
        .open_as(
            "other",
            crate::session::DEFAULT_LOCAL_USER_ID,
            home.path(),
            &["/bin/bash".into(), "-c".into(), "true".into()],
            None,
            None,
        )
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !first
            .list("other")
            .iter()
            .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the other Room's launch is held");
    let answering = limited(0, u64::MAX / 2);
    for (n, id) in ids.iter().enumerate() {
        let last = n == ids.len() - 1;
        let target = Arc::new(SecondKernel {
            service: if last {
                answering.clone()
            } else {
                limited(0, u64::MAX / 2)
            },
            cwd: away.path().to_path_buf(),
            refuse: false,
            silent: !last,
        });
        first.place("room", id, "kernel-a", target).unwrap();
    }
    let other_target = Arc::new(SecondKernel {
        service: limited(0, u64::MAX / 2),
        cwd: away.path().to_path_buf(),
        refuse: false,
        silent: false,
    });
    first
        .place("other", &other, "kernel-a", other_target.clone())
        .unwrap();
    let responsive = ids.last().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !answering
            .list("room")
            .iter()
            .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
            || !other_target
                .service
                .list("room")
                .iter()
                .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
            || ["room", "other"].iter().any(|room| {
                first
                    .list(room)
                    .iter()
                    .any(|exec| exec.state != ExecState::Running)
            })
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("every launch is taken by its other kernel");
    let mut named = false;
    for _ in 0..3 {
        let listed = first.list_with_placed("room").await;
        named |= listed.iter().any(|exec| {
            &exec.exec_id == responsive && matches!(exec.state, ExecState::Queued { .. })
        });
        first.list_with_placed("other").await;
    }
    assert!(named, "the answering target's hold was never named");
}

/// A target that counts how often it is asked for a launch's state, and answers after `delay`.
struct Counted {
    inner: Arc<SecondKernel>,
    asks: std::sync::atomic::AtomicUsize,
    delay: Duration,
}

impl ExecPlacement for Counted {
    fn open<'a>(
        &'a self,
        intent: &'a LaunchIntent,
        attributed_agent: Option<String>,
        deadline_unix_ms: Option<u64>,
    ) -> PlacementFuture<'a, String> {
        self.inner.open(intent, attributed_agent, deadline_unix_ms)
    }
    fn write<'a>(&'a self, id: &'a str, offset: u64, data: &'a str) -> PlacementFuture<'a, u64> {
        self.inner.write(id, offset, data)
    }
    fn close_stdin<'a>(&'a self, id: &'a str, offset: u64) -> PlacementFuture<'a, u64> {
        self.inner.close_stdin(id, offset)
    }
    fn read<'a>(
        &'a self,
        id: &'a str,
        after_cursor: u64,
        wait: Duration,
    ) -> PlacementFuture<'a, ExecOutput> {
        self.inner.read(id, after_cursor, wait)
    }
    fn cancel<'a>(&'a self, id: &'a str) -> PlacementFuture<'a, ()> {
        self.inner.cancel(id)
    }
    fn state<'a>(&'a self, id: &'a str) -> PlacementFuture<'a, Option<ExecState>> {
        Box::pin(async move {
            self.asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            self.inner.state(id).await
        })
    }
}

/// Places `count` held launches of `first`, each on its own second kernel that holds it too, and
/// waits until every one is held there.
async fn placed_held_there(
    first: &RoomExecService,
    home: &Path,
    away: &Path,
    count: usize,
    delay: Duration,
) -> Vec<(String, Arc<Counted>)> {
    let mut placed = Vec::new();
    for _ in 0..count {
        let id = open_held(first, home, "true", None);
        queued(first, &id).await;
        let target = Arc::new(Counted {
            inner: Arc::new(SecondKernel {
                service: limited(0, u64::MAX / 2),
                cwd: away.to_path_buf(),
                refuse: false,
                silent: false,
            }),
            asks: Default::default(),
            delay,
        });
        first
            .place("room", &id, "kernel-a", target.clone())
            .unwrap();
        placed.push((id, target));
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while placed.iter().any(|(_, target)| {
            !target
                .inner
                .service
                .list("room")
                .iter()
                .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
        }) || first
            .list("room")
            .iter()
            .any(|exec| exec.state != ExecState::Running)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("every launch is held by its other kernel");
    placed
}

/// Reviewer P2 (row 526): one more answering target than a list asks at a time. Asks that end free
/// their slot for the next launch within the same bound, so one list names every hold.
#[tokio::test]
async fn one_list_names_every_hold_when_more_targets_answer_than_it_asks_at_a_time() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let placed = placed_held_there(
        &first,
        home.path(),
        away.path(),
        PLACED_STATE_ASKS + 1,
        Duration::ZERO,
    )
    .await;
    let listed = first.list_with_placed("room").await;
    for (id, _) in &placed {
        assert!(
            listed
                .iter()
                .any(|exec| &exec.exec_id == id && matches!(exec.state, ExecState::Queued { .. })),
            "{id} not named as held: {listed:?}"
        );
    }
}

/// Reviewer P2 (row 526): two lists at once ask a launch's kernel once between them, so a delayed
/// answer never lands after a newer one, and both name the hold that one ask found.
#[tokio::test]
async fn simultaneous_lists_ask_a_launchs_kernel_once_at_a_time() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let placed = placed_held_there(
        &first,
        home.path(),
        away.path(),
        1,
        Duration::from_millis(300),
    )
    .await;
    let (one, two) = tokio::join!(
        first.list_with_placed("room"),
        first.list_with_placed("room")
    );
    assert_eq!(
        placed[0].1.asks.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "{one:?} {two:?}"
    );
    for listed in [&one, &two] {
        assert!(
            listed
                .iter()
                .any(|exec| matches!(exec.state, ExecState::Queued { .. })),
            "{listed:?}"
        );
    }
}

/// Reviewer P2 (row 526): a list waits for a free ask behind slow kernels while another list
/// confirms a later launch started. The first list does not ask that launch's kernel again.
#[tokio::test]
async fn a_start_confirmed_while_a_list_waits_for_an_ask_is_not_asked_again() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let mut ids = (0..=PLACED_STATE_ASKS)
        .map(|_| open_held(&first, home.path(), "true", None))
        .collect::<Vec<_>>();
    for id in &ids {
        queued(&first, id).await;
    }
    // The launch that starts there is last in every list's first asks.
    ids.sort();
    let id = ids.pop().unwrap();
    for slow in &ids {
        let target = Arc::new(Counted {
            inner: Arc::new(SecondKernel {
                service: limited(0, u64::MAX / 2),
                cwd: away.path().to_path_buf(),
                refuse: false,
                silent: false,
            }),
            asks: Default::default(),
            delay: Duration::from_millis(500),
        });
        first.place("room", slow, "kernel-a", target).unwrap();
    }
    let (_runs_there, inner) = second_kernel(away.path(), false);
    let target = Arc::new(Counted {
        inner,
        asks: Default::default(),
        delay: Duration::ZERO,
    });
    first
        .place("room", &id, "kernel-a", target.clone())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while first
            .list("room")
            .iter()
            .any(|exec| exec.state != ExecState::Running)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("every launch is taken by its other kernel");
    let waiting = first.list_with_placed("room");
    let confirming = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        first.list_with_placed("room").await
    };
    let (_, confirmed) = tokio::join!(waiting, confirming);
    assert!(
        first.inner.records.lock().unwrap()[&id]
            .place
            .borrow()
            .as_ref()
            .unwrap()
            .started_there
            .load(std::sync::atomic::Ordering::Acquire),
        "{confirmed:?}"
    );
    assert_eq!(target.asks.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// Row 842 (interleaved CLI lookup): one list has `PLACED_STATE_ASKS` silent placements in flight
/// while a second list (and a third) looks up a ninth responsive placement under a caller deadline
/// shorter than the silent probes. Both overlapping lists return promptly with the ninth hold
/// instead of blocking on the first list's silent asks.
#[tokio::test]
async fn overlapping_list_returns_responsive_hold_without_waiting_on_silent_peers() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let mut ids = (0..=PLACED_STATE_ASKS)
        .map(|_| open_held(&first, home.path(), "true", None))
        .collect::<Vec<_>>();
    for id in &ids {
        queued(&first, id).await;
    }
    ids.sort();
    let responsive = ids.pop().unwrap();
    let mut silent_targets = Vec::new();
    for silent_id in &ids {
        let target = Arc::new(Counted {
            inner: Arc::new(SecondKernel {
                service: limited(0, u64::MAX / 2),
                cwd: away.path().to_path_buf(),
                refuse: false,
                silent: true,
            }),
            asks: Default::default(),
            delay: Duration::ZERO,
        });
        first
            .place("room", silent_id, "kernel-a", target.clone())
            .unwrap();
        silent_targets.push(target);
    }
    let answering = Arc::new(Counted {
        inner: Arc::new(SecondKernel {
            service: limited(0, u64::MAX / 2),
            cwd: away.path().to_path_buf(),
            refuse: false,
            silent: false,
        }),
        asks: Default::default(),
        delay: Duration::ZERO,
    });
    first
        .place("room", &responsive, "kernel-a", answering.clone())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !answering
            .inner
            .service
            .list("room")
            .iter()
            .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
            || silent_targets.iter().any(|target| {
                !target
                    .inner
                    .service
                    .list("room")
                    .iter()
                    .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
            })
            || first
                .list("room")
                .iter()
                .any(|exec| exec.state != ExecState::Running)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("every launch is held by its other kernel");

    let bg_service = first.clone();
    let slow_list = tokio::spawn(async move { bg_service.list_with_placed("room").await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while silent_targets
            .iter()
            .any(|target| target.asks.load(std::sync::atomic::Ordering::SeqCst) == 0)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("first list started all silent probes");

    // Second list (CLI's final lookup with a shorter deadline than the silent probes):
    // must learn and return the ninth responsive hold without waiting on the eight silent asks.
    let second = tokio::time::timeout(Duration::from_secs(1), first.list_with_placed("room"))
        .await
        .expect("second list returned within caller deadline");
    assert!(
        second.iter().any(|exec| {
            exec.exec_id == responsive && matches!(exec.state, ExecState::Queued { .. })
        }),
        "second list missed the responsive hold: {second:?}"
    );

    // Third overlapping list while the first list's silent probes are still pending:
    // even though the responsive launch now has a newer `asked_at` than the eight silent peers,
    // the third list must still probe it without blocking on the occupied silent slots.
    let third = tokio::time::timeout(Duration::from_secs(1), first.list_with_placed("room"))
        .await
        .expect("third list returned within caller deadline");
    assert!(
        third.iter().any(|exec| {
            exec.exec_id == responsive && matches!(exec.state, ExecState::Queued { .. })
        }),
        "third list missed the responsive hold: {third:?}"
    );

    slow_list.abort();
    let _ = slow_list.await;
}

/// Row 842: when every unconfirmed placement is already being asked by another list (7 silent +
/// 1 delayed responsive), an overlapping list waits only until the first usable answer instead of
/// staying open for the remaining silent probes.
#[tokio::test]
async fn overlapping_list_waits_on_in_flight_asks_only_until_first_usable_answer() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let mut ids = (0..PLACED_STATE_ASKS)
        .map(|_| open_held(&first, home.path(), "true", None))
        .collect::<Vec<_>>();
    for id in &ids {
        queued(&first, id).await;
    }
    ids.sort();
    let responsive = ids.pop().unwrap();
    let mut silent_targets = Vec::new();
    for silent_id in &ids {
        let target = Arc::new(Counted {
            inner: Arc::new(SecondKernel {
                service: limited(0, u64::MAX / 2),
                cwd: away.path().to_path_buf(),
                refuse: false,
                silent: true,
            }),
            asks: Default::default(),
            delay: Duration::ZERO,
        });
        first
            .place("room", silent_id, "kernel-a", target.clone())
            .unwrap();
        silent_targets.push(target);
    }
    let answering = Arc::new(Counted {
        inner: Arc::new(SecondKernel {
            service: limited(0, u64::MAX / 2),
            cwd: away.path().to_path_buf(),
            refuse: false,
            silent: false,
        }),
        asks: Default::default(),
        delay: Duration::from_millis(300),
    });
    first
        .place("room", &responsive, "kernel-a", answering.clone())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !answering
            .inner
            .service
            .list("room")
            .iter()
            .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
            || silent_targets.iter().any(|target| {
                !target
                    .inner
                    .service
                    .list("room")
                    .iter()
                    .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
            })
            || first
                .list("room")
                .iter()
                .any(|exec| exec.state != ExecState::Running)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("every launch is held by its other kernel");

    let bg_service = first.clone();
    let slow_list = tokio::spawn(async move { bg_service.list_with_placed("room").await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while answering.asks.load(std::sync::atomic::Ordering::SeqCst) == 0
            || silent_targets
                .iter()
                .any(|target| target.asks.load(std::sync::atomic::Ordering::SeqCst) == 0)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("first list started all probes");

    let second = tokio::time::timeout(Duration::from_millis(1500), first.list_with_placed("room"))
        .await
        .expect("second list returned as soon as the first usable answer arrived");
    assert!(
        second.iter().any(|exec| {
            exec.exec_id == responsive && matches!(exec.state, ExecState::Queued { .. })
        }),
        "second list missed the shared responsive hold: {second:?}"
    );
    assert_eq!(
        answering.asks.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "shared the first list's in-flight ask instead of probing twice"
    );

    slow_list.abort();
    let _ = slow_list.await;
}

/// Row 842: if a list drops its in-flight ask before receiving an answer, a second list waiting on
/// that ask takes over and reads the hold within its own budget.
#[tokio::test]
async fn overlapping_list_takes_over_when_in_flight_ask_is_dropped() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let placed = placed_held_there(
        &first,
        home.path(),
        away.path(),
        1,
        Duration::from_millis(250),
    )
    .await;
    let (id, target) = &placed[0];

    let bg_service = first.clone();
    let cancelled_list = tokio::spawn(async move { bg_service.list_with_placed("room").await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while target.asks.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("first list started its probe");

    let second_service = first.clone();
    let second_list = tokio::spawn(async move { second_service.list_with_placed("room").await });
    tokio::time::sleep(Duration::from_millis(40)).await;
    cancelled_list.abort();
    let _ = cancelled_list.await;

    let listed = tokio::time::timeout(Duration::from_millis(1500), second_list)
        .await
        .expect("second list took over within caller deadline")
        .unwrap();
    assert!(
        listed
            .iter()
            .any(|exec| &exec.exec_id == id && matches!(exec.state, ExecState::Queued { .. })),
        "second list missed the hold after takeover: {listed:?}"
    );
}

/// Helper for multi-placement overlapping-list tests: places `silent_count` silent launches plus a
/// fast responsive launch (`delay: 0`) and a slower responsive launch (`delay: slow_delay`), and
/// waits until every launch is held by its other kernel.
async fn placed_siblings_with_silent_peers(
    first: &RoomExecService,
    home: &Path,
    away: &Path,
    silent_count: usize,
    slow_delay: Duration,
) -> (
    String,
    Arc<Counted>,
    String,
    Arc<Counted>,
    Vec<Arc<Counted>>,
) {
    let mut ids = (0..silent_count + 2)
        .map(|_| open_held(first, home, "true", None))
        .collect::<Vec<_>>();
    for id in &ids {
        queued(first, id).await;
    }
    ids.sort();
    let slow_id = ids.pop().unwrap();
    let fast_id = ids.pop().unwrap();
    let mut silent_targets = Vec::new();
    for silent_id in &ids {
        let target = Arc::new(Counted {
            inner: Arc::new(SecondKernel {
                service: limited(0, u64::MAX / 2),
                cwd: away.to_path_buf(),
                refuse: false,
                silent: true,
            }),
            asks: Default::default(),
            delay: Duration::ZERO,
        });
        first
            .place("room", silent_id, "kernel-a", target.clone())
            .unwrap();
        silent_targets.push(target);
    }
    let fast_target = Arc::new(Counted {
        inner: Arc::new(SecondKernel {
            service: limited(0, u64::MAX / 2),
            cwd: away.to_path_buf(),
            refuse: false,
            silent: false,
        }),
        asks: Default::default(),
        delay: Duration::ZERO,
    });
    first
        .place("room", &fast_id, "kernel-a", fast_target.clone())
        .unwrap();
    let slow_target = Arc::new(Counted {
        inner: Arc::new(SecondKernel {
            service: limited(0, u64::MAX / 2),
            cwd: away.to_path_buf(),
            refuse: false,
            silent: false,
        }),
        asks: Default::default(),
        delay: slow_delay,
    });
    first
        .place("room", &slow_id, "kernel-a", slow_target.clone())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !fast_target
            .inner
            .service
            .list("room")
            .iter()
            .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
            || !slow_target
                .inner
                .service
                .list("room")
                .iter()
                .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
            || silent_targets.iter().any(|target| {
                !target
                    .inner
                    .service
                    .list("room")
                    .iter()
                    .any(|exec| matches!(exec.state, ExecState::Queued { .. }))
            })
            || first
                .list("room")
                .iter()
                .any(|exec| exec.state != ExecState::Running)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("every launch is held by its other kernel");
    (fast_id, fast_target, slow_id, slow_target, silent_targets)
}

/// Row 842 (r1 P2): when both a fast (20 ms) and a slower (250 ms) responsive placement are in
/// flight alongside silent peers, an overlapping list does not drop the slower responsive sibling
/// on the first fast answer, and still finishes well before the silent peers' 5 s probe timeout.
#[tokio::test]
async fn overlapping_list_captures_slower_in_flight_sibling_when_both_are_in_flight() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let (fast_id, fast_target, slow_id, slow_target, silent_targets) =
        placed_siblings_with_silent_peers(
            &first,
            home.path(),
            away.path(),
            PLACED_STATE_ASKS - 2,
            Duration::from_millis(250),
        )
        .await;

    let bg_service = first.clone();
    let slow_list = tokio::spawn(async move { bg_service.list_with_placed("room").await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while fast_target.asks.load(std::sync::atomic::Ordering::SeqCst) == 0
            || slow_target.asks.load(std::sync::atomic::Ordering::SeqCst) == 0
            || silent_targets
                .iter()
                .any(|target| target.asks.load(std::sync::atomic::Ordering::SeqCst) == 0)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first list started all probes");

    let second = tokio::time::timeout(Duration::from_millis(1500), first.list_with_placed("room"))
        .await
        .expect("second list returned well before silent peers' timeout");
    assert!(
        second.iter().any(|exec| {
            exec.exec_id == fast_id && matches!(exec.state, ExecState::Queued { .. })
        }),
        "second list missed fast sibling: {second:?}"
    );
    assert!(
        second.iter().any(|exec| {
            exec.exec_id == slow_id && matches!(exec.state, ExecState::Queued { .. })
        }),
        "second list dropped slower in-flight sibling: {second:?}"
    );
    assert_eq!(
        fast_target.asks.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "shared fast sibling's in-flight ask"
    );
    assert_eq!(
        slow_target.asks.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "shared slower sibling's in-flight ask"
    );

    slow_list.abort();
    let _ = slow_list.await;
}

/// Row 842 (r1 P2): when a first list already finished probing a fast sibling while still probing
/// a slower sibling (250 ms) and silent peers, an overlapping list probes the free fast sibling
/// AND still waits within a bounded grace window to capture the slower in-flight sibling without
/// waiting 5 s on the silent peers.
#[tokio::test]
async fn overlapping_list_captures_in_flight_sibling_after_probing_free_fast_launch() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let (fast_id, fast_target, slow_id, slow_target, silent_targets) =
        placed_siblings_with_silent_peers(
            &first,
            home.path(),
            away.path(),
            PLACED_STATE_ASKS - 2,
            Duration::from_millis(250),
        )
        .await;
    let fast_placed = first.inner.records.lock().unwrap()[&fast_id]
        .place
        .borrow()
        .as_ref()
        .unwrap()
        .clone();
    let slow_placed = first.inner.records.lock().unwrap()[&slow_id]
        .place
        .borrow()
        .as_ref()
        .unwrap()
        .clone();

    let bg_service = first.clone();
    let slow_list = tokio::spawn(async move { bg_service.list_with_placed("room").await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while fast_placed.last_seen_there().is_none()
            || slow_target.asks.load(std::sync::atomic::Ordering::SeqCst) == 0
            || silent_targets
                .iter()
                .any(|target| target.asks.load(std::sync::atomic::Ordering::SeqCst) == 0)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("first list finished fast probe while slow and silent probes remain in flight");
    assert!(
        slow_placed.last_seen_there().is_none(),
        "slower sibling should still be in flight when second list starts"
    );

    let second = tokio::time::timeout(Duration::from_millis(1500), first.list_with_placed("room"))
        .await
        .expect("second list returned well before silent peers' timeout");
    assert!(
        second.iter().any(|exec| {
            exec.exec_id == fast_id && matches!(exec.state, ExecState::Queued { .. })
        }),
        "second list missed free fast sibling: {second:?}"
    );
    assert!(
        second.iter().any(|exec| {
            exec.exec_id == slow_id && matches!(exec.state, ExecState::Queued { .. })
        }),
        "second list skipped waiting for slower in-flight sibling after probing free fast launch: {second:?}"
    );
    assert_eq!(
        fast_target.asks.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "second list probed the already-free fast sibling"
    );
    assert_eq!(
        slow_target.asks.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "second list shared the slower sibling's in-flight ask"
    );

    slow_list.abort();
    let _ = slow_list.await;
}

/// Row 842 (r1 P2): with zero silent peers, an overlapping list captures both fast (20 ms) and
/// slower (250 ms) in-flight siblings and returns as soon as the slower sibling answers (without
/// waiting out the grace window).
#[tokio::test]
async fn overlapping_list_captures_both_responsive_siblings_without_silent_peers() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let (fast_id, fast_target, slow_id, slow_target, _) = placed_siblings_with_silent_peers(
        &first,
        home.path(),
        away.path(),
        0,
        Duration::from_millis(250),
    )
    .await;

    let bg_service = first.clone();
    let first_list = tokio::spawn(async move { bg_service.list_with_placed("room").await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while fast_target.asks.load(std::sync::atomic::Ordering::SeqCst) == 0
            || slow_target.asks.load(std::sync::atomic::Ordering::SeqCst) == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first list started both probes");

    let started = std::time::Instant::now();
    let second = tokio::time::timeout(Duration::from_millis(1000), first.list_with_placed("room"))
        .await
        .expect("second list returned promptly");
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "second list waited longer than needed after all in-flight asks ended: {:?}",
        started.elapsed()
    );
    for id in [&fast_id, &slow_id] {
        assert!(
            second
                .iter()
                .any(|exec| &exec.exec_id == id && matches!(exec.state, ExecState::Queued { .. })),
            "second list missed sibling {id}: {second:?}"
        );
    }
    assert_eq!(
        fast_target.asks.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(
        slow_target.asks.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    let _ = first_list.await;
}

/// Row 842 (r1 P3): dropping a `try_ask` future at/past its deadline after a substantial probe
/// budget records `AskEnd::Settled` rather than `AskEnd::Interrupted`, so a waiting list does not
/// immediately retry the silent target. Dropping before `deadline` or with an insufficient budget
/// still records `AskEnd::Interrupted` so a waiting list takes over.
#[tokio::test]
async fn in_flight_guard_dropped_at_deadline_records_settled_when_budget_was_substantial() {
    let home = TempDir::new();
    let away = TempDir::new();
    let first = limited(0, u64::MAX / 2);
    let id = open_held(&first, home.path(), "true", None);
    queued(&first, &id).await;
    let silent = Arc::new(Counted {
        inner: Arc::new(SecondKernel {
            service: limited(0, u64::MAX / 2),
            cwd: away.path().to_path_buf(),
            refuse: false,
            silent: true,
        }),
        asks: Default::default(),
        delay: Duration::ZERO,
    });
    first
        .place("room", &id, "kernel-a", silent.clone())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while first.list("room")[0].state != ExecState::Running {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("placed launch taken by target");
    let placed = first.inner.records.lock().unwrap()[&id]
        .place
        .borrow()
        .as_ref()
        .unwrap()
        .clone();

    tokio::time::pause();

    // Case 1: substantial budget (full PLACED_STATE_WAIT), dropped AT deadline without polling
    // its inner timeout error branch -> must record Settled so the waiting list does NOT retry.
    let listed_at = std::time::Instant::now();
    let deadline = tokio::time::Instant::now() + PLACED_STATE_WAIT;
    let mut ask = Box::pin(placed.try_ask(listed_at, deadline));
    tokio::select! {
        biased;
        _ = &mut ask => panic!("silent probe must not complete before deadline"),
        _ = tokio::task::yield_now() => {}
    }
    assert_eq!(silent.asks.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Start a waiting list slightly later so its own deadline extends past `deadline`.
    tokio::time::advance(Duration::from_millis(100)).await;
    let waiting_service = first.clone();
    let waiting_list = tokio::spawn(async move { waiting_service.list_with_placed("room").await });
    tokio::time::advance(Duration::from_millis(10)).await;

    // Advance right to `deadline` and drop `ask` without polling it again.
    tokio::time::advance(PLACED_STATE_WAIT - Duration::from_millis(110)).await;
    drop(ask);

    let listed = tokio::time::timeout(Duration::from_millis(200), waiting_list)
        .await
        .expect("waiting list completed")
        .unwrap();
    assert_eq!(listed[0].state, ExecState::Starting);
    assert_eq!(
        silent.asks.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "settled ask dropped at deadline must not trigger an immediate retry"
    );

    // Case 2: insufficient budget (< PLACED_STATE_WAIT / 2), dropped at deadline -> must record
    // Interrupted so a waiting list takes over and probes the target.
    let short_budget = PLACED_STATE_WAIT / 4;
    let short_listed_at = std::time::Instant::now();
    let short_deadline = tokio::time::Instant::now() + short_budget;
    let mut short_ask = Box::pin(placed.try_ask(short_listed_at, short_deadline));
    tokio::select! {
        biased;
        _ = &mut short_ask => panic!("silent probe must not complete before short deadline"),
        _ = tokio::task::yield_now() => {}
    }
    assert_eq!(silent.asks.load(std::sync::atomic::Ordering::SeqCst), 2);

    tokio::time::advance(Duration::from_millis(50)).await;
    let waiting_service = first.clone();
    let retrying_list = tokio::spawn(async move { waiting_service.list_with_placed("room").await });
    tokio::time::advance(Duration::from_millis(10)).await;

    tokio::time::advance(short_budget - Duration::from_millis(60)).await;
    drop(short_ask);
    tokio::time::advance(Duration::from_millis(10)).await;
    assert_eq!(
        silent.asks.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "insufficient-budget ask dropped at deadline must stay Interrupted and allow takeover"
    );
    retrying_list.abort();
    let _ = retrying_list.await;

    // Case 3: substantial budget, genuinely cancelled BEFORE deadline -> must record Interrupted
    // so a waiting list takes over.
    let cancel_listed_at = std::time::Instant::now();
    let cancel_deadline = tokio::time::Instant::now() + PLACED_STATE_WAIT;
    let mut cancel_ask = Box::pin(placed.try_ask(cancel_listed_at, cancel_deadline));
    tokio::select! {
        biased;
        _ = &mut cancel_ask => panic!("silent probe must not complete before cancel"),
        _ = tokio::task::yield_now() => {}
    }
    assert_eq!(silent.asks.load(std::sync::atomic::Ordering::SeqCst), 4);

    let waiting_service = first.clone();
    let takeover_list = tokio::spawn(async move { waiting_service.list_with_placed("room").await });
    tokio::time::advance(Duration::from_millis(500)).await;
    drop(cancel_ask);
    tokio::time::advance(Duration::from_millis(10)).await;
    assert_eq!(
        silent.asks.load(std::sync::atomic::Ordering::SeqCst),
        5,
        "ask cancelled before deadline must stay Interrupted and allow takeover"
    );
    takeover_list.abort();
    let _ = takeover_list.await;
}
