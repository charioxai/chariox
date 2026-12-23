use super::*;
use std::sync::{Arc, Mutex};

const TALKS: Machine = Machine {
    talks_while_locked: true,
    in_use: false,
    memory_short: false,
    battery_low: false,
    hottest_celsius: Some(48.0),
};

/// How long an unused model stays when the machine is `before`, and `after` from this second on.
async fn stays(before: Machine, second: u64, after: Machine) -> u64 {
    let machine = Arc::new(Mutex::new(before));
    let rest = ModelRest::default();
    let seen = Arc::clone(&machine);
    rest.follow(move || seen.lock().unwrap().rest());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(second)).await;
        *machine.lock().unwrap() = after;
    });
    let started = Instant::now();
    assert!(rest.is_over(|| true).await);
    started.elapsed().as_secs()
}

#[tokio::test(start_paused = true)]
async fn row_1409_models_stay_half_an_hour_for_who_talks_to_the_locked_phone() {
    assert_eq!(stays(TALKS, 0, TALKS).await, 1800);
    let off = Machine {
        talks_while_locked: false,
        ..TALKS
    };
    assert_eq!(stays(off, 0, off).await, 300);
    // Turned off later: gone with the next look.
    assert!(stays(TALKS, 600, off).await <= 605);
    // A service nobody has told a rule.
    let started = Instant::now();
    assert!(ModelRest::default().is_over(|| true).await);
    assert_eq!(started.elapsed().as_secs(), 300);
}

#[tokio::test(start_paused = true)]
async fn row_1409_models_go_when_memory_or_battery_is_short_or_the_phone_is_hot() {
    let short = Machine {
        memory_short: true,
        ..TALKS
    };
    let low = Machine {
        battery_low: true,
        ..TALKS
    };
    let hot = Machine {
        hottest_celsius: Some(75.5),
        ..TALKS
    };
    for reason in [short, low, hot] {
        assert!(stays(TALKS, 600, reason).await <= 605, "{reason:?}");
        assert_eq!(stays(reason, 0, reason).await, 10, "{reason:?}");
        // Not while somebody talks; right after it.
        let talking = Machine {
            in_use: true,
            ..reason
        };
        let stayed = stays(talking, 60, reason).await;
        assert!((60..=65).contains(&stayed), "{reason:?}: {stayed}");
    }
    let warm = Machine {
        hottest_celsius: Some(75.0),
        ..TALKS
    };
    assert_eq!(stays(warm, 0, warm).await, 1800);
}

#[tokio::test(start_paused = true)]
async fn row_1409_a_model_that_is_used_again_stays() {
    let rest = ModelRest::default();
    rest.follow(|| TALKS.rest());
    let started = Instant::now();
    let unused = || started.elapsed() < Duration::from_secs(100);
    assert!(!rest.is_over(unused).await);
}

#[test]
fn row_1409_memory_is_short_below_an_eighth() {
    let text =
        |available| format!("MemTotal: 8000000 kB\nMemFree: 1 kB\nMemAvailable: {available} kB\n");
    assert!(is_short(&text(999_999)));
    assert!(!is_short(&text(1_000_000)));
    assert!(!is_short("nothing"));
}
