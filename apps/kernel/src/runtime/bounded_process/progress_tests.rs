use super::*;
use std::process::Command;
use std::time::Duration;
use std::time::Instant;
use std::io;
use crate::runtime::kernel_wedge_watchdog::{judge, Verdict};
use crate::runtime::stall_watchdog::{open_operations, OpenOperation, STALL_THRESHOLD};

/// A deadline bounds a command's execution only. While a timed-out command is stopped and
/// reaped it is judged by the cleanup's stall threshold: an ordinary timeout being reaped is
/// healthy, and a cleanup that stays stuck past the token lifetime is still a wedge.
#[test]
fn a_timed_out_command_is_judged_by_its_cleanup_while_it_is_reaped() {
    let thread = std::thread::current().name().map(str::to_owned);
    let seen = std::rc::Rc::new(std::cell::RefCell::new(None));
    {
        let seen = std::rc::Rc::clone(&seen);
        capture::WHILE_CLEANING_UP.with(|hook| {
            hook.replace(Some(Box::new(move || {
                *seen.borrow_mut() = open_operations().into_iter().find(|open| {
                    (open.component, open.operation) == ("subprocess", "output")
                        && Some(&open.thread) == thread.as_ref()
                });
            })))
        });
    }
    let error = Command::new("sh")
        .args(["-c", "sleep 30"])
        .output_with_deadline(Duration::from_secs(1))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    let cleaning: OpenOperation = seen
        .borrow_mut()
        .take()
        .expect("the command being reaped is a registered operation");
    assert_eq!(cleaning.own_limit, STALL_THRESHOLD);
    assert!(
        cleaning.open < Duration::from_millis(500),
        "{:?}",
        cleaning.open
    );
    let lifetime = Some(Duration::from_secs(300));
    assert_eq!(
        judge(None, vec![cleaning.clone()], lifetime),
        Verdict::Healthy
    );
    let stuck = OpenOperation {
        open: Duration::from_secs(301),
        ..cleaning
    };
    assert!(matches!(
        judge(None, vec![stuck], lifetime),
        Verdict::Wedged { .. }
    ));
}

/// Bulk work whose lifetime is its progress restarts its age at each advance, so the wedge
/// watchdog never takes a long transfer that keeps moving for a stuck kernel.
#[test]
fn each_advance_restarts_the_age_of_progress_bound_work() {
    let mut command = Command::new("sh");
    command.args(["-c", "sleep 1"]);
    let started = Instant::now();
    let thread = std::thread::current().name().map(str::to_owned);
    let mut advances = 0;
    let mut age = None;
    let mut position = || {
        age = super::super::stall_watchdog::open_operations()
            .into_iter()
            .find(|open| {
                (open.component, open.operation) == ("subprocess", "output")
                    && Some(&open.thread) == thread.as_ref()
            })
            .map(|open| open.open);
        advances += 1;
        Ok(advances)
    };
    command
        .output_with_progress(Duration::from_secs(30), &mut position)
        .unwrap();
    assert!(started.elapsed() >= Duration::from_secs(1));
    let age = age.expect("the transfer is a registered operation");
    assert!(age < Duration::from_millis(500), "{age:?}");
}

#[test]
fn failed_progress_sample_stops_the_child_promptly() {
    let mut command = Command::new("sh");
    command.args(["-c", "echo $$ >&2; exec sleep 60"]);
    let started = Instant::now();
    let mut calls = 0;
    let mut position = || {
        calls += 1;
        if calls > 3 {
            Err(io::Error::other("cancelled"))
        } else {
            Ok(0)
        }
    };
    let error = command
        .output_with_progress(Duration::from_secs(30), &mut position)
        .unwrap_err();
    assert!(error.to_string().contains("cancelled"));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn mutation_work_outlives_the_query_cap_and_ends_at_its_own_deadline() {
    let slow = || {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 2"]);
        command
    };
    with_test_command_limit(Duration::from_millis(300), || {
        assert!(slow().bounded_output().is_err());
        assert!(slow().output_for(Work::Mutation).unwrap().status.success());
        with_test_mutation_limit(Duration::from_millis(300), || {
            let error = slow().output_for(Work::Mutation).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        });
    });
}

#[test]
fn async_mutation_status_outlives_the_query_cap() {
    let slow = || {
        let mut command = tokio::process::Command::new("sh");
        command.args(["-c", "sleep 2"]);
        command
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // Test limits are per thread, so the runtime runs on this thread.
    with_test_command_limit(Duration::from_millis(300), || {
        runtime.block_on(async {
            assert!(slow().status_for(Work::Query).await.is_err());
            assert!(slow().status_for(Work::Mutation).await.unwrap().success());
        })
    });
}
