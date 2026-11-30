//! Row 432: after a cold kernel restart a watched process that cannot be
//! supervised again is reported lost. The report must tell its owner, in plain
//! words, when the process was last seen, that it and the job behind it are
//! gone, and what to do next.
use super::*;

const HOUR_MS: u64 = 3_600_000;

/// A process wake an earlier kernel armed and started `age_ms` ago, whose
/// owner waits on it.
fn watched_before_the_restart(f: &Fixture, id: &str, age_ms: u64) -> AgentWake {
    let task = f.begin("turn-1");
    let mut wake = f.wake(&task, id);
    wake.kind = "process".into();
    wake.label = "cargo test unit".into();
    wake.command = vec!["systemctl".into(), "--wait".into()];
    wake.created_at_ms = crate::session::unix_epoch_ms() - age_ms;
    f.store()
        .agent_lifecycle(Operation::ArmWake {
            task: task.task_id.clone(),
            prompt: task.prompt_id.clone(),
            wake: Box::new(wake.clone()),
        })
        .unwrap();
    f.store()
        .agent_lifecycle(Operation::ProcessStarted {
            id: id.into(),
            pid: 4_000_000,
            now: wake.created_at_ms + 1_000,
        })
        .unwrap();
    f.wait_on(&task, &wake.registration_id);
    f.store().agent_wake(id).unwrap().unwrap()
}

fn lost_report(f: &Fixture) -> (String, String) {
    lost_report_with(f, true, |_| Ok(Default::default()))
}

/// The report when the restart's orphan cleanup answers as `reap` says.
fn lost_report_with(
    f: &Fixture,
    isolated: bool,
    reap: impl FnOnce(
        &std::collections::BTreeMap<String, u64>,
    ) -> std::io::Result<std::collections::BTreeMap<String, usize>>,
) -> (String, String) {
    f.runtime
        .recover_lost_agent_processes_with(crate::session::unix_epoch_ms(), reap, isolated)
        .unwrap();
    let events = f.store().agent_inbox(&f.room, &f.agent, 0).unwrap();
    assert_eq!(events.len(), 1, "the waiting agent hears of the loss once");
    let answer = &events[0].payload["public_answer"];
    assert_eq!(answer["process_lost"], true, "{:?}", events[0]);
    (
        answer["output_tail"].as_str().unwrap().to_owned(),
        f.notices(),
    )
}

// Cell 2: a watch lost across a cold restart says when it was last seen, that
// it is gone, and what to do.
#[tokio::test]
async fn a_watch_lost_across_a_restart_says_when_it_was_last_seen_that_it_is_gone_and_what_to_do() {
    let f = fixture("lost-process-cell2", false).await;
    watched_before_the_restart(&f, "watch-a", 3 * HOUR_MS);
    // The process was still running at the restart, so recovery stopped it.
    let (tail, notice) = lost_report_with(&f, true, |wakes| {
        Ok(wakes.keys().map(|id| (id.clone(), 1)).collect())
    });
    for (what, text) in [("the answer", &tail), ("the room notice", &notice)] {
        assert!(
            text.contains("last seen") && text.contains("3 h"),
            "{what} says when the process was last seen: {text}"
        );
        assert!(
            text.contains("gone"),
            "{what} says the process is gone: {text}"
        );
        assert!(
            text.contains("start it again"),
            "{what} says what to do next: {text}"
        );
    }
}

// Cell 3: the process had already ended while the kernel was down. No process
// of the watch was left to stop, so the report says it ended with the kernel
// down and that its exit is unknown, rather than that the kernel stopped it.
#[tokio::test]
async fn a_watch_whose_process_ended_while_the_kernel_was_down_says_so() {
    let f = fixture("lost-process-cell3", false).await;
    watched_before_the_restart(&f, "watch-b", 2 * HOUR_MS);
    let (tail, notice) = lost_report(&f);
    for (what, text) in [("the answer", &tail), ("the room notice", &notice)] {
        assert!(
            text.contains("ended while the kernel was down"),
            "{what} says it ended while the kernel was down: {text}"
        );
        assert!(
            text.contains("exit is unknown"),
            "{what} says its exit is unknown: {text}"
        );
        // Row 740: it may have finished (a deploy, a migration): running it again repeats it.
        assert!(
            text.contains("may have finished") && text.contains("before running it again"),
            "{what} says to check before running it again: {text}"
        );
        assert!(
            !text.contains("start it again"),
            "{what} must not tell the agent to start finished work again: {text}"
        );
    }
}

// Orphans of the watch were found and stopped: the report says the kernel
// stopped them, so the work is gone and can be started again.
#[tokio::test]
async fn a_watch_whose_leftover_process_was_stopped_says_the_kernel_stopped_it() {
    let f = fixture("lost-process-stopped", false).await;
    watched_before_the_restart(&f, "watch-c", HOUR_MS);
    let (tail, notice) = lost_report_with(&f, true, |wakes| {
        Ok(wakes.keys().map(|id| (id.clone(), 2)).collect())
    });
    for (what, text) in [("the answer", &tail), ("the room notice", &notice)] {
        assert!(
            text.contains("the kernel restarted and stopped it")
                && text.contains("is gone")
                && text.contains("start it again"),
            "{what} says the kernel stopped it and to start it again: {text}"
        );
        assert!(
            !text.contains("ended while the kernel was down"),
            "{what} does not claim it ended on its own: {text}"
        );
    }
}

// The cleanup failed (for example its settlement deadline passed): survivors
// cannot be ruled out, so the report must not say the job is gone or tell the
// owner to start it again before checking.
#[tokio::test]
async fn a_watch_whose_cleanup_is_unconfirmed_does_not_claim_the_job_is_gone() {
    let f = fixture("lost-process-unconfirmed", false).await;
    watched_before_the_restart(&f, "watch-d", HOUR_MS);
    let (tail, notice) = lost_report_with(&f, true, |_| {
        Err(std::io::Error::other("settlement deadline expired"))
    });
    for (what, text) in [("the answer", &tail), ("the room notice", &notice)] {
        assert!(
            text.contains("could not confirm") && text.contains("may still be running"),
            "{what} says survivors cannot be ruled out: {text}"
        );
        assert!(
            text.contains("stop what remains before starting it again"),
            "{what} tells the owner to resolve survivors before restarting: {text}"
        );
        for claim in [
            "is gone",
            "ended while the kernel was down",
            "stopped it and",
        ] {
            assert!(
                !text.contains(claim),
                "{what} must not claim `{claim}` without evidence: {text}"
            );
        }
    }
}

// Without the managed PID namespace the scan only finds processes that kept
// their wake marker and have no live outside parent: an Ok result cannot show
// that nothing is left. The report must say what was found and tell the owner
// to check before starting the work again; it must not say the work is gone.
async fn unisolated_report(
    name: &str,
    reap: impl FnOnce(
        &std::collections::BTreeMap<String, u64>,
    ) -> std::io::Result<std::collections::BTreeMap<String, usize>>,
) -> (String, String) {
    let f = fixture(name, false).await;
    watched_before_the_restart(&f, "watch-e", HOUR_MS);
    lost_report_with(&f, false, reap)
}

fn assert_check_before_restart(tail: &str, notice: &str, after_the_check: &str) {
    for (what, text) in [("the answer", tail), ("the room notice", notice)] {
        assert!(
            text.contains("cannot rule out") && text.contains("may still be running"),
            "{what} says survivors cannot be ruled out: {text}"
        );
        let check = text
            .find("check for what remains first")
            .unwrap_or_else(|| panic!("{what} tells the owner to check first: {text}"));
        let then = text
            .find(after_the_check)
            .unwrap_or_else(|| panic!("{what} still says what to do after the check: {text}"));
        assert!(
            check < then,
            "{what} puts the check before what follows it: {text}"
        );
        assert!(
            !text.contains("is gone"),
            "{what} must not say the work is gone when termination is not established: {text}"
        );
    }
}

#[tokio::test]
async fn an_unisolated_scan_that_stopped_processes_does_not_claim_the_job_is_gone() {
    let (tail, notice) = unisolated_report("lost-process-unisolated-stopped", |wakes| {
        Ok(wakes.keys().map(|id| (id.clone(), 1)).collect())
    })
    .await;
    assert!(
        tail.contains("stopped the processes it could attribute"),
        "{tail}"
    );
    assert_check_before_restart(&tail, &notice, "start it again");
}

#[tokio::test]
async fn an_unisolated_scan_that_found_nothing_does_not_claim_the_job_is_gone() {
    let (tail, notice) =
        unisolated_report("lost-process-unisolated-none", |_| Ok(Default::default())).await;
    assert!(tail.contains("no process of it was found"), "{tail}");
    // Row 740: it most likely ended unwatched, maybe after doing its work (a migration leaves no
    // survivor), so finding none is no reason to run it again.
    assert_check_before_restart(
        &tail,
        &notice,
        "check its output and what it changed before deciding to run it again",
    );
    for (what, text) in [("the answer", &tail), ("the room notice", &notice)] {
        assert!(
            !text.contains("start it again"),
            "{what} must not tell the agent to start work that may have finished again: {text}"
        );
    }
}
