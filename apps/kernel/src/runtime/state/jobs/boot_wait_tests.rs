//! A job sent to a machine it acquires waits for that machine to boot, as long as machines really
//! take, and runs there. The service double's machine boots in simulated minutes: the clock is
//! paused from the acquisition until the boot ends, and runs normally for the job itself.
use super::cleanup_tests::service_by_action;
use super::*;

/// Boat machines took 5 to 7 minutes to become ready on staging.
const BOOT: Duration = Duration::from_secs(6 * 60);

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Interrupt {
    #[default]
    None,
    /// The service is briefly unavailable once while the machine boots.
    Once,
    /// Every status read fails with a retryable 503 from 2 min onward through the boot limit.
    ThroughDeadline,
}

#[derive(Default)]
struct Machine {
    /// When the service created the machine, on the test's clock.
    created: Option<tokio::time::Instant>,
    /// How long after its creation the job was given up, when it was.
    cancelled_after: Option<Duration>,
    booted: bool,
    released: bool,
    interrupt: Interrupt,
}

impl Machine {
    /// The boot is over: the clock runs normally again.
    fn end_boot(&mut self) {
        if !self.booted {
            self.booted = true;
            tokio::time::resume();
        }
    }
}

fn answer(state: &str, kernel_id: &str) -> serde_json::Value {
    let target = (state == "ready").then(|| {
        serde_json::json!({"kernel_id":kernel_id,"machine_id":"boot-machine",
            "relay_realm_id":"realm","key_thumbprint":"a".repeat(64)})
    });
    serde_json::json!({"kind":"machine","revision":1,"available_actions":[],
        "allocation_ref":"boot-1","state":state,"kernel_target":target,
        "access_state":"pending","access_reason":null,"purpose":"offload_job",
        "machine_label":"offload-boot","address":"2001:db8::9"})
}

/// A service whose one job machine becomes ready `boot` after it is created, or never. Its
/// worker is `kernel_id`, which only a stand-in kernel registered under that id answers for.
async fn booting_service(
    state: &KernelRuntimeState,
    kernel_id: &'static str,
    boot: Option<Duration>,
    interrupt: Interrupt,
) -> (tokio::task::JoinHandle<()>, Arc<std::sync::Mutex<Machine>>) {
    let machine = Arc::new(std::sync::Mutex::new(Machine {
        interrupt,
        ..Machine::default()
    }));
    let seen = machine.clone();
    let offer = serde_json::json!({"kind":"capabilities","machine_allocation":{
        "revision":"v1","actions":["acquire_job"],"offer":null,"job_default_class_id":"build",
        "job_offers":[{"class_id":"build","vcpu":4,"usable_memory_mib":7000,"disk_gib":40,
        "rate_per_minute":{"amount_micros":600,"currency":"USD"}}]}});
    let server = service_by_action(state, move |request| {
        let mut machine = seen.lock().unwrap();
        let action = request["action"].as_str().unwrap();
        match action {
            "capabilities" => return (200, offer.clone()),
            "acquire_job" => {
                tokio::time::pause();
                machine.created = Some(tokio::time::Instant::now());
            }
            "cancel_job" => {
                machine.cancelled_after = machine.created.map(|created| created.elapsed());
                machine.released = true;
                machine.end_boot();
                return (
                    200,
                    serde_json::json!({"kind":"job_cancelled","job_ref":request["job_ref"]}),
                );
            }
            "release" => machine.released = true,
            _ => {}
        }
        let created = machine.created.expect("the machine was acquired first");
        if action == "get"
            && !machine.released
            && created.elapsed() >= Duration::from_secs(120)
            && machine.interrupt != Interrupt::None
        {
            if machine.interrupt == Interrupt::Once {
                machine.interrupt = Interrupt::None;
            }
            return (
                503,
                serde_json::json!({"error":{"code":"dependency_unavailable"}}),
            );
        }
        let state = if machine.released {
            if action == "release" {
                "deleting"
            } else {
                "deleted"
            }
        } else if boot.is_some_and(|boot| created.elapsed() >= boot) {
            // A worker kernel this kernel cannot reach keeps the job waiting, as on staging.
            if super::super::job_compute::stand_in_kernel(kernel_id).is_some() {
                machine.end_boot();
            }
            "ready"
        } else {
            "creating"
        };
        (200, answer(state, kernel_id))
    })
    .await;
    (server, machine)
}

/// Runs `command` in an always-heavy Room whose agent may acquire machines without asking, and
/// returns the finished job.
async fn run_offloaded(
    fixture: &super::tests::Fixture,
    command: serde_json::Value,
) -> (Record, serde_json::Value) {
    let (state, run, task, _) = fixture;
    state
        .set_remote_job_policy(
            &task.room_id,
            Some(&task.agent_id),
            false,
            &task.owner_user_id,
            Some(crate::local::OffloadPolicy::AlwaysHeavy),
        )
        .unwrap();
    let value = state
        .dispatch_job_tool(
            Some(run),
            "chariox.jobs.run",
            &serde_json::json!({"command":command,"needs":{"memory_gib":1},"wait_s":0}),
            task,
        )
        .await
        .unwrap();
    let id = value["job_id"].as_str().unwrap();
    let driver = state.job_wake_driver.as_ref().unwrap();
    // Measured on the wall clock: the test's clock is paused while the machine boots.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let record = driver.read(id).unwrap();
        if record.result.is_some() && record.state == "finished" {
            let public = public_record(record.clone()).unwrap();
            return (record, public);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the job never finished: {}",
            record.state
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn config() -> crate::config::DaemonConfig {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.user_config.agents.offload_without_asking = Some(true);
    // Without a daily budget every acquisition asks the owner, and the job would wait on the card.
    config.user_config.agents.offload_daily_cap_micros = Some(1_000_000_000);
    config
}

fn notices(state: &KernelRuntimeState) -> Vec<String> {
    state
        .owned
        .terminal_stream
        .notice_records()
        .into_iter()
        .map(|notice| notice.message)
        .collect()
}

/// The job's machine boots for `BOOT`; the job must run on it.
async fn runs_on_the_machine_it_waited_for(kernel_id: &'static str, interrupt: Interrupt) {
    let fixture = super::tests::fixture_with(config()).await;
    let home = crate::test_support::TestWorktree::new("boot-wait-worker-home");
    super::super::job_compute::stand_in_kernels()
        .lock()
        .unwrap()
        .insert(
            kernel_id.into(),
            super::return_tests::worker_kernel(home.path()),
        );
    let (server, machine) = booting_service(&fixture.0, kernel_id, Some(BOOT), interrupt).await;
    let (record, value) = run_offloaded(
        &fixture,
        serde_json::json!(["/bin/sh", "-c", "echo ran-remote; pwd"]),
    )
    .await;
    server.abort();
    let machine = machine.lock().unwrap();
    assert_eq!(
        machine.cancelled_after, None,
        "the machine was cancelled while it booted: {value}"
    );
    assert!(machine.booted && machine.released, "{value}");
    assert_eq!(value["placement"], "remote", "{value}");
    assert_eq!(value["machine"], "offload-boot", "{value}");
    assert_eq!(value["deleted"], true, "{value}");
    let result = record.result.unwrap();
    assert_eq!(result.outcome, JobOutcome::Completed, "{value}");
    assert!(
        result.output_tail.contains("ran-remote")
            && result.output_tail.contains(home.path().to_str().unwrap()),
        "the command ran on the machine it waited for: {value}"
    );
    assert!(!result.output_tail.contains("locally"), "{value}");
}

#[tokio::test]
async fn offload_job_waits_minutes_for_its_machine_to_boot_and_runs_there() {
    runs_on_the_machine_it_waited_for("boot-wait-kernel", Interrupt::None).await;
}

#[tokio::test]
async fn offload_job_keeps_waiting_for_its_machine_through_a_service_interruption() {
    runs_on_the_machine_it_waited_for("boot-interrupted-kernel", Interrupt::Once).await;
}

/// The job's machine boots for `boot`, or never, on a worker the kernel cannot reach: the job is
/// given up at the boot limit, runs here and says `why`, how long the machine ran and its cost.
async fn gives_up_at_the_boot_limit(
    kernel_id: &'static str,
    boot: Option<Duration>,
    interrupt: Interrupt,
    why: &str,
) {
    let fixture = super::tests::fixture_with(config()).await;
    let (server, machine) = booting_service(&fixture.0, kernel_id, boot, interrupt).await;
    let (record, value) =
        run_offloaded(&fixture, serde_json::json!(["/bin/echo", "ran-here"])).await;
    server.abort();
    let waited = machine.lock().unwrap().cancelled_after;
    assert!(
        waited.is_some_and(|waited| waited >= Duration::from_secs(15 * 60)),
        "the machine was given up after {waited:?}, before its boot limit"
    );
    assert_eq!(value["placement"], "local", "{value}");
    let tail = record.result.unwrap().output_tail;
    let reason = tail
        .lines()
        .find(|line| line.starts_with("The remote build machine"))
        .unwrap_or_else(|| panic!("no reason: {tail}"))
        .to_owned();
    // The machine ran from its creation until its deletion was confirmed, at 600 micro-USD a minute.
    let (minutes, cost) = reason
        .strip_prefix(&format!(
            "The remote build machine offload-boot {why}; it was deleted after "
        ))
        .and_then(|rest| rest.split_once(" min and cost "))
        .and_then(|(minutes, rest)| {
            let cost = rest.strip_suffix(" USD. Waiting locally instead.")?;
            Some((minutes.parse::<u64>().ok()?, cost.to_owned()))
        })
        .unwrap_or_else(|| panic!("{reason}"));
    assert!(minutes >= 15, "{reason}");
    assert_eq!(
        cost,
        super::super::machine_acquisition::money(minutes * 600),
        "{reason}"
    );
    assert!(tail.contains("ran-here"), "{tail}");
    assert!(!tail.contains("No remote machine free"), "{tail}");
    let room = format!("Job {}: {reason}", record.job_id);
    assert!(
        notices(&fixture.0).contains(&room),
        "{:?}",
        notices(&fixture.0)
    );
}

#[tokio::test]
async fn offload_job_whose_machine_never_boots_says_why_it_runs_here_and_what_it_cost() {
    gives_up_at_the_boot_limit(
        "boot-never-kernel",
        None,
        Interrupt::None,
        "was not ready after 15 min",
    )
    .await;
}

/// Staging, Landing 19: the service reported the machine ready, but its worker kernel never
/// became reachable to the job.
#[tokio::test]
async fn offload_job_whose_ready_machine_cannot_be_reached_names_what_blocked_it() {
    gives_up_at_the_boot_limit(
        "boot-unreachable-kernel",
        Some(BOOT),
        Interrupt::None,
        "was not ready after 15 min (job_target_pending)",
    )
    .await;
}

/// Review P2 on o#2165: if retryable status-read failures persist through the boot limit while
/// cancellation succeeds, the fallback still reports the machine, cost, and read failure.
#[tokio::test]
async fn offload_job_whose_status_reads_fail_through_the_boot_limit_keeps_the_machine_report() {
    let fixture = super::tests::fixture_with(config()).await;
    let (server, machine) = booting_service(
        &fixture.0,
        "boot-persistent-503-kernel",
        None,
        Interrupt::ThroughDeadline,
    )
    .await;
    let (record, value) =
        run_offloaded(&fixture, serde_json::json!(["/bin/echo", "ran-here"])).await;
    server.abort();
    let waited = machine.lock().unwrap().cancelled_after;
    assert!(
        waited.is_some_and(|waited| waited >= Duration::from_secs(15 * 60)),
        "the machine was given up after {waited:?}, before its boot limit"
    );
    assert_eq!(value["placement"], "local", "{value}");
    let tail = record.result.unwrap().output_tail;
    let reason = tail
        .lines()
        .find(|line| {
            line.starts_with("The remote build machine offload-boot was not ready after 15 min (")
        })
        .unwrap_or_else(|| panic!("no machine fallback report: {tail}"))
        .to_owned();
    assert!(
        reason.contains("dependency_unavailable")
            && reason.contains("; it was deleted after ")
            && reason.contains(" USD. Waiting locally instead."),
        "{reason}"
    );
    let room = format!("Job {}: {reason}", record.job_id);
    assert!(
        notices(&fixture.0).contains(&room),
        "{:?}",
        notices(&fixture.0)
    );
}
